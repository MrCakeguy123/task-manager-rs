//! Performance: a list of resources on the left and the selected one in detail.

use std::collections::HashMap;

use taskmgr_core::network::NetKind;
use taskmgr_core::system::Snapshot;

use crate::app::{Action, App, Item, Missing, HEADER_H};
use crate::chart::{Chart, Line};
use crate::fmt;
use crate::gfx::{rect, Align, Color, Rect};
use crate::live::{Live, Ring};
use crate::settings::{CpuGraph, Settings, Speed};
use crate::theme::*;
use crate::ui::{id, sub, Event, Key, Role, Ui};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Which {
    #[default]
    Cpu,
    Memory,
    Disk(u32),
    Net(u64),
    Gpu(i64),
    Npu(i64),
    Battery(u32),
}

#[derive(Default)]
pub struct State {
    which: Which,
    /// Engines chosen for the four GPU graphs.
    pub engines: HashMap<usize, String>,
    pub battery: super::battery::State,
}

impl State {
    /// The selected resource, or the CPU when it has been unplugged.
    pub fn selected(&self, s: &Snapshot) -> Which {
        if entries(s).contains(&self.which) { self.which } else { Which::Cpu }
    }
}

fn entries(s: &Snapshot) -> Vec<Which> {
    let mut v = vec![Which::Cpu, Which::Memory];
    v.extend(s.disks.iter().map(|d| Which::Disk(d.index)));
    // Connected adapters first; virtual and unplugged ones follow the GPUs.
    let main = |n: &&taskmgr_core::network::NetSample| n.up && n.kind != NetKind::Virtual;
    v.extend(s.nets.iter().filter(main).map(|n| Which::Net(n.luid)));
    v.extend(s.npus.iter().map(|g| Which::Npu(g.info.luid)));
    v.extend(s.gpus.iter().map(|g| Which::Gpu(g.info.luid)));
    v.extend(s.batteries.iter().map(|b| Which::Battery(b.index)));
    v.extend(s.nets.iter().filter(|n| !main(n)).map(|n| Which::Net(n.luid)));
    v
}

fn color(t: &Theme, w: Which) -> Color {
    t.res(match w {
        Which::Cpu => Res::Cpu,
        Which::Memory => Res::Memory,
        Which::Disk(_) => Res::Disk,
        Which::Net(_) => Res::Network,
        Which::Gpu(_) | Which::Npu(_) => Res::Gpu,
        Which::Battery(_) => Res::Battery,
    })
}

/// Name and up to three lines of figures for the list.
fn summary(s: &Snapshot, set: &Settings, w: Which) -> (String, Vec<String>) {
    let deg = |t: Option<f64>| t.map(|t| format!(" ({})", fmt::temp(t, set.fahrenheit))).unwrap_or_default();
    match w {
        Which::Cpu => ("CPU".into(), vec![format!("{}  {}{}", fmt::pct_head(s.cpu.load), fmt::ghz(s.cpu.mhz), deg(s.cpu_temp()))]),
        Which::Memory => {
            let gb = |b: u64| b as f64 / 1073741824.0;
            ("Memory".into(), vec![format!("{:.1}/{:.1} GB ({})", gb(s.mem.in_use), gb(s.mem.total), fmt::pct0(s.mem.used_percent()))])
        }
        Which::Disk(i) => {
            let Some(d) = s.disks.iter().find(|d| d.index == i) else { return Default::default() };
            let l = d.info.letters.join(" ");
            let name = if l.is_empty() { format!("Disk {i}") } else { format!("Disk {i} ({l})") };
            (name, vec![d.info.kind.clone(), format!("{}{}", fmt::pct_head(d.active), deg(d.temp_c)), format!("R: {}  W: {}", fmt::rate(d.read_bps), fmt::rate(d.write_bps))])
        }
        Which::Net(l) => {
            let Some(n) = s.nets.iter().find(|n| n.luid == l) else { return Default::default() };
            let b = set.net_bytes;
            let line = if n.up { format!("S: {}  R: {}", fmt::bits(n.send_bps, b), fmt::bits(n.recv_bps, b)) } else { "Not connected".into() };
            let detail = match (&n.ssid, n.up) {
                (Some(s), true) if !s.is_empty() => s.clone(),
                _ => n.adapter.clone(),
            };
            (n.name.clone(), vec![detail, line])
        }
        Which::Gpu(l) => {
            let Some((i, g)) = s.gpus.iter().enumerate().find(|(_, g)| g.info.luid == l) else { return Default::default() };
            (format!("GPU {i}"), vec![g.info.name.clone(), format!("{}{}", fmt::pct_head(g.load), deg(g.temp_c))])
        }
        Which::Npu(l) => {
            let Some((i, g)) = s.npus.iter().enumerate().find(|(_, g)| g.info.luid == l) else { return Default::default() };
            (format!("NPU {i}"), vec![g.info.name.clone(), format!("{}{}", fmt::pct_head(g.load), deg(g.temp_c))])
        }
        Which::Battery(i) => {
            let Some(b) = s.batteries.iter().find(|b| b.index == i) else { return Default::default() };
            let watts = b.rate_w.filter(|w| *w != 0.0).map(|w| format!("  {:.1} W", w.abs())).unwrap_or_default();
            (super::battery::name(s, b), vec![b.state().into(), format!("{:.0}%{watts}", b.percent)])
        }
    }
}

const SIDE_W: f32 = 376.0;

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    if let Some((_, pos)) = app.header(ui, sheet, "Performance", &[(icon::MORE, "", true)]) {
        app.menu(more_menu(app), pos);
    }
    let area = sheet.from_top(HEADER_H);
    let Some(s) = app.snap.clone() else { return super::empty(app, ui, area, "") };
    let list = entries(&s);
    let sel = app.performance.selected(&s);
    let side_w = if area.w < 820.0 { 236.0 } else { SIDE_W.min(area.w * 0.4) };

    if ui.m.focus == 0 || ui.m.hits.iter().any(|h| h.id == ui.m.focus && h.role == Role::Tab) {
        let at = list.iter().position(|w| *w == sel).unwrap_or(0);
        let to = match ui.ev {
            Event::Key(Key::Down) => Some((at + 1).min(list.len() - 1)),
            Event::Key(Key::Up) => Some(at.saturating_sub(1)),
            Event::Key(Key::Home) => Some(0),
            Event::Key(Key::End) => Some(list.len() - 1),
            _ => None,
        };
        if let Some(i) = to {
            app.performance.which = list[i];
            ui.m.focus = 0;
        }
    }

    let side = rect(area.x, area.y, side_w, area.h);
    sidebar(app, ui, side, &s, &list, sel);
    let sel = app.performance.selected(&s);
    let detail = rect(side.right() + 5.0, area.y, area.w - side_w - 5.0 - 24.0, area.h);
    match sel {
        Which::Cpu => cpu(app, ui, detail, &s),
        Which::Memory => memory(app, ui, detail, &s),
        Which::Disk(i) => disk(app, ui, detail, &s, i),
        Which::Net(l) => net(app, ui, detail, &s, l),
        Which::Gpu(l) | Which::Npu(l) => gpu(app, ui, detail, &s, l),
        Which::Battery(i) => super::battery::show(app, ui, detail, &s, i),
    }
}

pub fn more_menu(app: &App) -> Vec<Item> {
    vec![
        Item::new("Copy", Action::CopyReport).icon(icon::COPY).keys("Ctrl+C"),
        Item::new("Small view", Action::Mini(!app.set.mini.on)).check(app.set.mini.on),
        Item::new("Resource Monitor", Action::OpenProgram("resmon.exe", "")).icon(icon::GRAPH),
        Item::line(),
        Item::submenu("Update speed", Speed::ALL.iter().map(|v| Item::new(v.label(), Action::SetSpeed(*v)).radio(app.set.speed == *v)).collect()),
    ]
}

fn sidebar(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot, list: &[Which], sel: Which) {
    let sid = id("perf-side");
    let heights: Vec<f32> = list.iter().map(|w| if summary(s, &app.set, *w).1.len() >= 3 { 82.0 } else if matches!(w, Which::Cpu | Which::Memory) { 60.0 } else { 66.0 }).collect();
    let total: f32 = heights.iter().sum::<f32>() + 14.0;
    let off = ui.scroll(sid, r, total);
    ui.clip(r, |ui| {
        let mut y = r.y + 7.0 - off;
        for (w, h) in list.iter().zip(&heights) {
            let b = rect(r.x + 5.0, y, r.w - 12.0, *h - 2.0);
            y += h;
            if !ui.visible(b) {
                continue;
            }
            let t = ui.t;
            let (name, lines) = summary(s, &app.set, *w);
            let bid = sub(sid, match w {
                Which::Cpu => 1,
                Which::Memory => 2,
                Which::Disk(i) => 100 + *i as u64,
                Which::Net(l) => sub(3, *l),
                Which::Gpu(l) | Which::Npu(l) => sub(4, *l as u64),
                Which::Battery(i) => sub(5, *i as u64),
            });
            let on = *w == sel;
            let resp = ui.hit_on(bid, b, Role::Tab, &format!("{name} {}", lines.join(" ")), on);
            let hv = ui.fade(bid, resp.hover, 90.0);
            ui.c.fill_round(b, 4.0, if on { t.row_hover } else { t.row_hover.alpha(hv * 0.75) });
            if on {
                ui.c.fill_round(rect(b.x, b.cy() - 8.0, 3.0, 16.0), 1.5, t.accent);
            }
            if resp.pressed || resp.click {
                app.performance.which = *w;
            }
            if resp.right {
                let m = more_menu(app);
                app.menu(m, ui.mouse);
            }
            ui.ring(bid, b, 4.0);

            let g = rect(b.x + 10.0, b.y + 6.0, 60.0, 40.0);
            thumbnail(ui, g, &app.live, *w, s);
            let x = g.right() + 12.0;
            let lw = b.right() - x - 6.0;
            ui.c.text(&name, rect(x, b.y + 3.0, lw, 22.0), font16(), t.text, Align::Left);
            for (i, l) in lines.iter().enumerate() {
                ui.c.text(l, rect(x, b.y + 25.0 + i as f32 * 16.5, lw, 17.0), LIST, t.text, Align::Left);
            }
        }
    });
    ui.vbar(sid, r);
}

const fn font16() -> crate::gfx::Font {
    GROUP
}

fn thumbnail(ui: &mut Ui, r: Rect, live: &Live, w: Which, s: &Snapshot) {
    let c = color(ui.t, w);
    let empty = Ring::default();
    let plain = |data, fill| Line { data, color: c, fill, dashed: false, name: "" };
    let (lines, max): (Vec<Line>, f64) = match w {
        Which::Cpu => (vec![plain(&live.cpu, true)], 100.0),
        Which::Memory => (vec![plain(&live.memory, true)], s.mem.total as f64),
        Which::Disk(i) => (vec![plain(live.disks.get(&i).map(|d| &d.active).unwrap_or(&empty), true)], 100.0),
        Which::Net(l) => match live.nets.get(&l) {
            Some(n) => (vec![plain(&n.recv, true), Line { dashed: true, ..plain(&n.send, false) }], fmt::nice_bits(n.recv.max().max(n.send.max()))),
            None => (vec![], 1.0),
        },
        Which::Battery(i) => (vec![plain(live.batteries.get(&i).map(|b| &b.charge).unwrap_or(&empty), true)], 100.0),
        Which::Gpu(l) | Which::Npu(l) => (vec![plain(live.gpus.get(&l).map(|g| &g.load).unwrap_or(&empty), true)], 100.0),
    };
    let off = matches!(w, Which::Net(l) if s.nets.iter().any(|n| n.luid == l && !n.up));
    if off {
        ui.c.frame(r, ui.t.line);
        return;
    }
    Chart { lines, max, edge: c, rows: 0, cols: 0, ticks: 0, step_s: 1.0, value: &|_| String::new() }.show(ui, 0, r, "");
}

// ------------------------------------------------------------- detail parts

/// Large title on the left, device name on the right. Returns the rest of the area.
pub fn heading(ui: &mut Ui, r: Rect, title: &str, name: &str) -> Rect {
    let t = ui.t;
    let tw = ui.c.text_width(title, RES_TITLE);
    ui.c.text(title, rect(r.x, r.y + 9.0, r.w, 40.0), RES_TITLE, t.text, Align::Left);
    ui.c.text(name, rect(r.x + tw + 15.0, r.y + 20.0, (r.w - tw - 17.0).max(0.0), 24.0), font16(), t.text, Align::Right);
    r.from_top(54.0)
}

/// Small labels in the corners above or below a graph.
fn corners(ui: &mut Ui, r: Rect, left: &str, right: &str) {
    let c = ui.t.label;
    ui.c.text(left, rect(r.x, r.y, r.w * 0.7, 16.0), LIST_SMALL, c, Align::Left);
    ui.c.text(right, r_of(r), LIST_SMALL, c, Align::Right);
}

fn r_of(r: Rect) -> Rect {
    rect(r.x, r.y, r.w, 16.0)
}

/// A figure with its label above, as in the lower left of each resource.
fn stat(ui: &mut Ui, x: f32, y: f32, label: &str, value: &str, key: Option<(Color, bool)>) -> f32 {
    let t = ui.t;
    let mut lx = x;
    if let Some((c, dashed)) = key {
        for i in 0..if dashed { 3 } else { 1 } {
            let h = if dashed { 8.0 } else { 36.0 };
            ui.c.fill(rect(x, y + 3.0 + i as f32 * 14.0, 2.0, h), c);
        }
        lx += 9.0;
    }
    ui.c.text(label, rect(lx, y, 260.0, 17.0), LIST, t.label, Align::Left);
    ui.c.text(value, rect(lx, y + 16.0, 320.0, 28.0), STAT, t.text, Align::Left);
    (lx - x) + ui.c.text_width(label, LIST).max(ui.c.text_width(value, STAT))
}

/// Rows of figures, each as wide as its longest value has been, so they do not jump about.
fn stats(ui: &mut Ui, r: Rect, rows: &[Vec<(&str, String, Option<(Color, bool)>)>]) -> f32 {
    let mut right: f32 = r.x;
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut x = r.x;
    for c in 0..cols {
        let mut w: f32 = 0.0;
        for (i, row) in rows.iter().enumerate() {
            if let Some((l, v, k)) = row.get(c) {
                w = w.max(stat(ui, x, r.y + i as f32 * 50.0, l, v, *k));
            }
        }
        x += (w / 12.0).ceil() * 12.0 + 20.0;
        right = x;
    }
    right
}

/// Two columns of facts on the right.
fn facts(ui: &mut Ui, x: f32, y: f32, w: f32, rows: &[(&str, String)]) {
    let t = ui.t;
    let lw = rows.iter().map(|r| ui.c.text_width(r.0, LIST)).fold(0.0, f32::max) + 14.0;
    for (i, (l, v)) in rows.iter().enumerate() {
        let ry = y + i as f32 * 18.0;
        ui.c.text(l, rect(x, ry, lw, 17.0), LIST, t.label, Align::Left);
        ui.c.text(v, rect(x + lw, ry, (w - lw).max(0.0), 17.0), LIST, t.text, Align::Left);
    }
}

fn split(r: Rect, stats_h: f32) -> (Rect, Rect) {
    let h = (r.h - stats_h).max(120.0);
    (rect(r.x, r.y, r.w, h), rect(r.x, r.y + h, r.w, r.h - h))
}

pub fn chart<'a>(app: &App, lines: Vec<Line<'a>>, max: f64, edge: Color, value: &'a dyn Fn(f64) -> String) -> Chart<'a> {
    Chart { lines, max, edge, rows: 10, cols: 20, ticks: app.live.ticks, step_s: app.set.speed.step_s(), value }
}

/// Graph with its four corner labels. `r` includes the labels.
pub fn graph(ui: &mut Ui, r: Rect, gid: u64, c: &Chart, title: &str, top: &str, span: &str, zero: &str) {
    corners(ui, rect(r.x, r.y, r.w, 16.0), title, top);
    let g = rect(r.x, r.y + 18.0, r.w, (r.h - 36.0).max(20.0));
    c.show(ui, gid, g, title);
    corners(ui, rect(r.x, g.bottom() + 2.0, r.w, 16.0), span, zero);
}

pub fn context(app: &mut App, ui: &mut Ui, r: Rect, items: Vec<Item>) {
    if ui.ev == Event::Up(crate::ui::Btn::Right) && r.contains(ui.mouse) {
        app.menu(items, ui.mouse);
    }
}

// --------------------------------------------------------------------- CPU

fn cpu_menu(app: &App) -> Vec<Item> {
    let g = app.set.cpu_graph;
    let mut m = vec![
        Item::submenu(
            "Change graph to",
            vec![
                Item::new("Overall utilization", Action::CpuGraph(CpuGraph::Overall)).radio(g == CpuGraph::Overall),
                Item::new("Logical processors", Action::CpuGraph(CpuGraph::Logical)).radio(g == CpuGraph::Logical),
            ],
        ),
        Item::new("Show kernel times", Action::KernelTimes).check(app.set.show_kernel),
        Item::line(),
    ];
    m.extend(more_menu(app));
    m
}

fn cpu(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot) {
    let t = ui.t;
    let c = t.res(Res::Cpu);
    let i = &s.cpu_info;
    let body = heading(ui, r, "CPU", &i.name);
    let (top, low) = split(body, 186.0);
    let span = app.set.speed.span();
    let pct = |v: f64| format!("{v:.0}%");
    let kernel = c.mix(if t.dark { crate::gfx::rgb(0xFFFFFF) } else { crate::gfx::rgb(0) }, 0.25);
    let has_temp = s.cpu_temp().is_some();
    let f = app.set.fahrenheit;
    let deg = move |v: f64| fmt::temp(v, f);
    if app.set.cpu_graph == CpuGraph::Overall {
        // The temperature graph appears once there is a sensor to read.
        let (main, extra) = if has_temp && top.h > 260.0 { split(top, 104.0) } else { (top, Rect::default()) };
        let mut lines = vec![Line { data: &app.live.cpu, color: c, fill: true, dashed: false, name: "Utilization" }];
        if app.set.show_kernel {
            lines.push(Line { data: &app.live.kernel, color: kernel, fill: true, dashed: false, name: "Kernel" });
        }
        graph(ui, main, id("cpu-graph"), &chart(app, lines, 100.0, c, &pct), "% Utilization", "100%", span, "0");
        if extra.h > 0.0 {
            let o = t.res(Res::Temp);
            let mut ch = chart(app, vec![Line { data: &app.live.cpu_temp, color: o, fill: true, dashed: false, name: "Temperature" }], 100.0, o, &deg);
            ch.rows = 4;
            graph(ui, extra, id("cpu-temp"), &ch, "Package temperature", &fmt::temp(100.0, f), span, "0");
        }
    } else {
        let n = app.live.cores.len().max(1);
        let cols = if i.e_cores > 0 && n == 24 { 6 } else { best_columns(n, top.w, top.h - 36.0) };
        let rows = n.div_ceil(cols);
        corners(ui, rect(top.x, top.y, top.w, 16.0), &format!("% Utilization over {span}"), "100%");
        let grid = rect(top.x, top.y + 18.0, top.w, top.h - 36.0);
        let (gw, gh) = ((grid.w - 4.0 * (cols - 1) as f32) / cols as f32, (grid.h - 4.0 * (rows - 1) as f32) / rows as f32);
        for (k, ring) in app.live.cores.iter().enumerate() {
            let b = rect(grid.x + (k % cols) as f32 * (gw + 4.0), grid.y + (k / cols) as f32 * (gh + 4.0), gw, gh);
            let e = i.is_ecore.get(k).copied().unwrap_or(false);
            let mut lines = vec![Line { data: ring, color: c, fill: true, dashed: false, name: "Utilization" }];
            if let (true, Some(kr)) = (app.set.show_kernel, app.live.core_kernel.get(k)) {
                lines.push(Line { data: kr, color: kernel, fill: true, dashed: false, name: "Kernel" });
            }
            let mut ch = chart(app, lines, 100.0, if e { c.alpha(0.6) } else { c }, &pct);
            (ch.rows, ch.cols) = (0, 0);
            ch.show(ui, sub(id("core"), k as u64), b, &format!("CPU {k}"));
            if gw > 84.0 && gh > 40.0 {
                let mhz = s.cpu.core_mhz.get(k).copied().unwrap_or(0.0);
                let kind = if i.e_cores == 0 { "" } else if e { " E" } else { " P" };
                ui.c.text(&format!("CPU {k}{kind}"), rect(b.x + 5.0, b.y + 2.0, gw, 15.0), LIST_SMALL, t.label, Align::Left);
                ui.c.text(&fmt::ghz(mhz), rect(b.x, b.y + 2.0, gw - 5.0, 15.0), LIST_SMALL, t.label, Align::Right);
            }
        }
        corners(ui, rect(top.x, grid.bottom() + 2.0, top.w, 16.0), "", "0");
    }
    let m = cpu_menu(app);
    context(app, ui, body, m);

    let sen = &s.cpu_sensors;
    let na = || "–".to_string();
    let low = low.from_top(6.0);
    let mut rows = vec![
        vec![("Utilization", fmt::pct_head(s.cpu.load), None), ("Speed", fmt::ghz(s.cpu.mhz), None), ("Temperature", s.cpu_temp().map(|v| fmt::temp(v, f)).unwrap_or_else(na), None)],
        vec![("Processes", fmt::count(s.mem.processes as u64), None), ("Threads", fmt::count(s.mem.threads as u64), None), ("Handles", fmt::count(s.mem.handles as u64), None)],
        vec![("Up time", fmt::uptime(s.uptime_s), None)],
    ];
    if let Some(w) = sen.package_w {
        rows[2].insert(0, ("Power", format!("{w:.0} W"), None));
    }
    let x = stats(ui, low, &rows);
    let mut list = vec![("Base speed:", fmt::ghz(i.base_mhz as f64))];
    if let (Some(p), Some(e)) = (s.cpu.p_mhz, s.cpu.e_mhz) {
        list.push(("P-cores / E-cores:", format!("{:.2} / {}", p / 1000.0, fmt::ghz(e))));
    }
    list.push(("Sockets:", i.sockets.to_string()));
    list.push(("Cores:", if i.e_cores > 0 { format!("{} ({} P + {} E)", i.cores, i.p_cores, i.e_cores) } else { i.cores.to_string() }));
    list.push(("Logical processors:", i.logical.to_string()));
    list.push(("Virtualization:", if i.virtualization { "Enabled" } else { "Disabled" }.into()));
    list.push(("L1 cache:", fmt::size(i.l1_bytes)));
    list.push(("L2 cache:", mb1(i.l2_bytes)));
    list.push(("L3 cache:", mb1(i.l3_bytes)));
    if let Some(v) = sen.core_v {
        list.push(("Core voltage:", format!("{v:.3} V")));
    }
    let fx = x.max(low.x + 330.0);
    facts(ui, fx, low.y, low.right() - fx, &list);
    if !has_temp {
        let y = low.y + 156.0;
        if y + 20.0 < r.bottom() {
            sensor_hint(app, ui, low.x, y);
        }
    }
}

fn mb1(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1048576.0)
}

/// Where the CPU temperature would be, says how to get it.
fn sensor_hint(app: &mut App, ui: &mut Ui, x: f32, y: f32) {
    let (text, link, action) = match app.sensors_missing() {
        Missing::Off => ("The CPU temperature needs the sensor helper.", "Turn it on", Action::Sensors(true)),
        Missing::Stopped => ("The sensor helper is not running.", "Start it", Action::StartSensors),
        Missing::Starting => return,
    };
    let w = ui.c.text_width(text, LIST);
    ui.c.text(text, rect(x, y, w + 8.0, 18.0), LIST, ui.t.label, Align::Left);
    if ui.link(id("sensor-hint"), x + w + 8.0, y + 9.0, link, LIST) {
        app.act(action);
    }
}

/// Column count whose cells come closest to a pleasant shape.
fn best_columns(n: usize, w: f32, h: f32) -> usize {
    (1..=n)
        .filter(|c| n.is_multiple_of(*c) || n > 64)
        .min_by(|a, b| {
            let d = |c: usize| ((w / c as f32) / (h / n.div_ceil(c) as f32) / 1.35).ln().abs();
            d(*a).total_cmp(&d(*b))
        })
        .unwrap_or(1)
}

// ------------------------------------------------------------------ memory

fn memory(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot) {
    let t = ui.t;
    let c = t.res(Res::Memory);
    let (m, i) = (&s.mem, &s.mem_info);
    let title = if i.kind.is_empty() { fmt::gb(i.installed_bytes) } else { format!("{:.0} GB {}", i.installed_bytes as f64 / 1073741824.0, i.kind) };
    let body = heading(ui, r, "Memory", &title);
    let (top, low) = split(body, 186.0);
    let (main, comp) = split(top, 92.0);
    let gb = |v: f64| fmt::gb(v as u64);
    let ch = chart(app, vec![Line { data: &app.live.memory, color: c, fill: true, dashed: false, name: "In use" }], m.total as f64, c, &gb);
    graph(ui, main, id("mem-graph"), &ch, "Memory usage", &fmt::gb(m.total), app.set.speed.span(), "0");

    corners(ui, rect(comp.x, comp.y, comp.w, 16.0), "Memory composition", "");
    let bar = rect(comp.x, comp.y + 18.0, comp.w, comp.h - 30.0);
    let total = m.total.max(1) as f64;
    let parts = [
        ("In use", m.in_use, 0.34, format!("In use ({})\nMemory used by processes, drivers, or the operating system", fmt::gb(m.in_use))),
        ("Modified", m.modified, 0.20, format!("Modified ({})\nMemory whose contents must be written to disk before it can be used for another purpose", fmt::gb(m.modified))),
        ("Standby", m.standby, 0.09, format!("Standby ({})\nMemory that contains cached data and code that is not actively in use", fmt::gb(m.standby))),
        ("Free", m.free, 0.0, format!("Free ({})\nMemory that is not currently in use, and that will be repurposed first", fmt::gb(m.free))),
    ];
    let mut x = bar.x;
    for (k, (name, bytes, tint, tip)) in parts.iter().enumerate() {
        let w = if k == 3 { bar.right() - x } else { (*bytes as f64 / total) as f32 * bar.w };
        let seg = rect(x, bar.y, w.max(0.0), bar.h);
        let sid = sub(id("mem-part"), k as u64);
        let resp = ui.hit(sid, seg, Role::Text, name);
        ui.c.fill(seg, c.alpha(*tint + if resp.hover { 0.08 } else { 0.0 }));
        if ui.c.text_width(name, LIST_SMALL) + 12.0 < w {
            ui.c.text(name, rect(seg.x + 6.0, seg.y + 3.0, w, 15.0), LIST_SMALL, t.text2, Align::Left);
            ui.c.text(&fmt::gb(*bytes), rect(seg.x + 6.0, seg.y + 18.0, w, 15.0), LIST_SMALL, t.label, Align::Left);
        }
        ui.tip(sid, seg, tip);
        x += w;
        if k < 3 {
            ui.c.vline(x, bar.y, bar.h, c.alpha(0.85));
        }
    }
    ui.c.frame(bar, c.alpha(0.85));

    let low = low.from_top(6.0);
    let rows = [
        vec![("In use (Compressed)", format!("{} ({})", fmt::gb(m.in_use), fmt::gb(m.compressed)), None), ("Available", fmt::gb(m.available), None)],
        vec![("Committed", format!("{:.1}/{}", m.commit as f64 / 1073741824.0, fmt::gb(m.commit_limit)), None), ("Cached", fmt::gb(m.cached), None)],
        vec![("Paged pool", fmt::gb(m.paged_pool), None), ("Non-paged pool", fmt::gb(m.nonpaged_pool), None)],
    ];
    let x = stats(ui, low, &rows);
    let mut list = Vec::new();
    if i.speed_mts > 0 {
        list.push(("Speed:", format!("{} MT/s", i.speed_mts)));
    }
    if i.slots > 0 {
        list.push(("Slots used:", format!("{} of {}", i.slots_used, i.slots)));
        list.push(("Form factor:", i.form_factor.clone()));
    }
    list.push(("Hardware reserved:", fmt::gb(i.installed_bytes.saturating_sub(m.total))));
    let fx = x.max(low.x + 330.0);
    facts(ui, fx, low.y, low.right() - fx, &list);
    for (k, l) in i.modules.iter().enumerate() {
        let y = low.y + list.len() as f32 * 18.0 + 8.0 + k as f32 * 17.0;
        if y + 17.0 < r.bottom() {
            ui.c.text(l, rect(fx, y, low.right() - fx, 17.0), LIST_SMALL, t.label, Align::Left);
        }
    }
    let menu = more_menu(app);
    context(app, ui, body, menu);
}

// -------------------------------------------------------------------- disk

fn disk(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot, index: u32) {
    let Some(d) = s.disks.iter().find(|d| d.index == index) else { return };
    let empty = Default::default();
    let live = app.live.disks.get(&index).unwrap_or(&empty);
    let t = ui.t;
    let c = t.res(Res::Disk);
    let bright = c.mix(crate::gfx::rgb(if t.dark { 0xFFFFFF } else { 0 }), if t.dark { 0.45 } else { 0.25 });
    let letters = d.info.letters.join(" ");
    let title = if letters.is_empty() { format!("Disk {index}") } else { format!("Disk {index} ({letters})") };
    let body = heading(ui, r, &title, &d.info.model);
    let (top, low) = split(body, 186.0);
    let (main, second) = split(top, (top.h * 0.42).max(110.0));
    let span = app.set.speed.span();
    let pct = |v: f64| format!("{v:.0}%");
    let ch = chart(app, vec![Line { data: &live.active, color: c, fill: true, dashed: false, name: "Active time" }], 100.0, c, &pct);
    graph(ui, main, id("disk-active"), &ch, "Active time", "100%", span, "0");
    let max = fmt::nice_bytes(live.read.max().max(live.write.max()));
    let rate = |v: f64| fmt::rate(v);
    let lines = vec![
        Line { data: &live.read, color: bright, fill: true, dashed: false, name: "Read" },
        Line { data: &live.write, color: t.res(Res::Temp), fill: false, dashed: false, name: "Write" },
    ];
    let mut ch = chart(app, lines, max, c, &rate);
    ch.rows = 5;
    graph(ui, second, id("disk-rate"), &ch, "Disk transfer rate", &fmt::rate(max), span, "0");

    let f = app.set.fahrenheit;
    let low = low.from_top(6.0);
    let rows = [
        vec![("Active time", fmt::pct_head(d.active), None), ("Average response time", format!("{} ms", if d.latency_ms < 10.0 { format!("{:.1}", d.latency_ms) } else { format!("{:.0}", d.latency_ms) }), None)],
        vec![("Read speed", fmt::rate(d.read_bps), Some((bright, false))), ("Write speed", fmt::rate(d.write_bps), Some((t.res(Res::Temp), false)))],
        vec![("Temperature", d.temp_c.map(|v| fmt::temp(v, f)).unwrap_or_else(|| "–".into()), None), ("Queue length", format!("{:.0}", d.queue), None)],
    ];
    let x = stats(ui, low, &rows);
    let yes = |b: bool| if b { "Yes" } else { "No" }.to_string();
    let mut list = vec![
        ("Capacity:", fmt::size(d.info.capacity)),
        ("Formatted:", fmt::size(d.info.formatted)),
        ("Free:", fmt::size(d.info.free)),
        ("System disk:", yes(d.info.system)),
        ("Page file:", yes(d.info.page_file)),
        ("Type:", d.info.kind.clone()),
        ("Operations:", format!("{:.0} reads/s, {:.0} writes/s", d.read_iops, d.write_iops)),
    ];
    if let Some(h) = &d.health {
        if let Some(w) = h.wear_percent {
            list.push(("Life used:", format!("{w}%")));
        }
        if let (Some(w), Some(hours)) = (h.written_bytes, h.power_on_hours) {
            list.push(("Written in total:", format!("{} in {} hours", fmt::size(w), fmt::count(hours))));
        }
    }
    let fx = x.max(low.x + 330.0);
    facts(ui, fx, low.y, low.right() - fx, &list);
    let menu = more_menu(app);
    context(app, ui, body, menu);
}

// ----------------------------------------------------------------- network

fn net(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot, luid: u64) {
    let Some(n) = s.nets.iter().find(|n| n.luid == luid) else { return };
    let empty = Default::default();
    let live = app.live.nets.get(&luid).unwrap_or(&empty);
    let t = ui.t;
    let c = t.res(Res::Network);
    let b = app.set.net_bytes;
    let body = heading(ui, r, n.kind.label(), &n.adapter);
    let (top, low) = split(body, 154.0);
    let peak = live.recv.max().max(live.send.max());
    let max = if b { fmt::nice_bytes(peak) } else { fmt::nice_bits(peak) };
    let rate = move |v: f64| fmt::bits(v, b);
    let lines = vec![
        Line { data: &live.recv, color: c, fill: true, dashed: false, name: "Receive" },
        Line { data: &live.send, color: c, fill: false, dashed: true, name: "Send" },
    ];
    graph(ui, top, id("net-graph"), &chart(app, lines, max, c, &rate), "Throughput", &rate(max), app.set.speed.span(), "0");
    let low = low.from_top(6.0);
    let rows = [
        vec![("Send", if n.up { rate(n.send_bps) } else { "–".into() }, Some((c, true))), ("Sent since start", fmt::size(n.sent_total), None)],
        vec![("Receive", if n.up { rate(n.recv_bps) } else { "–".into() }, Some((c, false))), ("Received since start", fmt::size(n.recv_total), None)],
    ];
    let x = stats(ui, low, &rows);
    let mut list = vec![("Adapter name:", n.name.clone())];
    if let Some(ssid) = n.ssid.clone().filter(|_| n.up) {
        list.push(("SSID:", ssid));
    }
    list.push(("Connection type:", n.wifi_type.filter(|_| n.up).unwrap_or(n.kind.label()).to_string()));
    if n.up {
        list.push(("Link speed:", fmt::bits(n.link_bps as f64 / 8.0, false)));
        list.push(("IPv4 address:", n.ipv4.first().cloned().unwrap_or_else(|| "–".into())));
        if let Some(v6) = n.ipv6.first() {
            list.push(("IPv6 address:", v6.clone()));
        }
        if let Some(q) = n.signal {
            list.push(("Signal strength:", format!("{q}%")));
        }
    } else {
        list.push(("State:", "Not connected".into()));
    }
    let fx = x.max(low.x + 330.0);
    facts(ui, fx, low.y, low.right() - fx, &list);
    let menu = more_menu(app);
    context(app, ui, body, menu);
}

// --------------------------------------------------------------------- GPU

fn gpu(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot, luid: i64) {
    let (kind, list) = if s.npus.iter().any(|g| g.info.luid == luid) { ("NPU", &s.npus) } else { ("GPU", &s.gpus) };
    let Some(g) = list.iter().find(|g| g.info.luid == luid) else { return };
    let empty = Default::default();
    let live = app.live.gpus.get(&luid).unwrap_or(&empty);
    let t = ui.t;
    let c = t.res(Res::Gpu);
    let index = list.iter().position(|g| g.info.luid == luid).unwrap_or(0);
    let body = heading(ui, r, &format!("{kind} {index}"), &g.info.name);
    let (top, low) = split(body, 186.0);
    let (engines, memory) = split(top, (top.h * 0.36).clamp(120.0, 180.0));
    let none = Ring::default();
    let mut menus = Vec::new();
    let pct = |v: f64| format!("{v:.0}%");
    let pick: Vec<_> = (0..g.engines.len().min(4))
        .map(|i| app.performance.engines.get(&i).and_then(|n| g.engines.iter().find(|e| &*e.name == n)).unwrap_or(&g.engines[i]))
        .collect();
    let cell_w = if pick.len() == 1 { engines.w } else { (engines.w - 8.0) / 2.0 };
    let rows = pick.len().div_ceil(2).max(1);
    let cell_h = (engines.h - 6.0) / rows as f32;
    for (k, e) in pick.iter().enumerate() {
        let b = rect(engines.x + (k % 2) as f32 * (cell_w + 8.0), engines.y + (k / 2) as f32 * cell_h, cell_w, cell_h - 6.0);
        corners(ui, rect(b.x, b.y, b.w, 16.0), "", &fmt::pct_head(e.load));
        // The engine's name opens a list of the others.
        let tw = ui.c.text_width(&e.name, LIST_SMALL);
        let pr = rect(b.x - 4.0, b.y - 1.0, tw + 24.0, 18.0);
        let pid = sub(id("gpu-pick"), k as u64);
        let resp = ui.hit(pid, pr, Role::Button, &format!("{} engine", e.name));
        ui.c.fill_round(pr, 3.0, t.hover.alpha(if resp.hover { 1.0 } else { 0.0 }));
        ui.c.text(&e.name, rect(b.x, b.y, tw + 4.0, 16.0), LIST_SMALL, if resp.hover { t.text } else { t.label }, Align::Left);
        ui.c.glyph(icon::DOWN, rect(b.x + tw + 5.0, b.y + 1.0, 10.0, 15.0), 7.0, t.label);
        ui.ring(pid, pr, 3.0);
        if resp.click {
            let m = g.engines.iter().map(|o| Item::new(&o.name, Action::GpuEngine(k, o.name.to_string())).radio(o.name == e.name)).collect();
            menus.push((m, (pr.x, pr.bottom() + 2.0)));
        }
        let ring = live.engines.get(&*e.name).unwrap_or(&none);
        let mut ch = chart(app, vec![Line { data: ring, color: c, fill: true, dashed: false, name: &e.name }], 100.0, c, &pct);
        ch.rows = 5;
        ch.cols = 10;
        ch.show(ui, sub(id("gpu-engine"), k as u64), b.from_top(18.0), &e.name);
    }
    let gb = |v: f64| fmt::gb(v as u64);
    // AI chips usually have no memory of their own.
    let own = g.info.dedicated_total > 0 || !g.info.npu;
    let half = if own { memory.h / 2.0 } else { memory.h };
    for (k, (name, ring, max)) in [(format!("Dedicated {kind} memory usage"), &live.dedicated, g.info.dedicated_total), (format!("Shared {kind} memory usage"), &live.shared, g.info.shared_total)].into_iter().skip(!own as usize).enumerate() {
        let b = rect(memory.x, memory.y + k as f32 * half, memory.w, half - 6.0);
        corners(ui, rect(b.x, b.y, b.w, 16.0), &name, &fmt::gb(max));
        let mut ch = chart(app, vec![Line { data: ring, color: c, fill: true, dashed: false, name: "In use" }], max.max(1) as f64, c, &gb);
        ch.rows = 4;
        ch.show(ui, sub(id("gpu-mem"), k as u64), b.from_top(18.0), &name);
    }
    let f = app.set.fahrenheit;
    let low = low.from_top(6.0);
    let na = || "–".to_string();
    let both = |a: u64, b: u64| format!("{:.1}/{}", a as f64 / 1073741824.0, fmt::gb(b));
    let names = [format!("Dedicated {kind} memory"), format!("{kind} Memory"), format!("Shared {kind} memory"), format!("{kind} Temperature")];
    let mut stat_rows = vec![
        vec![("Utilization", fmt::pct_head(g.load), None), (names[0].as_str(), both(g.dedicated, g.info.dedicated_total), None)],
        vec![(names[1].as_str(), both(g.dedicated + g.shared, g.info.dedicated_total + g.info.shared_total), None), (names[2].as_str(), both(g.shared, g.info.shared_total), None)],
        vec![(names[3].as_str(), g.temp_c.map(|v| fmt::temp(v, f)).unwrap_or_else(na), None)],
    ];
    if !own {
        stat_rows[0].truncate(1);
        stat_rows[1].remove(0);
    }
    if g.info.npu && g.temp_c.is_none() {
        stat_rows[2].clear();
    }
    if let Some(w) = g.power_w {
        stat_rows[2].push(("Power", g.power_limit_w.map(|l| format!("{w:.0} of {l:.0} W")).unwrap_or_else(|| format!("{w:.0} W")), None));
    }
    let x = stats(ui, low, &stat_rows);
    let mut list = Vec::new();
    if let Some(v) = g.core_mhz {
        list.push(("Core clock:", format!("{v:.0} MHz")));
    }
    if let Some(v) = g.mem_mhz {
        list.push(("Memory clock:", format!("{v:.0} MHz")));
    }
    match (g.fan_rpm, g.fan_percent) {
        (Some(r), _) => list.push(("Fan:", format!("{r:.0} RPM"))),
        (None, Some(p)) => list.push(("Fan:", if p < 0.5 { "Stopped".into() } else { format!("{p:.0}%") })),
        _ => {}
    }
    list.push(("Driver version:", g.info.driver_version.clone()));
    list.push(("Driver date:", us_date(&g.info.driver_date)));
    if !g.info.directx.is_empty() {
        list.push(("DirectX version:", g.info.directx.clone()));
    }
    list.push(("Physical location:", g.info.location.clone()));
    let fx = x.max(low.x + 330.0);
    facts(ui, fx, low.y, low.right() - fx, &list);
    for (m, at) in menus {
        app.menu(m, at);
    }
    let menu = more_menu(app);
    context(app, ui, body, menu);
}

/// "11-28-2026" to "11/28/2026".
fn us_date(s: &str) -> String {
    s.replace('-', "/")
}

/// Text for the clipboard, in the order the page shows it.
pub fn report(s: &Snapshot, w: Which, set: &Settings) -> String {
    let (name, lines) = summary(s, set, w);
    let mut out = vec![name];
    match w {
        Which::Cpu => {
            let i = &s.cpu_info;
            out.push(String::new());
            out.push(i.name.clone());
            out.push(String::new());
            out.push(format!("Base speed:\t{}", fmt::ghz(i.base_mhz as f64)));
            out.push(format!("Sockets:\t{}", i.sockets));
            out.push(format!("Cores:\t{}", i.cores));
            out.push(format!("Logical processors:\t{}", i.logical));
            out.push(String::new());
            out.push(format!("Utilization\t{}", fmt::pct_head(s.cpu.load)));
            out.push(format!("Speed\t{}", fmt::ghz(s.cpu.mhz)));
            if let Some(t) = s.cpu_temp() {
                out.push(format!("Temperature\t{}", fmt::temp(t, set.fahrenheit)));
            }
            out.push(format!("Up time\t{}", fmt::uptime(s.uptime_s)));
            out.push(format!("Processes\t{}", s.mem.processes));
            out.push(format!("Threads\t{}", s.mem.threads));
            out.push(format!("Handles\t{}", s.mem.handles));
        }
        _ => {
            out.push(String::new());
            out.extend(lines);
        }
    }
    out.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_grids_have_no_gaps() {
        for n in [2usize, 4, 6, 8, 12, 16, 20, 24, 32, 64] {
            let c = best_columns(n, 860.0, 440.0);
            assert_eq!(n % c, 0, "{n} cores in {c} columns");
        }
        assert_eq!(best_columns(24, 860.0, 440.0), 6);
    }

    #[test]
    fn an_unplugged_adapter_falls_back_to_the_cpu() {
        let p = State { which: Which::Net(42), ..Default::default() };
        assert_eq!(p.selected(&Snapshot::default()), Which::Cpu);
    }
}
