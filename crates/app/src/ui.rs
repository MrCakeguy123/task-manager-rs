//! Immediate-mode interface: every pass lays out, draws and handles one input event.
//!
//! Widgets register the area they cover. The pointer is matched against the areas of the previous
//! pass, last one on top, so overlapping widgets resolve the way they look.

use std::collections::HashMap;
use std::time::Instant;

use crate::gfx::{rect, Align, Canvas, Font, Rect};
use crate::icons::Icons;
use crate::theme::*;

pub type Id = u64;

pub const fn id(s: &str) -> Id {
    let b = s.as_bytes();
    let (mut h, mut i) = (0xcbf2_9ce4_8422_2325u64, 0);
    while i < b.len() {
        h = (h ^ b[i] as u64).wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    h
}

pub const fn sub(a: Id, b: u64) -> Id {
    (a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15)).rotate_left(23).wrapping_mul(0x0100_0000_01b3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Btn {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Space,
    Escape,
    Tab,
    Delete,
    Backspace,
    Menu,
    F5,
    Letter(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// Only draws.
    Paint,
    Move,
    Leave,
    Down(Btn),
    Up(Btn),
    Double,
    Wheel(f32),
    HWheel(f32),
    Key(Key),
    Text(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Button,
    Tab,
    Check,
    Edit,
    Row,
    Header,
    Link,
    Text,
    /// Takes input but has no meaning to assistive tools.
    Pane,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub id: Id,
    pub r: Rect,
    pub layer: u8,
    pub role: Role,
    pub name: String,
    /// More about it, for assistive tools.
    pub detail: String,
    pub on: bool,
    /// Top and bottom without clipping, for a widget that its page can scroll to.
    pub reach: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Arrow,
    Hand,
    IBeam,
    SizeWE,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Resp {
    pub hover: bool,
    pub held: bool,
    pub pressed: bool,
    pub click: bool,
    pub double: bool,
    pub right: bool,
    pub focus: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Scroll {
    pub pos: f32,
    pub target: f32,
    pub max: f32,
}

impl Scroll {
    pub fn jump(&mut self, to: f32) {
        self.target = to.clamp(0.0, self.max);
        self.pos = self.target;
    }
    pub fn glide(&mut self, to: f32) {
        self.target = to.clamp(0.0, self.max);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Edit {
    id: Id,
    caret: usize,
    anchor: usize,
    scroll: f32,
}

/// What survives between passes.
pub struct Memory {
    pub hot: Id,
    pub active: Id,
    pub focus: Id,
    /// The focus outline shows only after keyboard navigation.
    pub ring: bool,
    pub hits: Vec<Hit>,
    next: Vec<Hit>,
    anims: HashMap<Id, f32>,
    pub press_at: (f32, f32),
    pub drag_from: f32,
    last: Instant,
    dt: f32,
    /// Something still moves, so another frame is needed.
    pub animating: bool,
    scrolls: HashMap<Id, Scroll>,
    edit: Edit,
    pub cursor: Cursor,
    pub tip: Option<(Id, Rect, String)>,
    /// Turned off for snapshots and when Windows animations are off.
    pub motion: bool,
    /// An assistive tool is listening, so rows describe themselves in full.
    pub accessible: bool,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            hot: 0,
            active: 0,
            focus: 0,
            ring: false,
            hits: Vec::new(),
            next: Vec::new(),
            anims: HashMap::new(),
            press_at: (0.0, 0.0),
            drag_from: 0.0,
            last: Instant::now(),
            dt: 0.0,
            animating: false,
            scrolls: HashMap::new(),
            edit: Edit::default(),
            cursor: Cursor::Arrow,
            tip: None,
            motion: true,
            accessible: false,
        }
    }
}

impl Memory {
    pub fn scroll(&mut self, id: Id) -> &mut Scroll {
        self.scrolls.entry(id).or_default()
    }
    fn top_layer(&self) -> u8 {
        self.hits.iter().map(|h| h.layer).max().unwrap_or(0)
    }
    pub fn at(&self, p: (f32, f32)) -> Option<&Hit> {
        let top = self.top_layer();
        self.hits.iter().rev().find(|h| h.layer == top && h.r.contains(p))
    }
}

pub struct Ui<'a> {
    pub c: &'a mut Canvas,
    pub t: &'a Theme,
    pub m: &'a mut Memory,
    pub icons: &'a mut Icons,
    pub ev: Event,
    pub mouse: (f32, f32),
    pub mods: Mods,
    layer: u8,
    clips: Vec<Rect>,
    /// Set while a page registers controls that it can scroll to.
    pub reach: bool,
}

impl<'a> Ui<'a> {
    pub fn begin(c: &'a mut Canvas, t: &'a Theme, m: &'a mut Memory, icons: &'a mut Icons, ev: Event, mouse: (f32, f32), mods: Mods) -> Self {
        let now = Instant::now();
        if c.draw {
            m.dt = now.duration_since(m.last).as_secs_f32().min(0.05);
            m.last = now;
            m.animating = false;
        } else {
            m.dt = 0.0;
        }
        m.cursor = Cursor::Arrow;
        m.tip = None;
        m.next.clear();
        let hot = if ev == Event::Leave { 0 } else { m.at(mouse).map(|h| h.id).unwrap_or(0) };
        // While a button is held, only the pressed widget reacts.
        m.hot = if m.active != 0 && hot != m.active { 0 } else { hot };
        if matches!(ev, Event::Down(_)) {
            m.press_at = mouse;
            m.ring = false;
            m.focus = 0;
        }
        let bounds = c.bounds();
        let mut ui = Self { c, t, m, icons, ev, mouse, mods, reach: false, layer: 0, clips: vec![bounds] };
        if ev == Event::Key(Key::Tab) {
            ui.step_focus();
        }
        ui
    }

    pub fn finish(self) {
        if matches!(self.ev, Event::Up(Btn::Left) | Event::Leave) {
            self.m.active = 0;
        }
        std::mem::swap(&mut self.m.hits, &mut self.m.next);
    }

    fn step_focus(&mut self) {
        let top = self.m.top_layer();
        let list: Vec<Id> = self
            .m
            .hits
            .iter()
            .filter(|h| h.layer == top && !matches!(h.role, Role::Pane | Role::Text | Role::Row | Role::Header) && (h.r.w > 0.0 && h.r.h > 0.0 || h.reach.is_some()))
            .map(|h| h.id)
            .collect();
        if list.is_empty() {
            return;
        }
        let at = list.iter().position(|i| *i == self.m.focus);
        let n = list.len();
        let next = match (at, self.mods.shift) {
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
            (None, false) => 0,
            (None, true) => n - 1,
        };
        self.m.focus = list[next];
        self.m.ring = true;
        self.m.edit.id = 0;
    }

    /// Widgets registered inside `f` sit above everything drawn before and block it.
    pub fn modal<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.layer += 1;
        let r = f(self);
        self.layer -= 1;
        r
    }

    pub fn clip<R>(&mut self, r: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        let now = r.intersect(*self.clips.last().unwrap_or(&r));
        self.clips.push(now);
        self.c.clip(r);
        let out = f(self);
        self.c.unclip();
        self.clips.pop();
        out
    }

    pub fn visible(&self, r: Rect) -> bool {
        let v = r.intersect(*self.clips.last().unwrap_or(&r));
        v.w > 0.0 && v.h > 0.0
    }

    /// Eases towards 1 while `on`, towards 0 otherwise.
    pub fn fade(&mut self, id: Id, on: bool, ms: f32) -> f32 {
        let goal = if on { 1.0 } else { 0.0 };
        self.ease(id, goal, ms)
    }

    pub fn ease(&mut self, id: Id, goal: f32, ms: f32) -> f32 {
        let motion = self.m.motion;
        let v = self.m.anims.entry(id).or_insert(goal);
        if !motion {
            *v = goal;
            return goal;
        }
        if (*v - goal).abs() > 0.004 {
            // Exponential approach that covers 95% in `ms`.
            *v += (goal - *v) * (1.0 - (-3.0 * self.m.dt * 1000.0 / ms).exp());
            self.m.animating = true;
        } else {
            *v = goal;
        }
        *v
    }

    // ------------------------------------------------------------ input

    pub fn hit(&mut self, id: Id, r: Rect, role: Role, name: &str) -> Resp {
        self.hit_on(id, r, role, name, false)
    }

    pub fn hit_on(&mut self, id: Id, r: Rect, role: Role, name: &str, on: bool) -> Resp {
        let vis = r.intersect(*self.clips.last().unwrap_or(&r));
        self.m.next.push(Hit { id, r: vis, layer: self.layer, role, name: name.to_string(), detail: String::new(), on, reach: self.reach.then_some((r.y, r.bottom())) });
        let hover = self.m.hot == id;
        let mut out = Resp { hover, ..Default::default() };
        match self.ev {
            Event::Down(b) if hover => {
                if b == Btn::Left {
                    self.m.active = id;
                    out.pressed = true;
                }
                if role != Role::Pane {
                    self.m.focus = id;
                }
            }
            Event::Double if hover => {
                self.m.active = id;
                self.m.focus = id;
                out.pressed = true;
                out.double = true;
            }
            Event::Up(Btn::Left) if self.m.active == id => out.click = hover,
            Event::Up(Btn::Right) if hover => out.right = true,
            Event::Key(Key::Enter | Key::Space) if self.m.focus == id && !matches!(role, Role::Edit | Role::Row | Role::Pane) => out.click = true,
            _ => {}
        }
        out.held = self.m.active == id;
        out.focus = self.m.focus == id;
        out
    }

    /// Adds a description to the widget registered last.
    pub fn describe(&mut self, text: String) {
        if let Some(h) = self.m.next.last_mut() {
            h.detail = text;
        }
    }

    pub fn tip(&mut self, id: Id, r: Rect, text: &str) {
        if self.m.hot == id && self.m.active == 0 && !text.is_empty() {
            self.m.tip = Some((id, r, text.to_string()));
        }
    }

    pub fn ring(&mut self, id: Id, r: Rect, radius: f32) {
        if self.m.focus == id && self.m.ring {
            self.c.stroke_round(r, radius, self.t.text, 2.0);
        }
    }

    // --------------------------------------------------------- widgets

    /// Flat button with an icon and text, as on Task Manager's command bar.
    pub fn command(&mut self, id: Id, r: Rect, icon: char, label: &str, name: &str, enabled: bool) -> bool {
        let resp = self.hit(id, r, Role::Button, name);
        let t = self.t;
        if enabled {
            let h = self.fade(id, resp.hover, 90.0);
            self.c.fill_round(r.inset(2.0, 6.0), 4.0, if resp.held { t.pressed } else { t.hover.alpha(h) });
        }
        let color = if !enabled { t.disabled } else if resp.held { t.text2 } else { t.text };
        let more = icon == crate::theme::icon::MORE;
        self.c.glyph(icon, if more { rect(r.x, r.y + 1.0, r.w, r.h) } else { rect(r.x + 12.0, r.y, 16.0, r.h) }, if more { 20.0 } else { 16.0 }, color);
        if !label.is_empty() {
            self.c.text(label, r.from_left(36.0), CAPTION, color, Align::Left);
        }
        self.ring(id, r.inset(2.0, 6.0), 4.0);
        enabled && resp.click
    }

    pub fn command_width(&self, label: &str) -> f32 {
        if label.is_empty() { 44.0 } else { 36.0 + self.c.text_width(label, CAPTION).ceil() + 12.0 }
    }

    pub fn icon_button(&mut self, id: Id, r: Rect, icon: char, size: f32, name: &str) -> bool {
        let resp = self.hit(id, r, Role::Button, name);
        let h = self.fade(id, resp.hover, 90.0);
        self.c.fill_round(r, 4.0, if resp.held { self.t.pressed } else { self.t.hover.alpha(h) });
        self.c.glyph(icon, r, size, if resp.held { self.t.text2 } else { self.t.text });
        self.ring(id, r, 4.0);
        self.tip(id, r, name);
        resp.click
    }

    /// Three lines, spaced as in Windows' own navigation button.
    pub fn menu_button(&mut self, id: Id, r: Rect, name: &str) -> bool {
        let resp = self.hit(id, r, Role::Button, name);
        let h = self.fade(id, resp.hover, 90.0);
        self.c.fill_round(r, 4.0, if resp.held { self.t.pressed } else { self.t.hover.alpha(h) });
        for y in [-4.9, -0.25, 4.1] {
            self.c.fill_exact(rect(r.cx() - 7.32, r.cy() + y, 14.7, 0.875), if resp.held { self.t.text2 } else { self.t.text });
        }
        self.ring(id, r, 4.0);
        self.tip(id, r, name);
        resp.click
    }

    pub fn button(&mut self, id: Id, r: Rect, label: &str, accent: bool, enabled: bool) -> bool {
        let resp = self.hit(id, r, Role::Button, label);
        let t = self.t;
        let h = self.fade(id, resp.hover && enabled, 90.0);
        if accent && enabled {
            self.c.fill_round(r, 4.0, t.accent.alpha(if resp.held { 0.8 } else { 1.0 - 0.1 * h }));
        } else {
            let bg = if resp.held { t.control_pressed } else { t.control.mix(t.control_hover, h) };
            self.c.fill_round(r, 4.0, bg);
            self.c.stroke_round(r, 4.0, t.control_edge, self.c.hair());
        }
        let color = if !enabled { t.disabled } else if accent { t.on_accent } else { t.text };
        self.c.text(label, r.inset(8.0, 0.0), BODY, color, Align::Center);
        self.ring(id, r.inset(-3.0, -3.0), 6.0);
        enabled && resp.click
    }

    pub fn link(&mut self, id: Id, x: f32, cy: f32, label: &str, f: Font) -> bool {
        let r = rect(x, cy - 12.0, self.c.text_width(label, f), 24.0);
        let resp = self.hit(id, r, Role::Link, label);
        if resp.hover {
            self.m.cursor = Cursor::Hand;
        }
        let c = if resp.hover { self.t.accent } else { self.t.accent_text };
        self.c.text(label, rect(r.x, r.y, r.w + 4.0, r.h), f, c, Align::Left);
        if resp.hover {
            self.c.hline(r.x, r.cy() + f.size * 0.55, r.w, c);
        }
        self.ring(id, r.inset(-3.0, 1.0), 3.0);
        resp.click
    }

    pub fn checkbox(&mut self, id: Id, r: Rect, label: &str, on: &mut bool) -> bool {
        let resp = self.hit_on(id, r, Role::Check, label, *on);
        let b = rect(r.x, r.cy() - 10.0, 20.0, 20.0);
        self.check_box(id, b, *on, resp.hover, resp.held);
        self.c.text(label, r.from_left(28.0), BODY, self.t.text, Align::Left);
        self.ring(id, r.inset(-3.0, 1.0), 4.0);
        if resp.click {
            *on = !*on;
        }
        resp.click
    }

    pub fn check_box(&mut self, id: Id, b: Rect, on: bool, hover: bool, held: bool) {
        let t = self.t;
        let v = self.fade(sub(id, 7), on, 80.0);
        if v < 1.0 {
            self.c.fill_round(b, 4.0, if held { t.pressed } else if hover { t.hover } else { t.control.alpha(0.6) });
            self.c.stroke_round(b, 4.0, t.text3, self.c.hair());
        }
        if v > 0.0 {
            self.c.fill_round(b, 4.0, t.accent.alpha(v * if hover { 0.9 } else { 1.0 }));
            self.c.glyph(icon::CHECK, b, b.w * 0.6, t.on_accent.alpha(v));
        }
    }

    pub fn toggle(&mut self, id: Id, r: Rect, label: &str, on: &mut bool) -> bool {
        let resp = self.hit_on(id, r, Role::Check, label, *on);
        let t = self.t;
        let v = self.fade(id, *on, 120.0);
        let b = rect(r.right() - 40.0, r.cy() - 10.0, 40.0, 20.0);
        self.c.fill_round(b, 10.0, if resp.hover { t.hover } else { t.control });
        self.c.stroke_round(b, 10.0, t.text3, self.c.hair());
        if v > 0.0 {
            self.c.fill_round(b, 10.0, t.accent.alpha(v));
        }
        let radius = if resp.hover { 7.0 } else { 6.0 };
        self.c.circle(b.x + 10.0 + 20.0 * v, b.cy(), radius, t.text2.mix(t.on_accent, v));
        self.c.text(if *on { "On" } else { "Off" }, r.less_right(52.0), BODY, t.text, Align::Right);
        self.ring(id, b.inset(-4.0, -4.0), 14.0);
        if resp.click {
            *on = !*on;
        }
        resp.click
    }

    /// Shows the current choice; the caller opens the list when this returns true.
    pub fn combo(&mut self, id: Id, r: Rect, value: &str, name: &str) -> bool {
        let resp = self.hit(id, r, Role::Button, &format!("{name}: {value}"));
        let t = self.t;
        let h = self.fade(id, resp.hover, 90.0);
        self.c.fill_round(r, 4.0, if resp.held { t.control_pressed } else { t.control.mix(t.control_hover, h) });
        self.c.stroke_round(r, 4.0, t.control_edge, self.c.hair());
        self.c.text(value, r.from_left(11.0).less_right(32.0), BODY, t.text, Align::Left);
        self.c.glyph(icon::DOWN, rect(r.right() - 32.0, r.y, 32.0, r.h), 12.0, t.text2);
        self.ring(id, r.inset(-3.0, -3.0), 6.0);
        resp.click
    }

    // --------------------------------------------------------- scrolling

    /// Applies wheel input over `view` and returns the scroll offset for content `h` tall.
    pub fn scroll(&mut self, id: Id, view: Rect, h: f32) -> f32 {
        let over = view.contains(self.mouse) && self.m.top_layer() == self.layer;
        let dt = self.m.dt;
        let motion = self.m.motion;
        let s = self.m.scrolls.entry(id).or_default();
        s.max = (h - view.h).max(0.0);
        s.target = s.target.clamp(0.0, s.max);
        s.pos = s.pos.clamp(0.0, s.max);
        if let (Event::Wheel(d), true) = (self.ev, over) {
            s.glide(s.target - d);
        }
        if (s.pos - s.target).abs() > 0.3 && motion {
            s.pos += (s.target - s.pos) * (1.0 - (-dt * 22.0).exp());
            self.m.animating = true;
        } else {
            s.pos = s.target;
        }
        self.c.snap(s.pos)
    }

    /// Keyboard for a page of controls: the usual keys move it, and Tab brings hidden ones into view.
    /// The controls have to be registered with `reach` on.
    pub fn scroll_keys(&mut self, id: Id, view: Rect) {
        let Event::Key(k) = self.ev else { return };
        if self.m.top_layer() != self.layer {
            return;
        }
        let edits = self.m.next.iter().any(|h| h.id == self.m.focus && h.role == Role::Edit);
        let focus = self.m.next.iter().find(|h| h.id == self.m.focus).and_then(|h| h.reach);
        let s = self.m.scrolls.entry(id).or_default();
        match k {
            Key::Tab => {
                if let Some((top, bottom)) = focus {
                    if top < view.y + 20.0 {
                        s.glide(s.pos + top - view.y - 60.0);
                    } else if bottom > view.bottom() - 20.0 {
                        s.glide(s.pos + bottom - view.bottom() + 60.0);
                    }
                }
            }
            Key::PageDown => s.glide(s.target + view.h * 0.85),
            Key::PageUp => s.glide(s.target - view.h * 0.85),
            Key::Home if !edits => s.glide(0.0),
            Key::End if !edits => s.glide(s.max),
            _ => {}
        }
    }

    /// Thin Windows 11 scroll bar that widens under the pointer. Draw it after the content.
    pub fn vbar(&mut self, id: Id, view: Rect) {
        let s = *self.m.scroll(id);
        if s.max <= 0.5 {
            return;
        }
        let bar = sub(id, 1);
        let track = rect(view.right() - 12.0, view.y, 12.0, view.h);
        let resp = self.hit(bar, track, Role::Pane, "");
        let wide = self.fade(bar, resp.hover || resp.held, 110.0);
        let inner = track.inset(0.0, 16.0);
        let len = (inner.h * view.h / (view.h + s.max)).max(24.0).min(inner.h);
        let y = inner.y + (inner.h - len) * s.pos / s.max;
        if resp.pressed {
            if self.mouse.1 >= y && self.mouse.1 < y + len {
                self.m.drag_from = self.mouse.1 - y;
            } else {
                // A click on the track pages towards the pointer.
                let page = if self.mouse.1 < y { -view.h } else { view.h };
                let to = s.target + page;
                self.m.scroll(id).glide(to);
                self.m.drag_from = f32::NAN;
            }
        } else if resp.held && !self.m.drag_from.is_nan() && inner.h > len {
            let to = (self.mouse.1 - self.m.drag_from - inner.y) / (inner.h - len) * s.max;
            self.m.scroll(id).jump(to);
        }
        if wide > 0.0 {
            self.c.fill_round(track, 6.0, self.t.menu.alpha(0.9 * wide));
            let c = self.t.scroll.alpha(wide);
            self.c.glyph('\u{EDDB}', rect(track.x, track.y + 2.0, 12.0, 12.0), 8.0, c);
            self.c.glyph('\u{EDDC}', rect(track.x, track.bottom() - 14.0, 12.0, 12.0), 8.0, c);
        }
        let w = 2.0 + 4.0 * wide;
        let x = track.right() - 10.0 + 1.0 * wide - (w - 2.0) / 2.0;
        self.c.fill_round(rect(x, y, w, len), w / 2.0, self.t.scroll);
    }

    // ---------------------------------------------------------- text field

    pub fn text_field(&mut self, id: Id, r: Rect, text: &mut String, name: &str) -> bool {
        let resp = self.hit(id, r, Role::Edit, name);
        if resp.hover {
            self.m.cursor = Cursor::IBeam;
        }
        let f = BODY;
        let chars: Vec<char> = text.chars().collect();
        let n = chars.len();
        let upto = |c: &Canvas, i: usize| c.text_width(&chars[..i].iter().collect::<String>(), f);
        if resp.focus && self.m.edit.id != id {
            self.m.edit = Edit { id, caret: n, anchor: if self.m.ring { 0 } else { n }, scroll: 0.0 };
        }
        let mut e = self.m.edit;
        let mine = resp.focus && e.id == id;
        let mut changed = false;
        if mine {
            e.caret = e.caret.min(n);
            e.anchor = e.anchor.min(n);
            let pick = |c: &Canvas, x: f32| {
                let x = x - r.x + e.scroll;
                (0..=n).min_by(|a, b| (upto(c, *a) - x).abs().total_cmp(&(upto(c, *b) - x).abs())).unwrap_or(0)
            };
            if resp.double {
                (e.anchor, e.caret) = (0, n);
            } else if resp.pressed {
                e.caret = pick(self.c, self.mouse.0);
                if !self.mods.shift {
                    e.anchor = e.caret;
                }
            } else if resp.held && self.ev == Event::Move {
                e.caret = pick(self.c, self.mouse.0);
            }
            let (a, b) = (e.caret.min(e.anchor), e.caret.max(e.anchor));
            let mut replace: Option<(usize, usize, String)> = None;
            let word = |from: usize, back: bool| {
                let mut i = from;
                if back {
                    while i > 0 && chars[i - 1] == ' ' {
                        i -= 1;
                    }
                    while i > 0 && chars[i - 1] != ' ' {
                        i -= 1;
                    }
                } else {
                    while i < n && chars[i] != ' ' {
                        i += 1;
                    }
                    while i < n && chars[i] == ' ' {
                        i += 1;
                    }
                }
                i
            };
            let mut go = None;
            match self.ev {
                Event::Text(ch) if !ch.is_control() => replace = Some((a, b, ch.to_string())),
                Event::Key(k) => match k {
                    Key::Left => go = Some(if self.mods.ctrl { word(e.caret, true) } else if a != b && !self.mods.shift { a } else { e.caret.saturating_sub(1) }),
                    Key::Right => go = Some(if self.mods.ctrl { word(e.caret, false) } else if a != b && !self.mods.shift { b } else { (e.caret + 1).min(n) }),
                    Key::Home => go = Some(0),
                    Key::End => go = Some(n),
                    Key::Backspace if a != b => replace = Some((a, b, String::new())),
                    Key::Backspace if a > 0 => replace = Some((if self.mods.ctrl { word(a, true) } else { a - 1 }, a, String::new())),
                    Key::Delete if a != b => replace = Some((a, b, String::new())),
                    Key::Delete if b < n => replace = Some((b, if self.mods.ctrl { word(b, false) } else { b + 1 }, String::new())),
                    Key::Letter('A') if self.mods.ctrl => (e.anchor, e.caret) = (0, n),
                    Key::Letter('C') if self.mods.ctrl && a != b => crate::clipboard::set(&chars[a..b].iter().collect::<String>()),
                    Key::Letter('X') if self.mods.ctrl && a != b => {
                        crate::clipboard::set(&chars[a..b].iter().collect::<String>());
                        replace = Some((a, b, String::new()));
                    }
                    Key::Letter('V') if self.mods.ctrl => {
                        let s: String = crate::clipboard::get().unwrap_or_default().chars().filter(|c| !c.is_control()).take(256).collect();
                        replace = Some((a, b, s));
                    }
                    _ => {}
                },
                _ => {}
            }
            if let Some(to) = go {
                e.caret = to;
                if !self.mods.shift {
                    e.anchor = to;
                }
            }
            if let Some((a, b, s)) = replace {
                let added = s.chars().count();
                *text = chars[..a].iter().collect::<String>() + &s + &chars[b..].iter().collect::<String>();
                e.caret = a + added;
                e.anchor = e.caret;
                changed = true;
            }
        }
        // `text` may have changed above, so measure it again for drawing.
        let now: Vec<char> = text.chars().collect();
        let at = |c: &Canvas, i: usize| c.text_width(&now[..i.min(now.len())].iter().collect::<String>(), f);
        if mine {
            let cx = at(self.c, e.caret);
            e.scroll = e.scroll.min(cx).max(cx - r.w + 2.0).max(0.0);
            self.m.edit = e;
        } else if self.m.edit.id == id {
            self.m.edit.id = 0;
        }
        let scroll = if mine { e.scroll } else { 0.0 };
        let t = self.t;
        self.clip(r, |ui| {
            if mine && e.caret != e.anchor {
                let (a, b) = (at(ui.c, e.caret.min(e.anchor)), at(ui.c, e.caret.max(e.anchor)));
                ui.c.fill(rect(r.x + a - scroll, r.cy() - 10.0, b - a, 20.0), t.accent.alpha(0.45));
            }
            ui.c.text(text, rect(r.x - scroll, r.y, r.w + scroll + 2000.0, r.h), f, t.text, Align::Left);
            if mine {
                ui.c.vline(r.x + at(ui.c, e.caret) - scroll, r.cy() - 9.0, 18.0, t.text);
            }
        });
        changed
    }

    /// A rounded card, the building block of the Settings and Sensors pages.
    pub fn card(&mut self, r: Rect) {
        self.c.fill_round(r, 4.0, self.t.card);
        self.c.stroke_round(r, 4.0, self.t.card_edge, self.c.hair());
    }
}
