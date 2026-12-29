//! The real window: frame, input, popup menus, tooltips and the notification area.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use taskmgr_core::system::{Sampler, Snapshot};
use windows::core::{w, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{caption_rect, App, Cmd, Item, Page, TITLE_H};
use crate::elevate;
use crate::gfx::{rect, Canvas, Gfx};
use crate::icons::{window_icon, Icons};
use crate::menu::Panel;
use crate::settings::{data_dir, Look};
use crate::theme::{system_dark, Theme, CAPTION};
use crate::ui::{Btn, Cursor, Event, Key, Memory, Mods, Role, Ui};
use crate::uia::{self, APP_UIA};

/// Setup looks for this name, see `elevated::WINDOW_CLASS`.
const CLASS: PCWSTR = w!("TaskManagerRsWindow");
const POPUP_CLASS: PCWSTR = w!("TaskManagerRsPopup");
const APP_SNAPSHOT: u32 = WM_APP + 1;
const APP_WAKE: u32 = WM_APP + 2;
const APP_SHOW: u32 = WM_APP + 3;
const APP_TRAY: u32 = WM_APP + 4;
const APP_QUIT: u32 = taskmgr_core::elevated::QUIT_MESSAGE;
const MINI_CLASS: PCWSTR = w!("TaskManagerRsSmallView");
const TICK: usize = 1;

/// A borderless window above the main one, for a menu level or a tooltip.
struct Popup {
    hwnd: HWND,
    canvas: Canvas,
    /// Screen position in real pixels.
    at: (i32, i32),
}

impl Popup {
    fn new(gfx: &Rc<Gfx>, owner: HWND, size: (f32, f32), at: (i32, i32), scale: f32, dark: bool) -> Option<Self> {
        let (w, h) = ((size.0 * scale).ceil() as i32, (size.1 * scale).ceil() as i32);
        unsafe {
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TRANSPARENT;
            let module = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(ex, POPUP_CLASS, w!(""), WS_POPUP, at.0, at.1, w, h, Some(owner), None, Some(module.into()), None).ok()?;
            set_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
            set_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
            let canvas = Canvas::for_window(gfx.clone(), hwnd, w as u32, h as u32, scale).ok()?;
            Some(Self { hwnd, canvas, at })
        }
    }
    fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// The small view above other windows.
struct Mini {
    hwnd: HWND,
    canvas: Canvas,
    rows: usize,
}

impl Drop for Mini {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct Level {
    popup: Popup,
    panel: Panel,
}

#[derive(Default)]
struct Menus {
    levels: Vec<Level>,
    /// Submenu that opens after a short hover: level and entry.
    pending: Option<(usize, usize, Instant)>,
    /// Ignores the release of the click that opened the menu.
    opened: Option<Instant>,
}

struct Host {
    app: App,
    gfx: Rc<Gfx>,
    canvas: Canvas,
    theme: Theme,
    mem: Memory,
    icons: Icons,
    hwnd: HWND,
    mouse: (f32, f32),
    tracking: bool,
    /// The pointer is on the maximize button, which Windows treats as part of the frame.
    on_max: bool,
    menus: Menus,
    tip: Option<Popup>,
    tip_for: Option<(u64, Instant)>,
    sampler: Option<Sampler>,
    inbox: Arc<Mutex<Option<Arc<Snapshot>>>>,
    tray: bool,
    tray_icon: Option<HICON>,
    tray_level: i32,
    mini: Option<Mini>,
    /// Closed small views. Their windows go once the application state is free again.
    closed: Vec<Mini>,
    toasts: Vec<windows::UI::Notifications::ToastNotification>,
    /// The icon has to stay while its notification is on screen.
    notice_until: Option<Instant>,
    /// Started in the notification area and not opened yet.
    unseen: bool,
    hidden: bool,
    dirty: bool,
    tree: uia::Tree,
}

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

/// What to do once the application state is no longer borrowed: these calls send messages back here.
enum After {
    Minimize,
    MaximizeRestore,
    Close,
    Quit,
    OnTop(bool),
    Hide,
    Discard(Box<Mini>),
}

fn set_attr(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, v: i32) {
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, (&v as *const i32).cast(), 4);
    }
}

fn with<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    HOST.with(|h| h.try_borrow_mut().ok().and_then(|mut h| h.as_mut().map(f)))
}

fn mods() -> Mods {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    Mods { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) }
}

fn scale_of(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd).max(96) as f32 / 96.0 }
}

fn work_area(p: POINT) -> RECT {
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut mi);
        mi.rcWork
    }
}

impl Host {
    fn scale(&self) -> f32 {
        self.canvas.scale
    }

    fn invalidate(&mut self) {
        self.dirty = true;
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn pass(&mut self, ev: Event, draw: bool) {
        self.canvas.draw = draw;
        let m = mods();
        let mut ui = Ui::begin(&mut self.canvas, &self.theme, &mut self.mem, &mut self.icons, ev, self.mouse, m);
        self.app.frame(&mut ui);
        ui.finish();
    }

    fn event(&mut self, ev: Event) -> Vec<After> {
        // Find out what is under the pointer first, then react to the event.
        self.pass(Event::Move, false);
        self.pass(ev, false);
        self.close_tip();
        self.invalidate();
        self.commands()
    }

    fn commands(&mut self) -> Vec<After> {
        let mut out = Vec::new();
        for c in std::mem::take(&mut self.app.cmds) {
            match c {
                Cmd::Minimize => out.push(After::Minimize),
                Cmd::MaximizeRestore => out.push(After::MaximizeRestore),
                Cmd::Close => out.push(After::Close),
                Cmd::Quit => out.push(After::Quit),
                Cmd::OnTop => out.push(After::OnTop(self.app.set.on_top)),
                Cmd::Menu { items, at, width } => self.open_menu(items, at, width),
                Cmd::Interval(i) => {
                    if let Some(s) = &self.sampler {
                        s.set_interval(i);
                    }
                }
                Cmd::Refresh => {
                    if let Some(s) = &self.sampler {
                        s.refresh();
                    }
                }
                Cmd::Theme => self.retheme(),
                Cmd::Mini => self.sync_mini(),
                Cmd::Notify(title, text) => self.notify(&title, &text),
            }
        }
        self.sync_tray();
        out.extend(self.closed.drain(..).map(|m| After::Discard(Box::new(m))));
        out
    }

    fn retheme(&mut self) {
        let dark = match self.app.set.look {
            Look::System => system_dark(),
            l => l == Look::Dark,
        };
        self.theme = Theme::load(dark);
        set_attr(self.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
        native_menu_theme(dark);
        self.invalidate();
    }

    fn paint(&mut self) {
        self.dirty = false;
        if self.hidden || unsafe { IsIconic(self.hwnd) }.as_bool() {
            return;
        }
        self.app.focused = unsafe { GetForegroundWindow() } == self.hwnd;
        if let Err(e) = self.draw() {
            // The graphics driver was reset or updated: start over with a new device.
            log(&format!("drawing failed: {e}"));
            self.rebuild();
        }
        if self.mem.animating {
            self.invalidate();
        }
        if self.mem.accessible {
            self.describe();
        }
        self.cursor();
        self.watch_tip();
    }

    fn describe(&self) {
        self.tree.update(self.hwnd, self.canvas.scale, &self.mem.hits, self.mem.focus, self.app.page.title(), &self.app.search);
    }

    fn draw(&mut self) -> windows::core::Result<()> {
        self.canvas.draw = true;
        self.canvas.begin()?;
        self.pass(Event::Paint, true);
        self.canvas.end()
    }

    fn rebuild(&mut self) {
        self.menus = Menus::default();
        self.tip = None;
        self.icons.reset();
        let (w, h) = client_size(self.hwnd);
        if let Ok(g) = Gfx::new() {
            if let Ok(c) = Canvas::for_window(g.clone(), self.hwnd, w, h, scale_of(self.hwnd)) {
                self.gfx = g;
                self.canvas = c;
                self.invalidate();
            }
        }
    }

    fn cursor(&self) {
        let id = match self.mem.cursor {
            Cursor::Arrow => IDC_ARROW,
            Cursor::Hand => IDC_HAND,
            Cursor::IBeam => IDC_IBEAM,
            Cursor::SizeWE => IDC_SIZEWE,
        };
        if self.tracking {
            unsafe {
                if let Ok(c) = LoadCursorW(None, id) {
                    SetCursor(Some(c));
                }
            }
        }
    }

    fn moved(&mut self, x: f32, y: f32) {
        let before = self.mem.at(self.mouse).map(|h| h.id);
        self.mouse = (x, y);
        self.on_max = false;
        if !self.tracking {
            self.tracking = true;
            self.watch_leave(TME_LEAVE);
        }
        let now = self.mem.at(self.mouse).map(|h| (h.id, h.role));
        if self.mem.active != 0 {
            // Dragging needs every position.
            self.pass(Event::Move, false);
            self.invalidate();
        } else if before != now.map(|n| n.0) || now.is_some_and(|n| n.1 == Role::Text) {
            self.close_tip();
            self.invalidate();
        }
        self.cursor();
    }

    /// Asks Windows to say when the pointer leaves the contents or the frame.
    fn watch_leave(&self, what: TRACKMOUSEEVENT_FLAGS) {
        let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: what, hwndTrack: self.hwnd, ..Default::default() };
        unsafe {
            let _ = TrackMouseEvent(&mut t);
        }
    }

    fn over_max(&mut self, at: Option<(f32, f32)>) {
        match at {
            Some(p) => {
                self.mouse = p;
                if !std::mem::replace(&mut self.on_max, true) {
                    self.watch_leave(TME_LEAVE | TME_NONCLIENT);
                    self.invalidate();
                }
            }
            None => {
                if std::mem::replace(&mut self.on_max, false) {
                    self.mouse = (-1.0, -1.0);
                    // Letting go somewhere else must not leave the button pressed.
                    self.mem.active = 0;
                    self.invalidate();
                }
            }
        }
    }

    // ------------------------------------------------------------- menus

    fn to_screen(&self, p: (f32, f32)) -> POINT {
        let s = self.scale();
        let mut q = POINT { x: (p.0 * s) as i32, y: (p.1 * s) as i32 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut q);
        }
        q
    }

    fn open_menu(&mut self, items: Vec<Item>, at: (f32, f32), width: f32) {
        self.close_menus();
        self.close_tip();
        let p = self.to_screen(at);
        self.push_level(items, p, width, None);
        if !self.menus.levels.is_empty() {
            self.menus.opened = Some(Instant::now());
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }

    /// `beside` is the parent's entry in screen pixels; a submenu flips to its other side when needed.
    fn push_level(&mut self, items: Vec<Item>, at: POINT, width: f32, beside: Option<RECT>) {
        let s = self.scale();
        let panel = Panel::new(&self.canvas, items, width);
        let (w, h) = ((panel.size.0 * s).ceil() as i32, (panel.size.1 * s).ceil() as i32);
        let wa = work_area(at);
        let (mut x, mut y) = (at.x, at.y);
        if x + w > wa.right {
            x = beside.map(|b| b.left - w + 4).unwrap_or(wa.right - w - 4);
        }
        if y + h > wa.bottom {
            y = if beside.is_none() && at.y - h > wa.top { at.y - h } else { wa.bottom - h - 4 };
        }
        let pos = (x.max(wa.left), y.max(wa.top));
        if let Some(popup) = Popup::new(&self.gfx, self.hwnd, panel.size, pos, s, self.theme.dark) {
            self.menus.levels.push(Level { popup, panel });
            let n = self.menus.levels.len() - 1;
            self.draw_level(n);
            self.menus.levels[n].popup.show();
        }
    }

    fn draw_level(&mut self, n: usize) {
        let theme = &self.theme;
        if let Some(l) = self.menus.levels.get_mut(n) {
            let c = &mut l.popup.canvas;
            c.draw = true;
            if c.begin().is_ok() {
                let b = c.bounds();
                c.fill(b, theme.menu);
                c.stroke_round(b, 8.0, theme.menu_edge, c.hair());
                l.panel.draw(c, theme, (0.0, 0.0), false);
                let _ = c.end();
            }
        }
    }

    fn close_menus(&mut self) {
        if !self.menus.levels.is_empty() {
            self.menus = Menus::default();
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    /// Level and entry under a screen position.
    fn menu_at(&self, p: POINT) -> Option<(usize, Option<usize>)> {
        let s = self.scale();
        self.menus.levels.iter().enumerate().rev().find_map(|(n, l)| {
            let q = ((p.x - l.popup.at.0) as f32 / s, (p.y - l.popup.at.1) as f32 / s);
            rect(0.0, 0.0, l.panel.size.0, l.panel.size.1).contains(q).then(|| (n, l.panel.at(q)))
        })
    }

    fn menu_move(&mut self, p: POINT) {
        let Some((n, item)) = self.menu_at(p) else {
            // Leaving the menu keeps the path to an open submenu lit.
            let last = self.menus.levels.len() - 1;
            if self.menus.levels[last].panel.hover.take().is_some() {
                self.draw_level(last);
            }
            return;
        };
        if self.menus.levels[n].panel.hover != item {
            self.menus.levels[n].panel.hover = item;
            self.draw_level(n);
            self.menus.pending = item.map(|i| (n, i, Instant::now()));
        }
    }

    /// Opens or closes submenus after the pointer has rested on an entry.
    fn menu_tick(&mut self) {
        if let Some((n, i, since)) = self.menus.pending {
            if since.elapsed() >= Duration::from_millis(160) {
                self.menus.pending = None;
                self.open_sub(n, i);
            }
        }
    }

    fn open_sub(&mut self, n: usize, i: usize) {
        self.menus.levels.truncate(n + 1);
        let s = self.scale();
        let Some(l) = self.menus.levels.get(n) else { return };
        let item = &l.panel.items[i];
        if item.sub.is_empty() || !item.enabled {
            return;
        }
        let (r, sub) = (l.panel.row(i), item.sub.clone());
        let left = l.popup.at.0;
        let right = left + (l.panel.size.0 * s) as i32;
        let top = l.popup.at.1 + (r.y * s) as i32;
        let at = POINT { x: right - 4, y: top - (4.0 * s) as i32 };
        self.push_level(sub, at, 0.0, Some(RECT { left, right, top, bottom: top }));
    }

    fn choose(&mut self, n: usize, i: usize) -> Vec<After> {
        let item = self.menus.levels[n].panel.items[i].clone();
        if !item.enabled {
            return Vec::new();
        }
        if !item.sub.is_empty() {
            self.menus.pending = None;
            self.open_sub(n, i);
            return Vec::new();
        }
        self.close_menus();
        if let Some(a) = item.action {
            self.app.act(a);
        }
        self.invalidate();
        self.commands()
    }

    fn menu_key(&mut self, k: Key) -> Vec<After> {
        let n = self.menus.levels.len() - 1;
        let step = match k {
            Key::Down => self.menus.levels[n].panel.step(1),
            Key::Up => self.menus.levels[n].panel.step(-1),
            Key::Escape => {
                if n == 0 { self.close_menus() } else { self.menus.levels.truncate(n) }
                return Vec::new();
            }
            Key::Left if n > 0 => {
                self.menus.levels.truncate(n);
                return Vec::new();
            }
            Key::Enter | Key::Space | Key::Right => {
                let Some(i) = self.menus.levels[n].panel.hover else { return Vec::new() };
                if k == Key::Right && self.menus.levels[n].panel.items[i].sub.is_empty() {
                    return Vec::new();
                }
                let out = self.choose(n, i);
                if self.menus.levels.len() > n + 1 {
                    let l = &mut self.menus.levels[n + 1];
                    l.panel.hover = l.panel.step(1);
                    self.draw_level(n + 1);
                }
                return out;
            }
            _ => return Vec::new(),
        };
        self.menus.levels[n].panel.hover = step;
        self.menus.pending = None;
        self.draw_level(n);
        Vec::new()
    }

    /// Pressing a letter picks the next entry that starts with it.
    fn menu_letter(&mut self, ch: char) {
        let n = self.menus.levels.len() - 1;
        let p = &mut self.menus.levels[n].panel;
        let from = p.hover.map(|h| h + 1).unwrap_or(0);
        let len = p.items.len();
        let hit = (0..len).map(|k| (from + k) % len).find(|&i| p.items[i].enabled && p.items[i].label.to_lowercase().starts_with(&ch.to_lowercase().to_string()));
        if let Some(i) = hit {
            p.hover = Some(i);
            self.draw_level(n);
        }
    }

    // ---------------------------------------------------------- tooltips

    fn watch_tip(&mut self) {
        match (&self.mem.tip, &self.tip_for) {
            (Some((id, ..)), Some((was, _))) if id == was => {}
            (Some((id, ..)), _) => self.tip_for = Some((*id, Instant::now())),
            (None, _) => {
                self.tip_for = None;
                self.close_tip();
            }
        }
    }

    fn close_tip(&mut self) {
        self.tip = None;
    }

    fn tip_tick(&mut self) {
        let Some((_, since)) = self.tip_for else { return };
        if self.tip.is_some() || !self.menus.levels.is_empty() || since.elapsed() < Duration::from_millis(600) || since.elapsed() > Duration::from_secs(12) {
            return;
        }
        let Some((_, r, text)) = self.mem.tip.clone() else { return };
        let s = self.scale();
        let inner = self.canvas.text_width(&text, CAPTION).min(320.0) + 2.0;
        let h = self.canvas.paragraph(&text, rect(0.0, 0.0, inner, 0.0), CAPTION, self.theme.text.alpha(0.0));
        let size = (inner + 18.0, h + 14.0);
        let at = self.to_screen((r.cx() - size.0 / 2.0, r.bottom() + 6.0));
        let wa = work_area(at);
        let (w, hh) = ((size.0 * s) as i32, (size.1 * s) as i32);
        let y = if at.y + hh > wa.bottom { self.to_screen((0.0, r.y - 6.0)).y - hh } else { at.y };
        let pos = (at.x.clamp(wa.left + 2, (wa.right - w - 2).max(wa.left + 2)), y);
        if let Some(mut p) = Popup::new(&self.gfx, self.hwnd, size, pos, s, self.theme.dark) {
            set_attr(p.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL.0);
            let c = &mut p.canvas;
            if c.begin().is_ok() {
                let b = c.bounds();
                c.fill(b, self.theme.menu);
                c.stroke_round(b, 4.0, self.theme.menu_edge, c.hair());
                c.paragraph(&text, rect(9.0, 6.0, inner, h), CAPTION, self.theme.text);
                let _ = c.end();
            }
            p.show();
            self.tip = Some(p);
        }
    }

    // -------------------------------------------------- notification area

    fn sync_tray(&mut self) {
        let notice = self.notice_until.is_some_and(|t| Instant::now() < t);
        let want = self.app.set.hide_minimized || self.app.set.keep_running || self.app.set.mini.on || self.hidden || notice;
        if want != self.tray {
            self.tray = want;
            self.tray_level = -1;
            if want {
                self.tray_update(true);
            } else {
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray_data());
                }
            }
        }
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }

    /// The icon is a small CPU meter, as in the original.
    fn tray_update(&mut self, add: bool) {
        if !self.tray {
            return;
        }
        let Some(s) = self.app.snap.clone() else {
            if add {
                self.tray_level = -1;
            }
            return;
        };
        let level = (s.cpu.load / 100.0 * 10.0).ceil() as i32;
        let mut d = self.tray_data();
        d.uFlags = NIF_TIP | NIF_MESSAGE;
        d.uCallbackMessage = APP_TRAY;
        let temp = s.cpu_temp().map(|t| format!(" ({})", crate::fmt::temp(t, self.app.set.fahrenheit))).unwrap_or_default();
        let tip = format!("CPU {}{temp}\nMemory {}\nDisk {}\nGPU {}", crate::fmt::pct_head(s.cpu.load), crate::fmt::pct0(s.mem.used_percent()), crate::fmt::pct_head(s.disk_active()), crate::fmt::pct_head(s.gpu_load()));
        for (a, b) in d.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
            *a = b;
        }
        let first = self.tray_level < 0;
        if level != self.tray_level {
            self.tray_level = level;
            let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForWindow(self.hwnd)) }.max(16);
            if let Some(i) = meter_icon(px, level, self.theme.res(crate::theme::Res::Cpu)) {
                d.uFlags |= NIF_ICON;
                d.hIcon = i;
                if let Some(old) = self.tray_icon.replace(i) {
                    unsafe {
                        let _ = DestroyIcon(old);
                    }
                }
            }
        }
        let done = unsafe { Shell_NotifyIconW(if first { NIM_ADD } else { NIM_MODIFY }, &d) }.as_bool();
        if first && !done {
            // Explorer is busy at sign-in; the next reading tries again.
            self.tray_level = -1;
        }
    }

    fn notify(&mut self, title: &str, text: &str) {
        let main = self.hwnd.0 as isize;
        let open = move || unsafe {
            let _ = PostMessageW(Some(HWND(main as *mut _)), APP_SHOW, WPARAM(0), LPARAM(0));
        };
        match crate::toast::show(title, text, open) {
            Ok(t) => {
                // Its click only arrives while it exists here.
                self.toasts.push(t);
                if self.toasts.len() > 20 {
                    self.toasts.remove(0);
                }
                return;
            }
            Err(e) => log(&format!("notification: {e}")),
        }
        self.notice_until = Some(Instant::now() + Duration::from_secs(20));
        self.sync_tray();
        let mut d = self.tray_data();
        d.uFlags = NIF_INFO;
        // During "Do not disturb" Windows shows no banner, but keeps it in the notification list.
        d.dwInfoFlags = NIIF_WARNING;
        for (a, b) in d.szInfoTitle.iter_mut().take(63).zip(title.encode_utf16()) {
            *a = b;
        }
        for (a, b) in d.szInfo.iter_mut().take(255).zip(text.encode_utf16()) {
            *a = b;
        }
        unsafe {
            if !Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() {
                log(&format!("the notification \"{title}\" was not accepted"));
            }
        }
    }

    // -------------------------------------------------------- small view

    /// Brings the small view in line with the settings.
    fn sync_mini(&mut self) {
        if !self.app.set.mini.on {
            self.closed.extend(self.mini.take());
            return;
        }
        if self.mini.is_none() {
            self.mini = self.open_mini();
        }
        if let Some(m) = &self.mini {
            // Only layered windows can let clicks through.
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT;
            unsafe {
                let old = GetWindowLongPtrW(m.hwnd, GWL_EXSTYLE);
                let new = if self.app.set.mini.through { old | ex.0 as isize } else { old & !(ex.0 as isize) };
                if old != new {
                    SetWindowLongPtrW(m.hwnd, GWL_EXSTYLE, new);
                    if self.app.set.mini.through {
                        let _ = SetLayeredWindowAttributes(m.hwnd, COLORREF(0), 255, LWA_ALPHA);
                    }
                }
            }
        }
        self.paint_mini();
    }

    fn open_mini(&self) -> Option<Mini> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
            let hwnd = CreateWindowExW(ex, MINI_CLASS, w!("Task Manager small view"), WS_POPUP, 0, 0, 10, 10, None, None, Some(module.into()), None).ok()?;
            let mut at = self.app.set.mini.place.map(|[x, y]| POINT { x, y });
            // A screen that has been unplugged must not take the view with it.
            if at.is_some_and(|p| MonitorFromPoint(POINT { x: p.x + 40, y: p.y + 10 }, MONITOR_DEFAULTTONULL).is_invalid()) {
                at = None;
            }
            let at = at.unwrap_or_else(|| {
                let wa = work_area(POINT { x: 0, y: 0 });
                POINT { x: wa.left + 16, y: wa.top + 16 }
            });
            let _ = SetWindowPos(hwnd, None, at.x, at.y, 10, 10, SWP_NOZORDER | SWP_NOACTIVATE);
            let canvas = Canvas::for_window(self.gfx.clone(), hwnd, 10, 10, scale_of(hwnd)).ok()?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Some(Mini { hwnd, canvas, rows: usize::MAX })
        }
    }

    fn paint_mini(&mut self) {
        let (Some(m), Some(s)) = (&mut self.mini, &self.app.snap) else { return };
        let rows = crate::mini::rows(s, &self.app.set);
        let scale = scale_of(m.hwnd);
        if m.rows != rows.len() || m.canvas.scale != scale {
            m.rows = rows.len();
            let (w, h) = crate::mini::size(rows.len());
            let (w, h) = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
            unsafe {
                let _ = SetWindowPos(m.hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = m.canvas.resize(w as u32, h as u32, scale);
        }
        // Games that open later put themselves on top as well.
        unsafe {
            let _ = SetWindowPos(m.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let opacity = self.app.set.mini.opacity as f32 / 100.0;
        let ok = m.canvas.begin().and_then(|_| {
            crate::mini::draw(&m.canvas, &Theme::load(true), &rows, opacity);
            m.canvas.end()
        });
        if ok.is_err() {
            // The graphics driver was reset: the next reading opens it anew.
            self.closed.extend(self.mini.take());
        }
    }

    // -------------------------------------------------------------- data

    fn take_snapshot(&mut self) -> Vec<After> {
        let s = self.inbox.lock().ok().and_then(|mut b| b.take());
        if let Some(s) = s {
            self.app.deliver(s);
            if self.app.page == Page::Details {
                if let Some(s) = &self.sampler {
                    s.want_gui_objects(self.app.want_gui);
                }
            }
            self.tray_update(false);
            if self.app.set.mini.on {
                if self.mini.is_none() { self.sync_mini() } else { self.paint_mini() }
            }
            self.invalidate();
        }
        self.commands()
    }

    fn remember_place(&mut self) {
        unsafe {
            let mut p = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(self.hwnd, &mut p).is_ok() {
                let r = p.rcNormalPosition;
                self.app.set.window = Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
                // A window that was never opened says nothing about it.
                if !self.unseen {
                    self.app.set.maximized = IsZoomed(self.hwnd).as_bool();
                }
            }
        }
    }
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    (r.right.max(1) as u32, r.bottom.max(1) as u32)
}

/// Vertical bar on a dark tile. `level` runs from 0 to 10.
fn meter_icon(px: i32, level: i32, c: crate::gfx::Color) -> Option<HICON> {
    let n = px as usize;
    let mut bgra = vec![0u8; n * n * 4];
    let edge = (n / 16).max(1);
    let fill_h = (n - 2 * edge) * level.clamp(0, 10) as usize / 10;
    let ink = [(c.b * 255.0) as u8, (c.g * 255.0) as u8, (c.r * 255.0) as u8, 255];
    for y in 0..n {
        for x in 0..n {
            let border = x < edge || y < edge || x >= n - edge || y >= n - edge;
            let v = if border || y >= n - edge - fill_h { ink } else { [0x28, 0x24, 0x20, 255] };
            bgra[(y * n + x) * 4..][..4].copy_from_slice(&v);
        }
    }
    unsafe {
        let color = CreateBitmap(px, px, 1, 32, Some(bgra.as_ptr().cast()));
        let mask = CreateBitmap(px, px, 1, 1, None);
        let i = ICONINFO { fIcon: true.into(), hbmColor: color, hbmMask: mask, ..Default::default() };
        let h = CreateIconIndirect(&i).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        h
    }
}

/// Lets the few native menus follow the app's colours.
fn native_menu_theme(dark: bool) {
    use windows::core::PCSTR;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let Ok(m) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        // 135 = SetPreferredAppMode (2 dark, 3 light), 136 = FlushMenuThemes
        if let Some(f) = GetProcAddress(m, PCSTR(135 as *const u8)) {
            std::mem::transmute::<_, unsafe extern "system" fn(i32) -> i32>(f)(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(m, PCSTR(136 as *const u8)) {
            std::mem::transmute::<_, unsafe extern "system" fn()>(f)();
        }
    }
}

pub fn log(s: &str) {
    use std::io::Write;
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("app.log")) {
        let _ = writeln!(f, "{} {s}", taskmgr_core::util::unix_ms() / 1000);
    }
}

pub struct Start {
    pub page: Option<Page>,
    /// Waits for the previous instance to close, after restarting with other rights.
    pub take_over: bool,
    pub data: Option<std::path::PathBuf>,
    /// Allows a second window next to a running one, for tests.
    pub separate: bool,
    /// Shows only the icon in the notification area.
    pub tray: bool,
}

pub fn run(start: Start) -> anyhow::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = CreateMutexW(None, false, w!("Local\\TaskManagerRS"));
        // A copy with administrator rights keeps the mutex to itself, which also means it is running.
        let already = mutex.is_err() || GetLastError() == ERROR_ALREADY_EXISTS;
        let mutex = mutex.unwrap_or_default();
        if start.take_over {
            WaitForSingleObject(mutex, 6000);
        } else if already && !start.separate {
            if start.tray {
                return Ok(());
            }
            if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), APP_SHOW, WPARAM(start.page.map(|p| p as usize + 1).unwrap_or(0)), LPARAM(0));
                return Ok(());
            }
        }
        WaitForSingleObject(mutex, 0);

        let module = GetModuleHandleW(None)?;
        let exe = format!("{}\\Taskmgr.exe", taskmgr_core::util::system_dir());
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: CLASS,
            hIcon: window_icon(&exe, 32).unwrap_or_default(),
            hIconSm: window_icon(&exe, 16).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&class);
        RegisterClassExW(&WNDCLASSEXW { lpfnWndProc: Some(popup_proc), lpszClassName: POPUP_CLASS, hIcon: HICON::default(), hIconSm: HICON::default(), style: CS_DROPSHADOW, ..class });

        RegisterClassExW(&WNDCLASSEXW { lpfnWndProc: Some(mini_proc), lpszClassName: MINI_CLASS, hIcon: HICON::default(), hIconSm: HICON::default(), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..class });

        let dir = start.data.clone().unwrap_or_else(data_dir);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            CLASS,
            w!("Task Manager"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1100,
            720,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let raw = hwnd.0 as isize;
        let post = move |msg: u32| {
            let _ = PostMessageW(Some(HWND(raw as *mut _)), msg, WPARAM(0), LPARAM(0));
        };
        let mut app = App::new(dir.clone(), Arc::new(move || post(APP_WAKE)));
        app.hwnd = hwnd;
        if let Some(p) = start.page {
            app.page = p;
        }
        place(hwnd, app.set.window);
        let (w, h) = client_size(hwnd);
        let gfx = Gfx::new()?;
        let canvas = Canvas::for_window(gfx.clone(), hwnd, w, h, scale_of(hwnd))?;
        let inbox: Arc<Mutex<Option<Arc<Snapshot>>>> = Arc::default();
        let out = inbox.clone();
        let sampler = Sampler::start(app.set.speed.interval(), dir.join("history"), move |s| {
            if let Ok(mut b) = out.lock() {
                *b = Some(s);
            }
            post(APP_SNAPSHOT);
        });
        app.history = Some(sampler.history.clone());
        app.load_page();
        let (maximized, on_top) = (app.set.maximized, app.set.on_top);
        let mut motion = BOOL(1);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut motion as *mut BOOL).cast()), Default::default());
        let mut mem = Memory::default();
        mem.motion = motion.as_bool();
        let host = Host {
            app,
            gfx,
            canvas,
            theme: Theme::load(true),
            mem,
            icons: Icons::new(move || post(APP_WAKE)),
            hwnd,
            mouse: (-1.0, -1.0),
            tracking: false,
            on_max: false,
            menus: Menus::default(),
            tip: None,
            tip_for: None,
            sampler: Some(sampler),
            inbox,
            tray: false,
            tray_icon: None,
            tray_level: -1,
            mini: None,
            closed: Vec::new(),
            toasts: Vec::new(),
            notice_until: None,
            unseen: start.tray,
            hidden: start.tray,
            dirty: true,
            tree: Default::default(),
        };
        HOST.with(|h| *h.borrow_mut() = Some(host));
        with(|h| h.retheme());

        // Extending the frame over the whole window lets the Mica backdrop show through.
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
        set_attr(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW.0);
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        // A normal instance may ask an elevated one to come forward.
        let _ = ChangeWindowMessageFilterEx(hwnd, APP_SHOW, MSGFLT_ALLOW, None);
        // So may Explorer, which runs without elevation and owns the notification area.
        for m in [APP_TRAY, RegisterWindowMessageW(w!("TaskbarCreated"))] {
            let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
        }
        if on_top {
            after(hwnd, vec![After::OnTop(true)]);
        }
        let _ = taskbar_identity(hwnd, false);
        with(|h| {
            h.pass(Event::Move, false);
            h.paint();
        });
        if start.tray {
            act(hwnd, |h| h.commands());
        } else {
            let _ = ShowWindow(hwnd, if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL });
        }
        SetTimer(Some(hwnd), TICK, 60, None);
        std::thread::spawn(elevate::start_sensors);

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        // Dropping the sampler waits for it to save today's history.
        HOST.with(|h| h.borrow_mut().take());
    }
    Ok(())
}

/// Restores the saved position if it is still on a screen, otherwise centres the window.
unsafe fn place(hwnd: HWND, saved: Option<[i32; 4]>) {
    if let Some([x, y, w, h]) = saved.filter(|r| r[2] >= 300 && r[3] >= 200) {
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        if !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid() {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            return;
        }
    }
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    let wa = work_area(p);
    let _ = SetWindowPos(hwnd, None, wa.left, wa.top, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE);
    let s = scale_of(hwnd);
    let w = ((1180.0 * s) as i32).min(wa.right - wa.left - 40);
    let h = ((760.0 * s) as i32).min(wa.bottom - wa.top - 40);
    let _ = SetWindowPos(hwnd, None, (wa.left + wa.right - w) / 2, (wa.top + wa.bottom - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
}

fn after(hwnd: HWND, list: Vec<After>) {
    for a in list {
        unsafe {
            match a {
                After::Minimize => {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                After::MaximizeRestore => {
                    let _ = ShowWindow(hwnd, if IsZoomed(hwnd).as_bool() { SW_RESTORE } else { SW_MAXIMIZE });
                }
                After::Close => {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                After::Quit => {
                    let _ = PostMessageW(Some(hwnd), APP_QUIT, WPARAM(0), LPARAM(0));
                }
                After::OnTop(on) => {
                    let _ = SetWindowPos(hwnd, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                After::Discard(m) => drop(m),
                After::Hide => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }
}

fn act(hwnd: HWND, f: impl FnOnce(&mut Host) -> Vec<After>) {
    let list = with(f).unwrap_or_default();
    after(hwnd, list);
}

unsafe fn restore(hwnd: HWND) {
    let first = with(|h| {
        h.hidden = false;
        h.invalidate();
        std::mem::take(&mut h.unseen) && h.app.set.maximized
    });
    let _ = ShowWindow(hwnd, if first == Some(true) { SW_SHOWMAXIMIZED } else if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
    let _ = SetForegroundWindow(hwnd);
    act(hwnd, |h| h.commands());
}

fn key_of(vk: u16) -> Option<Key> {
    Some(match VIRTUAL_KEY(vk) {
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_RETURN => Key::Enter,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        VK_TAB => Key::Tab,
        VK_DELETE => Key::Delete,
        VK_BACK => Key::Backspace,
        VK_APPS => Key::Menu,
        VK_F5 => Key::F5,
        _ if (0x30..=0x39).contains(&vk) || (0x41..=0x5A).contains(&vk) => Key::Letter(vk as u8 as char),
        _ => return None,
    })
}

fn point(l: LPARAM) -> POINT {
    POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: ((l.0 >> 16) & 0xFFFF) as i16 as i32 }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

unsafe extern "system" fn mini_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // The whole view is a handle to drag it by.
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_NCRBUTTONUP => {
            mini_menu(hwnd, point(lp));
            LRESULT(0)
        }
        WM_NCLBUTTONDBLCLK => {
            if let Some(main) = with(|h| h.hwnd) {
                restore(main);
            }
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                with(|h| {
                    h.app.set.mini.place = Some([r.left, r.top]);
                    h.app.changed();
                    // The other screen may have another scale.
                    h.paint_mini();
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn mini_menu(hwnd: HWND, p: POINT) {
    use crate::app::Action;
    use crate::settings::{MiniRow, MiniView};
    let Some((main, set)) = with(|h| (h.hwnd, h.app.set.mini.clone())) else { return };
    let (Ok(m), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else { return };
    let tick = |on: bool| MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED };
    for (i, r) in MiniRow::ALL.iter().enumerate() {
        let _ = AppendMenuW(m, tick(set.rows.contains(r)), 10 + i, &HSTRING::from(r.label()));
    }
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    for (i, v) in MiniView::OPACITIES.iter().enumerate() {
        let _ = AppendMenuW(sub, tick(set.opacity == *v), 30 + i, &HSTRING::from(if *v == 0 { "None".to_string() } else { format!("{v}%") }));
    }
    let _ = AppendMenuW(m, MF_POPUP, sub.0 as usize, w!("Background"));
    let _ = AppendMenuW(m, tick(set.through), 1, w!("Click through"));
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(m, MF_STRING, 2, w!("Open Task Manager"));
    let _ = AppendMenuW(m, MF_STRING, 3, w!("Close small view"));
    let _ = SetForegroundWindow(hwnd);
    let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
    let _ = DestroyMenu(m);
    let a = match c.0 {
        1 => Action::MiniThrough(true),
        2 => return restore(main),
        3 => Action::Mini(false),
        i @ 10..=15 => Action::MiniRow(MiniRow::ALL[i as usize - 10]),
        i @ 30..=34 => Action::MiniOpacity(MiniView::OPACITIES[i as usize - 30]),
        _ => return,
    };
    let note = a == Action::MiniThrough(true);
    act(main, |h| {
        h.app.act(a);
        if note {
            h.notify("The small view lets clicks through", "Turn this off with a right click on the Task Manager icon in the notification area.");
        }
        h.commands()
    });
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let zero = LRESULT(0);
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => {
            // Keep Windows' side and bottom borders for resizing, but take over the title bar.
            let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            if r.0 != 0 {
                return r;
            }
            p.rgrc[0].top = top;
            if IsZoomed(hwnd).as_bool() {
                let dpi = GetDpiForWindow(hwnd);
                p.rgrc[0].top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
            }
            zero
        }
        WM_NCHITTEST => {
            let r = DefWindowProcW(hwnd, msg, wp, lp);
            if r.0 != HTCLIENT as isize {
                return r;
            }
            let mut p = point(lp);
            let _ = ScreenToClient(hwnd, &mut p);
            let hit = with(|h| {
                let s = h.scale();
                let q = (p.x as f32 / s, p.y as f32 / s);
                let w = h.canvas.bounds().w;
                if !h.menus.levels.is_empty() || h.app.dialog.is_some() && q.1 >= TITLE_H {
                    return HTCLIENT;
                }
                if !IsZoomed(hwnd).as_bool() && q.1 < 5.0 && q.0 < w - 140.0 {
                    return if q.0 < 8.0 { HTTOPLEFT } else { HTTOP };
                }
                // Reporting the maximize button brings up Windows' snap layouts.
                if caption_rect(1, w).contains(q) {
                    return HTMAXBUTTON;
                }
                if q.1 < TITLE_H && h.mem.at(q).is_none() { HTCAPTION } else { HTCLIENT }
            });
            LRESULT(hit.unwrap_or(HTCLIENT) as isize)
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => {
            let mut p = point(lp);
            let _ = ScreenToClient(hwnd, &mut p);
            with(|h| {
                let s = h.scale();
                let on = msg == WM_NCMOUSEMOVE && wp.0 == HTMAXBUTTON as usize;
                h.over_max(on.then_some((p.x as f32 / s, p.y as f32 / s)));
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_NCLBUTTONDOWN if wp.0 == HTMAXBUTTON as usize => {
            act(hwnd, |h| h.event(Event::Down(Btn::Left)));
            zero
        }
        WM_NCLBUTTONUP if wp.0 == HTMAXBUTTON as usize => {
            act(hwnd, |h| h.event(Event::Up(Btn::Left)));
            zero
        }
        WM_NCRBUTTONUP if wp.0 == HTCAPTION as usize => {
            system_menu(hwnd, point(lp));
            zero
        }
        WM_MOUSEMOVE => {
            let p = point(lp);
            with(|h| {
                if h.menus.levels.is_empty() {
                    let s = h.scale();
                    h.moved(p.x as f32 / s, p.y as f32 / s);
                } else {
                    let mut q = p;
                    let _ = ClientToScreen(hwnd, &mut q);
                    h.menu_move(q);
                }
            });
            zero
        }
        WM_MOUSELEAVE => {
            with(|h| {
                h.tracking = false;
                // Arrives after the pointer has already reached the maximize button.
                if !h.on_max {
                    h.mouse = (-1.0, -1.0);
                }
                h.close_tip();
                h.tip_for = None;
                h.invalidate();
            });
            zero
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK => {
            let p = point(lp);
            let btn = if matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) { Btn::Left } else { Btn::Right };
            act(hwnd, |h| {
                if !h.menus.levels.is_empty() {
                    let mut q = p;
                    let _ = ClientToScreen(hwnd, &mut q);
                    if h.menu_at(q).is_some() {
                        return Vec::new();
                    }
                    // A click elsewhere only closes the menu, except a right click, which opens the next one.
                    h.close_menus();
                    if btn == Btn::Left {
                        return Vec::new();
                    }
                }
                SetCapture(hwnd);
                let s = h.scale();
                h.mouse = (p.x as f32 / s, p.y as f32 / s);
                h.event(if msg == WM_LBUTTONDBLCLK { Event::Double } else { Event::Down(btn) })
            });
            zero
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let p = point(lp);
            act(hwnd, |h| {
                if !h.menus.levels.is_empty() {
                    let mut q = p;
                    let _ = ClientToScreen(hwnd, &mut q);
                    let fresh = h.menus.opened.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
                    return match h.menu_at(q) {
                        Some((n, Some(i))) if !fresh => h.choose(n, i),
                        _ => Vec::new(),
                    };
                }
                let _ = ReleaseCapture();
                let s = h.scale();
                h.mouse = (p.x as f32 / s, p.y as f32 / s);
                h.event(Event::Up(if msg == WM_LBUTTONUP { Btn::Left } else { Btn::Right }))
            });
            zero
        }
        WM_CAPTURECHANGED => {
            if lp.0 != hwnd.0 as isize {
                with(|h| {
                    h.menus = Menus::default();
                    h.mem.active = 0;
                });
            }
            zero
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            act(hwnd, |h| {
                if !h.menus.levels.is_empty() {
                    return Vec::new();
                }
                let mut lines = 3u32;
                let _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some((&mut lines as *mut u32).cast()), Default::default());
                let step = 28.0 * lines.clamp(1, 20) as f32;
                h.event(if msg == WM_MOUSEWHEEL { Event::Wheel(d * step) } else { Event::HWheel(d * step) })
            });
            zero
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let m = mods();
            let Some(k) = key_of(wp.0 as u16) else {
                if VIRTUAL_KEY(wp.0 as u16) == VK_F10 && m.shift {
                    act(hwnd, |h| h.event(Event::Key(Key::Menu)));
                    return zero;
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            };
            // Letters arrive as text unless they are part of a shortcut.
            if matches!(k, Key::Letter(_)) && !m.ctrl && !m.alt {
                return zero;
            }
            if msg == WM_SYSKEYDOWN && k != Key::Letter('N') {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            act(hwnd, |h| if h.menus.levels.is_empty() { h.event(Event::Key(k)) } else { h.menu_key(k) });
            zero
        }
        WM_CHAR => {
            // Characters outside the basic plane come in two halves.
            thread_local!(static HIGH: std::cell::Cell<u16> = const { std::cell::Cell::new(0) });
            let unit = wp.0 as u16;
            if (0xD800..0xDC00).contains(&unit) {
                HIGH.with(|h| h.set(unit));
                return zero;
            }
            let units = [HIGH.with(|h| h.replace(0)), unit];
            let from = if (0xDC00..0xE000).contains(&unit) { 0 } else { 1 };
            if let Some(Ok(ch)) = char::decode_utf16(units[from..].iter().copied()).next().filter(|c| c.as_ref().is_ok_and(|c| !c.is_control())) {
                act(hwnd, |h| {
                    if !h.menus.levels.is_empty() {
                        h.menu_letter(ch);
                        return Vec::new();
                    }
                    // A space on a focused button was already handled as a key.
                    let button = h.mem.hits.iter().any(|x| x.id == h.mem.focus && !matches!(x.role, Role::Edit | Role::Row | Role::Header | Role::Pane));
                    if ch == ' ' && button { Vec::new() } else { h.event(Event::Text(ch)) }
                });
            }
            zero
        }
        WM_SYSCHAR => {
            // Alt+Space opens the system menu; other combinations would only beep.
            if wp.0 == 0x20 { DefWindowProcW(hwnd, msg, wp, lp) } else { zero }
        }
        WM_SETCURSOR => {
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                with(|h| h.cursor());
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            with(|h| h.paint());
            zero
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_GETOBJECT if lp.0 as i32 == windows::Win32::UI::Accessibility::UiaRootObjectId => {
            let root = with(|h| {
                if !h.mem.accessible {
                    h.mem.accessible = true;
                    h.pass(Event::Move, false);
                    h.describe();
                    h.invalidate();
                }
                h.tree.root()
            });
            match root {
                Some(r) => windows::Win32::UI::Accessibility::UiaReturnRawElementProvider(hwnd, wp, lp, &r),
                None => zero,
            }
        }
        APP_UIA => {
            act(hwnd, |h| {
                let id = lp.0 as u64;
                let Some(hit) = h.mem.hits.iter().find(|x| x.id == id).cloned() else { return Vec::new() };
                if wp.0 == 1 || hit.role == Role::Edit {
                    h.mem.focus = id;
                    h.invalidate();
                    return Vec::new();
                }
                // Goes through the same path as a mouse click.
                let old = std::mem::replace(&mut h.mouse, (hit.r.cx(), hit.r.cy()));
                let mut out = h.event(Event::Down(Btn::Left));
                out.extend(h.event(Event::Up(Btn::Left)));
                h.mouse = old;
                out
            });
            zero
        }
        WM_SIZE => {
            let how = wp.0 as u32;
            let hide = with(|h| {
                if how == SIZE_MINIMIZED {
                    if h.app.set.hide_minimized {
                        h.hidden = true;
                        h.sync_tray();
                        return true;
                    }
                    return false;
                }
                h.app.maximized = how == SIZE_MAXIMIZED;
                let (w, hh) = client_size(hwnd);
                let s = scale_of(hwnd);
                if h.canvas.resize(w, hh, s).is_err() {
                    h.rebuild();
                }
                // Draw inside the resize loop, so the content follows the edge.
                h.pass(Event::Move, false);
                h.paint();
                false
            });
            if hide == Some(true) {
                after(hwnd, vec![After::Hide]);
            }
            zero
        }
        WM_GETMINMAXINFO => {
            let s = scale_of(hwnd);
            let m = &mut *(lp.0 as *mut MINMAXINFO);
            m.ptMinTrackSize = POINT { x: (520.0 * s) as i32, y: (360.0 * s) as i32 };
            zero
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            zero
        }
        WM_ACTIVATE => {
            let on = (wp.0 & 0xFFFF) != 0;
            with(|h| {
                h.app.focused = on;
                if !on {
                    h.close_menus();
                    h.close_tip();
                }
                h.invalidate();
            });
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED | WM_THEMECHANGED => {
            with(|h| h.retheme());
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_TIMER if wp.0 == TICK => {
            with(|h| {
                if h.mem.accessible && !uia::listening() {
                    h.mem.accessible = false;
                }
                if h.notice_until.is_some_and(|t| Instant::now() >= t) {
                    h.notice_until = None;
                    h.sync_tray();
                }
                h.menu_tick();
                h.tip_tick();
                if h.app.poll() {
                    h.invalidate();
                }
            });
            zero
        }
        APP_SNAPSHOT => {
            act(hwnd, |h| h.take_snapshot());
            zero
        }
        APP_WAKE => {
            act(hwnd, |h| {
                h.app.poll();
                h.invalidate();
                h.commands()
            });
            zero
        }
        APP_SHOW => {
            restore(hwnd);
            if wp.0 > 0 {
                let p = Page::NAV.into_iter().chain([Page::Settings]).find(|p| *p as usize + 1 == wp.0);
                with(|h| {
                    if let Some(p) = p {
                        h.app.go(p);
                    }
                    h.invalidate();
                });
            }
            zero
        }
        APP_TRAY => {
            match lp.0 as u32 & 0xFFFF {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => restore(hwnd),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd),
                NIN_BALLOONUSERCLICK => restore(hwnd),
                _ => {}
            }
            zero
        }
        WM_CLOSE => {
            let hide = with(|h| {
                h.remember_place();
                h.app.save_now();
                // The small view would go with the app, so it keeps it running too.
                let stay = h.app.set.keep_running || h.app.set.mini.on;
                if stay {
                    h.hidden = true;
                    h.sync_tray();
                }
                stay
            });
            if hide == Some(true) { after(hwnd, vec![After::Hide]) } else { let _ = DestroyWindow(hwnd); }
            zero
        }
        APP_QUIT => {
            with(|h| {
                h.remember_place();
                h.app.save_now();
            });
            let _ = DestroyWindow(hwnd);
            zero
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => {
            with(|h| {
                h.remember_place();
                h.app.save_now();
                // Joins the sampler, which saves the history.
                h.sampler = None;
            });
            zero
        }
        WM_DESTROY => {
            let _ = taskbar_identity(hwnd, true);
            with(|h| {
                h.menus = Menus::default();
                h.tip = None;
                h.mini = None;
                if h.tray {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &h.tray_data());
                }
            });
            PostQuitMessage(0);
            zero
        }
        _ => {
            // Explorer restarted: its notification area is empty now.
            thread_local!(static CREATED: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
            if msg == CREATED.with(|c| *c) {
                with(|h| {
                    h.tray_level = -1;
                    h.tray_update(true);
                });
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

/// Lets a copy pinned to the taskbar keep the name and icon of this window. `off` clears it again,
/// which Windows asks for before the window goes.
unsafe fn taskbar_identity(hwnd: HWND, off: bool) -> windows::core::Result<()> {
    use windows::Win32::Storage::EnhancedStorage::*;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd)?;
    let exe = std::env::current_exe().map(|e| format!("\"{}\"", e.display())).unwrap_or_default();
    let icon = format!("{}\\Taskmgr.exe,0", taskmgr_core::util::system_dir());
    for (key, value) in [
        (PKEY_AppUserModel_RelaunchCommand, exe.as_str()),
        (PKEY_AppUserModel_RelaunchDisplayNameResource, "Task Manager"),
        (PKEY_AppUserModel_RelaunchIconResource, icon.as_str()),
        (PKEY_AppUserModel_ID, "TaskManagerRS"),
    ] {
        store.SetValue(&key, &if off { PROPVARIANT::default() } else { PROPVARIANT::from(value) })?;
    }
    store.Commit()
}

unsafe fn system_menu(hwnd: HWND, p: POINT) {
    let m = GetSystemMenu(hwnd, false);
    let zoomed = IsZoomed(hwnd).as_bool();
    let on = |b: bool| MF_BYCOMMAND | if b { MF_ENABLED } else { MF_GRAYED };
    for (id, b) in [(SC_RESTORE, zoomed), (SC_MOVE, !zoomed), (SC_SIZE, !zoomed), (SC_MINIMIZE, true), (SC_MAXIMIZE, !zoomed), (SC_CLOSE, true)] {
        let _ = EnableMenuItem(m, id, on(b));
    }
    let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
    if c.0 != 0 {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(c.0 as usize), LPARAM(0));
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    let Ok(m) = CreatePopupMenu() else { return };
    let Some((top, mini, through)) = with(|h| (h.app.set.on_top, h.app.set.mini.on, h.app.set.mini.through)) else { return };
    let tick = |on: bool| MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(m, MF_STRING, 1, w!("Open Task Manager"));
    let _ = AppendMenuW(m, tick(top), 2, w!("Always on top"));
    let _ = AppendMenuW(m, tick(mini), 4, w!("Small view"));
    if mini {
        let _ = AppendMenuW(m, tick(through), 5, w!("Click through the small view"));
    }
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(m, MF_STRING, 3, w!("Exit"));
    let _ = SetMenuDefaultItem(m, 1, 0);
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    // The menu closes on an outside click only for the foreground window.
    let _ = SetForegroundWindow(hwnd);
    let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
    let _ = DestroyMenu(m);
    match c.0 {
        1 => restore(hwnd),
        2 => act(hwnd, |h| {
            h.app.set.on_top = !h.app.set.on_top;
            h.app.changed();
            h.app.cmds.push(Cmd::OnTop);
            h.commands()
        }),
        3 => {
            let _ = PostMessageW(Some(hwnd), APP_QUIT, WPARAM(0), LPARAM(0));
        }
        4 | 5 => act(hwnd, |h| {
            h.app.act(if c.0 == 4 { crate::app::Action::Mini(!mini) } else { crate::app::Action::MiniThrough(!through) });
            h.commands()
        }),
        _ => {}
    }
}

/// Shows an error before the window exists.
pub fn fatal(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Task Manager"), MB_ICONERROR);
    }
}
