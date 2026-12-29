//! Renders the interface to image files without opening a window, and drives it with a script.
//!
//! `TaskManager.exe --snapshot out.png --page processes --size 1315x808 --do "click 72,200; key Down"`

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use taskmgr_core::history::{now_minute, History, Minute};
use taskmgr_core::system::Collector;

use crate::app::{App, Cmd, Item, Page};
use crate::gfx::{Canvas, Gfx};
use crate::icons::Icons;
use crate::menu::Panel;
use crate::settings::Look;
use crate::theme::{system_dark, Theme};
use crate::ui::{Btn, Event, Key, Memory, Mods, Ui};

pub struct Options {
    pub out: PathBuf,
    pub page: Option<Page>,
    pub size: (u32, u32),
    pub scale: f32,
    pub look: Look,
    /// Readings to take before drawing, so graphs have content.
    pub warm: u32,
    pub script: String,
    pub dir: PathBuf,
    pub inactive: bool,
    /// Fills App history with made-up days, to look at its graphs.
    pub sample_history: bool,
    /// Invented programs and readings, for pictures that show nobody's PC.
    pub demo: bool,
    /// Adds an invented laptop battery: "charging", or its charge in percent.
    pub battery: Option<String>,
    /// Draws the small view instead of the window.
    pub mini: bool,
}

pub struct Stage {
    pub app: App,
    canvas: Canvas,
    theme: Theme,
    mem: Memory,
    icons: Icons,
    mouse: (f32, f32),
    menu: Option<(Panel, (f32, f32))>,
    demo: bool,
    battery: Option<String>,
    ticks: u64,
    pub collector: Collector,
}

impl Stage {
    pub fn new(o: &Options) -> anyhow::Result<Self> {
        let gfx = Gfx::new()?;
        let canvas = Canvas::offscreen(gfx, (o.size.0 as f32 * o.scale) as u32, (o.size.1 as f32 * o.scale) as u32, o.scale)?;
        let mut app = App::new(o.dir.clone(), Arc::new(|| {}));
        app.live_actions = false;
        app.focused = !o.inactive;
        if let Some(p) = o.page {
            app.page = p;
        }
        let mut h = History::load(&o.dir.join("history"));
        if o.sample_history {
            sample_days(&mut h);
        }
        app.history = Some(Arc::new(RwLock::new(h)));
        let dark = match o.look {
            Look::System => system_dark(),
            l => l == Look::Dark,
        };
        let mut mem = Memory::default();
        mem.motion = false;
        Ok(Self { app, canvas, theme: Theme::load(dark), mem, icons: Icons::new(|| {}), mouse: (-1.0, -1.0), menu: None, demo: o.demo, battery: o.battery.clone(), ticks: 0, collector: Collector::new() })
    }

    pub fn tick(&mut self) {
        let mut s = self.collector.sample();
        self.ticks += 1;
        if self.demo {
            crate::demo::dress(&mut s, self.ticks);
        }
        if let Some(b) = &self.battery {
            crate::demo::add_battery(&mut s, self.ticks, b);
        }
        let s = Arc::new(s);
        if let Some(mut h) = self.app.history.as_ref().and_then(|h| h.write().ok()) {
            h.add(&s);
        }
        self.app.deliver(s);
    }

    fn pass(&mut self, ev: Event, mods: Mods, draw: bool) -> anyhow::Result<()> {
        self.canvas.draw = draw;
        if draw {
            self.canvas.begin()?;
            self.canvas.fill(self.canvas.bounds(), self.theme.mica);
        }
        let mut ui = Ui::begin(&mut self.canvas, &self.theme, &mut self.mem, &mut self.icons, ev, self.mouse, mods);
        self.app.frame(&mut ui);
        ui.finish();
        for c in std::mem::take(&mut self.app.cmds) {
            if let Cmd::Menu { items, at, width } = c {
                self.menu = Some((Panel::new(&self.canvas, items, width), at));
            }
        }
        if draw {
            if let Some((p, at)) = &self.menu {
                let b = self.canvas.bounds();
                let at = (at.0.min(b.w - p.size.0 - 4.0), at.1.min((b.h - p.size.1 - 4.0).max(4.0)));
                p.draw(&self.canvas, &self.theme, at, true);
            }
            self.canvas.end()?;
        }
        Ok(())
    }

    pub fn event(&mut self, ev: Event, mods: Mods) -> anyhow::Result<()> {
        // The first pass registers what is under the pointer, the second one reacts.
        self.pass(Event::Move, mods, false)?;
        self.pass(ev, mods, false)?;
        self.pass(Event::Move, mods, false)
    }

    fn choose(&mut self, label: &str) -> anyhow::Result<()> {
        fn find(items: &[Item], label: &str) -> Option<Item> {
            items.iter().find_map(|i| if i.label.eq_ignore_ascii_case(label) { Some(i.clone()) } else { find(&i.sub, label) })
        }
        let (p, _) = self.menu.take().ok_or_else(|| anyhow::anyhow!("no menu is open"))?;
        let i = find(&p.items, label).ok_or_else(|| anyhow::anyhow!("the menu has no entry '{label}': {:?}", p.items.iter().map(|i| &i.label).collect::<Vec<_>>()))?;
        anyhow::ensure!(i.enabled, "'{label}' is disabled");
        if let Some(a) = i.action {
            self.app.act(a);
        }
        self.pass(Event::Move, Mods::default(), false)
    }

    /// Runs script steps separated by `;`.
    pub fn run(&mut self, script: &str) -> anyhow::Result<()> {
        for step in script.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (cmd, arg) = step.split_once(' ').unwrap_or((step, ""));
            let point = || -> anyhow::Result<(f32, f32)> {
                let (x, y) = arg.split_once(',').ok_or_else(|| anyhow::anyhow!("'{step}' needs x,y"))?;
                Ok((x.trim().parse()?, y.trim().parse()?))
            };
            let none = Mods::default();
            match cmd {
                "move" => {
                    self.mouse = point()?;
                    self.event(Event::Move, none)?;
                }
                "click" | "right" | "double" | "ctrl-click" | "shift-click" => {
                    self.mouse = point()?;
                    let mods = Mods { ctrl: cmd == "ctrl-click", shift: cmd == "shift-click", alt: false };
                    let b = if cmd == "right" { Btn::Right } else { Btn::Left };
                    self.event(if cmd == "double" { Event::Double } else { Event::Down(b) }, mods)?;
                    self.event(Event::Up(b), mods)?;
                }
                // Clicks a widget by its accessible name, or by how that name starts.
                "press" => {
                    self.pass(Event::Move, none, false)?;
                    let h = self.mem.hits.iter().rev().find(|h| h.name.eq_ignore_ascii_case(arg)).or_else(|| self.mem.hits.iter().find(|h| h.name.starts_with(arg))).cloned().ok_or_else(|| anyhow::anyhow!("nothing is called '{arg}'"))?;
                    self.mouse = (h.r.cx(), h.r.cy());
                    self.event(Event::Down(Btn::Left), none)?;
                    self.event(Event::Up(Btn::Left), none)?;
                }
                "drag" => {
                    let (a, b) = arg.split_once(' ').ok_or_else(|| anyhow::anyhow!("'{step}' needs two points"))?;
                    let p = |s: &str| -> anyhow::Result<(f32, f32)> {
                        let (x, y) = s.split_once(',').ok_or_else(|| anyhow::anyhow!("bad point"))?;
                        Ok((x.parse()?, y.parse()?))
                    };
                    self.mouse = p(a)?;
                    self.event(Event::Down(Btn::Left), none)?;
                    self.mouse = p(b)?;
                    self.event(Event::Move, none)?;
                    self.event(Event::Up(Btn::Left), none)?;
                }
                "wheel" => self.event(Event::Wheel(arg.parse()?), none)?,
                "hwheel" => self.event(Event::HWheel(arg.parse()?), none)?,
                "type" => {
                    for ch in arg.chars() {
                        self.event(Event::Text(ch), none)?;
                    }
                }
                "key" => {
                    let mut mods = none;
                    let mut name = arg;
                    while let Some((m, rest)) = name.split_once('+') {
                        match m {
                            "ctrl" => mods.ctrl = true,
                            "shift" => mods.shift = true,
                            "alt" => mods.alt = true,
                            _ => anyhow::bail!("unknown modifier {m}"),
                        }
                        name = rest;
                    }
                    self.event(Event::Key(key(name)?), mods)?;
                }
                "choose" => self.choose(arg)?,
                "close-menu" => self.menu = None,
                "tick" => {
                    for _ in 0..arg.parse::<u32>().unwrap_or(1) {
                        std::thread::sleep(Duration::from_millis(300));
                        self.tick();
                    }
                }
                "page" => {
                    let p = Page::from_name(arg).ok_or_else(|| anyhow::anyhow!("no page '{arg}'"))?;
                    self.app.page = p;
                }
                "shot" => self.shot(Path::new(arg))?,
                "expect" => {
                    self.pass(Event::Move, none, false)?;
                    let menu = self.menu.iter().flat_map(|m| m.0.items.iter().map(|i| i.label.as_str()));
                    let dialog = self.app.dialog.iter().map(|d| d.title.as_str());
                    let found = self.mem.hits.iter().map(|h| h.name.as_str()).chain(menu).chain(dialog).any(|n| n.to_lowercase().contains(&arg.to_lowercase()));
                    anyhow::ensure!(found, "expected to see '{arg}'");
                }
                "absent" => {
                    self.pass(Event::Move, none, false)?;
                    anyhow::ensure!(!self.mem.hits.iter().any(|h| h.name.to_lowercase().contains(&arg.to_lowercase())), "did not expect '{arg}'");
                }
                "did" => {
                    let last = format!("{:?}", self.app.log.last());
                    anyhow::ensure!(last.to_lowercase().contains(&arg.to_lowercase()), "last action was {last}, expected {arg}");
                }
                _ => anyhow::bail!("unknown step '{step}'"),
            }
        }
        Ok(())
    }

    fn shot_mini(&mut self, out: &Path, scale: f32) -> anyhow::Result<()> {
        let Some(s) = &self.app.snap else { return Ok(()) };
        let rows = crate::mini::rows(s, &self.app.set);
        let (w, h) = crate::mini::size(rows.len());
        let mut c = Canvas::offscreen(Gfx::new()?, (w * scale).ceil() as u32, (h * scale).ceil() as u32, scale)?;
        c.begin()?;
        crate::mini::draw(&c, &Theme::load(true), &rows, self.app.set.mini.opacity as f32 / 100.0);
        c.end()?;
        c.save_png(out)?;
        Ok(())
    }

    pub fn shot(&mut self, out: &Path) -> anyhow::Result<()> {
        // Draw once so every icon is asked for, then again when they have arrived.
        self.pass(Event::Move, Mods::default(), true)?;
        self.icons.settle(&self.canvas);
        self.pass(Event::Move, Mods::default(), true)?;
        self.canvas.save_png(out)?;
        Ok(())
    }
}

fn key(name: &str) -> anyhow::Result<Key> {
    Ok(match name {
        "Up" => Key::Up,
        "Down" => Key::Down,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Home" => Key::Home,
        "End" => Key::End,
        "Enter" => Key::Enter,
        "Space" => Key::Space,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Delete" => Key::Delete,
        "Backspace" => Key::Backspace,
        "Menu" => Key::Menu,
        "F5" => Key::F5,
        s if s.chars().count() == 1 => Key::Letter(s.chars().next().unwrap_or(' ').to_ascii_uppercase()),
        _ => anyhow::bail!("unknown key {name}"),
    })
}

pub fn run(o: &Options) -> anyhow::Result<()> {
    let mut s = Stage::new(o)?;
    for _ in 0..o.warm.max(2) {
        std::thread::sleep(Duration::from_millis(match o.warm {
            _ if o.demo => 5,
            6.. => 120,
            _ => 350,
        }));
        s.tick();
    }
    s.app.load_page();
    std::thread::sleep(Duration::from_millis(if o.page == Some(Page::Startup) { 900 } else { 60 }));
    s.app.poll();
    s.run(&o.script)?;
    if o.mini {
        return s.shot_mini(&o.out, o.scale);
    }
    s.shot(&o.out)
}

fn sample_days(h: &mut History) {
    let now = now_minute();
    h.minutes = (now - 3 * 1440..now)
        // The PC was off at night.
        .filter(|m| (m / 60) % 24 > 5)
        .map(|m| {
            let t = m as f32 / 60.0;
            let game = ((t / 7.0).sin() * 1.6 - 0.5).clamp(0.0, 1.0);
            let noise = ((m.wrapping_mul(2654435761) >> 20) & 255) as f32 / 255.0;
            let cpu = 6.0 + 45.0 * game + 9.0 * noise;
            Minute {
                minute: m,
                cpu,
                cpu_peak: cpu + 12.0,
                mhz: 5200.0,
                memory: 31.0 + 22.0 * game + noise,
                gpu: [3.0 + 88.0 * game + 5.0 * noise, 0.0],
                cpu_temp: 38.0 + 34.0 * game + 3.0 * noise,
                gpu_temp: [34.0 + 36.0 * game + noise, f32::NAN],
                read: 4e5 + 9e7 * game * noise,
                write: 9e5 + 2e7 * noise * noise,
                recv: 2e4 + 6e6 * noise * noise * noise,
                send: 1e4 + 4e5 * noise,
                disk_active: 4.0,
                disk_temp: 37.0 + 9.0 * game,
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, Kind};

    fn stage(name: &str, page: Page, size: (u32, u32), scale: f32) -> Stage {
        unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::temp_dir().join(format!("taskmgr-rs-ui-{name}-{}", std::process::id()));
        let o = Options { out: PathBuf::new(), page: Some(page), size, scale, look: Look::Dark, warm: 2, script: String::new(), dir, inactive: false, sample_history: true, demo: false, battery: Some("62".into()), mini: false };
        let mut s = Stage::new(&o).unwrap();
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(120));
            s.tick();
        }
        s.app.startup.items = Some(taskmgr_core::startup::list());
        s
    }

    fn all_pages() -> impl Iterator<Item = Page> {
        Page::NAV.into_iter().chain([Page::Settings])
    }

    #[test]
    fn every_page_draws_at_every_size_and_scale() {
        for (w, h, scale) in [(520, 360, 1.0), (760, 480, 1.25), (1180, 760, 1.5), (1900, 1000, 1.0)] {
            let mut s = stage("sizes", Page::Processes, (w, h), scale);
            for p in all_pages() {
                s.app.page = p;
                s.pass(Event::Move, Mods::default(), true).unwrap();
                s.run("move 300,200; wheel -300; wheel 300; hwheel 200; key Down; key End; key Home; key Tab; key Tab").unwrap();
                s.pass(Event::Paint, Mods::default(), true).unwrap();
            }
            // Something was actually drawn.
            let px = s.canvas.pixels().unwrap();
            assert!(px.chunks_exact(4).any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200));
        }
    }

    #[test]
    fn resources_can_be_walked_with_the_keyboard() {
        let mut s = stage("perf", Page::Performance, (1200, 760), 1.0);
        s.run("key Down; key Down; key Down; key Down; key Down; key Down; key End; key Home; key Up").unwrap();
        for g in [crate::settings::CpuGraph::Logical, crate::settings::CpuGraph::Overall] {
            s.app.act(Action::CpuGraph(g));
            s.app.act(Action::KernelTimes);
            s.pass(Event::Paint, Mods::default(), true).unwrap();
        }
        s.run("expect CPU").unwrap();
    }

    #[test]
    fn search_filters_and_clears() {
        let mut s = stage("search", Page::Processes, (1200, 760), 1.0);
        let rows = |s: &Stage| s.mem.hits.iter().filter(|h| h.role == crate::ui::Role::Row).count();
        s.run("key ctrl+F; type zqxjv").unwrap();
        assert_eq!(rows(&s), 0);
        s.run("press Clear search").unwrap();
        assert!(s.app.search.is_empty() && rows(&s) > 5);
        s.run("key ctrl+F; type System; expect System; key Escape").unwrap();
        assert!(s.app.search.is_empty());
        s.run("key ctrl+F; type abc def; key ctrl+Backspace; key Backspace").unwrap();
        assert_eq!(s.app.search, "abc");
        s.run("key Home; type x; key End; type y; key ctrl+A; type q").unwrap();
        assert_eq!(s.app.search, "q");
    }

    /// Nothing may be ended without the tick for a process Windows cannot live without.
    #[test]
    fn system_processes_need_confirmation() {
        let mut s = stage("critical", Page::Details, (1200, 760), 1.0);
        s.run("key ctrl+F; type csrss; click 200,142; press End task").unwrap();
        let d = s.app.dialog.clone().expect("a dialog");
        assert!(matches!(d.kind, Kind::Confirm(Action::EndNow(..))));
        s.run("press End process").unwrap();
        assert!(s.app.dialog.is_some(), "the button must stay off without the tick");
        assert!(!s.app.log.iter().any(|a| matches!(a, Action::EndNow(..))));
        s.run("key Enter").unwrap();
        assert!(s.app.dialog.is_some());
        s.run("press Cancel").unwrap();
        assert!(s.app.dialog.is_none());
        assert!(!s.app.log.iter().any(|a| matches!(a, Action::EndNow(..))));
        s.run("press End task; press Abandon unsaved data and shut down; press End process").unwrap();
        assert!(s.app.log.iter().any(|a| matches!(a, Action::EndNow(..))));
    }

    #[test]
    fn a_dialog_blocks_the_page_behind_it() {
        let mut s = stage("modal", Page::Details, (1200, 760), 1.0);
        s.run("key ctrl+F; type csrss; click 200,142; press End task; click 25,196").unwrap();
        assert_eq!(s.app.page, Page::Details);
        s.run("key Escape; click 25,196").unwrap();
        assert!(s.app.dialog.is_none());
        assert_eq!(s.app.page, Page::Sensors);
    }

    #[test]
    fn menus_lead_to_the_right_process() {
        let mut s = stage("menu", Page::Processes, (1200, 760), 1.0);
        s.run("key ctrl+F; type explorer.exe; right 200,204; expect Go to details; choose Go to details").unwrap();
        assert_eq!(s.app.page, Page::Details);
        let snap = s.app.snap.clone().unwrap();
        let ids: Vec<u64> = snap.procs.iter().filter(|p| p.name.eq_ignore_ascii_case("explorer.exe")).map(|p| crate::pages::details::row_id(p.key)).collect();
        assert!(!s.app.details.view.sel.is_empty() && s.app.details.view.sel.iter().any(|i| ids.contains(i)));
        s.run("page processes; right 600,130; expect Publisher; choose Publisher").unwrap();
        assert!(s.app.processes.view.cfg.is_shown(crate::pages::processes::COLS, "publisher"));
    }

    #[test]
    fn affinity_needs_at_least_one_processor() {
        let mut s = stage("affinity", Page::Details, (1200, 760), 1.0);
        let me = s.app.snap.as_ref().unwrap().proc_by_pid(std::process::id()).unwrap().key;
        s.app.act(Action::AskAffinity(me, "test".into()));
        s.run("press <All Processors>; press OK").unwrap();
        assert!(s.app.dialog.is_some(), "an empty selection must not be accepted");
        s.run("press CPU 1; press OK").unwrap();
        assert!(s.app.dialog.is_none());
        assert!(s.app.log.contains(&Action::Affinity(me, 2)));
    }

    #[test]
    fn columns_sort_resize_and_move() {
        let mut s = stage("columns", Page::Processes, (1300, 760), 1.0);
        s.app.set.group_by_type = false;
        s.run("press Memory").unwrap();
        assert_eq!(s.app.processes.view.sort(), ("memory", true));
        s.run("press Memory").unwrap();
        assert_eq!(s.app.processes.view.sort(), ("memory", false));
        // The right edge of the name column.
        s.run("drag 285,130 345,130").unwrap();
        assert!((s.app.processes.view.cfg.widths["name"] - 294.0).abs() < 3.0);
        s.run("double 345,130").unwrap();
        assert!(!s.app.processes.view.cfg.widths.contains_key("name"));
        s.run("drag 440,130 560,130").unwrap();
        let shown = s.app.processes.view.cfg.shown.clone().unwrap();
        assert!(shown.iter().position(|c| c == "memory") < shown.iter().position(|c| c == "cpu"));
    }

    #[test]
    fn details_select_many() {
        let mut s = stage("many", Page::Details, (1200, 760), 1.0);
        s.run("click 200,142; shift-click 200,238").unwrap();
        assert_eq!(s.app.details.view.sel.len(), 5);
        s.run("ctrl-click 200,166").unwrap();
        assert_eq!(s.app.details.view.sel.len(), 4);
        s.run("key ctrl+A").unwrap();
        assert!(s.app.details.view.sel.len() > 50);
        s.run("press More options; choose Select columns; press Publisher; press Done").unwrap();
        assert!(s.app.details.view.cfg.is_shown(crate::pages::details::COLS, "publisher"));
    }

    #[test]
    fn sensors_can_be_renamed_and_hidden() {
        let mut s = stage("rename", Page::Sensors, (1200, 900), 1.0);
        let snap = s.app.snap.clone().unwrap();
        let x = taskmgr_core::sensors::collect(&snap).into_iter().find(|x| &*x.name == "Charge").unwrap();
        let key = crate::live::sensor_key(&x);
        s.app.act(Action::AskRename(key.clone(), "Charge".into()));
        s.run("expect Rename sensor; key ctrl+A; type Main battery; key Enter; expect Main battery").unwrap();
        assert_eq!(s.app.set.sensor_names[&key], "Main battery");
        // An empty name brings the sensor's own back.
        s.app.act(Action::AskRename(key.clone(), "Charge".into()));
        s.run("press Name; key ctrl+A; key Delete; press Rename").unwrap();
        assert!(s.app.dialog.is_none() && s.app.set.sensor_names.is_empty());
        s.app.act(Action::HideSensor(key));
        s.run("absent Charge; press More options; choose Show hidden sensors; expect Charge").unwrap();
    }

    #[test]
    fn settings_are_reachable_by_keyboard() {
        let mut s = stage("keys", Page::Settings, (1100, 600), 1.0);
        // The last switch is far below the visible part.
        for _ in 0..60 {
            s.run("key Tab").unwrap();
            if s.mem.hits.iter().any(|h| h.id == s.mem.focus && h.name == "Check for updates") {
                break;
            }
        }
        s.run("key Space").unwrap();
        assert!(!s.app.set.check_updates);
        let on_screen = |s: &Stage, name: &str| s.mem.hits.iter().any(|h| h.name == name && h.r.h > 10.0);
        assert!(on_screen(&s, "Check for updates"));
        s.run("key Home").unwrap();
        assert!(!on_screen(&s, "Check for updates"));
        s.run("key PageDown; key End").unwrap();
        assert!(on_screen(&s, "Check for updates"));
    }

    #[test]
    fn a_battery_has_its_own_page() {
        let mut s = stage("battery", Page::Performance, (1200, 760), 1.0);
        s.run("expect Battery; press Battery On battery 62%  14.2 W").unwrap();
        let snap = s.app.snap.clone().unwrap();
        assert_eq!(s.app.performance.selected(&snap), crate::pages::performance::Which::Battery(snap.batteries.last().unwrap().index));
    }

    #[test]
    fn a_new_version_is_offered() {
        use crate::app::Update;
        let mut s = stage("update", Page::Settings, (1200, 3000), 1.0);
        s.app.update = Update::Found(taskmgr_core::update::Release { version: "99.0.0".into(), setup: None });
        s.run("press Open page; did InstallUpdate").unwrap();
    }

    #[test]
    fn the_small_view_is_switched_and_filled() {
        use crate::settings::MiniRow;
        let mut s = stage("mini", Page::Settings, (1200, 3000), 1.0);
        s.run("press Show the small view").unwrap();
        assert!(s.app.set.mini.on);
        s.app.act(Action::MiniRow(MiniRow::Cpu));
        s.app.act(Action::MiniRow(MiniRow::Network));
        assert_eq!(s.app.set.mini.rows, [MiniRow::Gpu, MiniRow::Memory, MiniRow::Network]);
    }

    #[test]
    fn settings_switches_work_with_mouse_and_keyboard() {
        let mut s = stage("settings", Page::Settings, (1200, 900), 1.0);
        s.run("press Always on top").unwrap();
        assert!(s.app.set.on_top);
        s.run("key Space").unwrap();
        assert!(!s.app.set.on_top);
        s.run("press App theme: Use system setting; choose Light").unwrap();
        assert_eq!(s.app.set.look, Look::Light);
        s.run("key ctrl+Tab").unwrap();
        assert_ne!(s.app.page, Page::Settings);
    }
}
