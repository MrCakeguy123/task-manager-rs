//! Processes: apps with their processes, windows and services, as a heat map.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use taskmgr_core::actions::PRIORITIES;
use taskmgr_core::apps::{cmp_names, AppGroup, Kind};
use taskmgr_core::process::{Proc, ProcKey, Status};
use taskmgr_core::system::Snapshot;

use crate::app::{matches, Action, App, Item, LIST_TOP};
use crate::fmt;
use crate::gfx::{Align, Rect};
use crate::icons::Icon;
use crate::live::Short;
use crate::pages::proc_icon;
use crate::settings::Settings;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "Name", 234.0, true),
    text_col("type", "Type", 130.0, false),
    text_col("status", "Status", 120.0, true),
    text_col("publisher", "Publisher", 160.0, false),
    text_col("pid", "PID", 70.0, false),
    text_col("process", "Process name", 150.0, false),
    text_col("command", "Command line", 300.0, false),
    heat_col("cpu", "CPU", 73.0, true),
    heat_col("memory", "Memory", 100.0, true),
    heat_col("read", "Disk read", 84.0, true),
    heat_col("write", "Disk write", 84.0, true),
    heat_col("disk", "Disk", 84.0, false),
    heat_col("network", "Network", 84.0, true),
    heat_col("send", "Send", 84.0, false),
    heat_col("recv", "Receive", 84.0, false),
    heat_col("gpu", "GPU", 73.0, true),
    text_col("engine", "GPU engine", 130.0, false),
    heat_col("gpumem", "GPU memory", 100.0, false),
    heat_col("power", "Power usage", 100.0, false),
];

pub struct State {
    pub view: View,
    /// Expanded groups, by the root process.
    open: HashSet<ProcKey>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Title(Kind, usize),
    Group(usize),
    Child(usize, usize),
    Window(usize, usize),
    Service(usize, usize),
}

fn key_id(tag: &str, k: ProcKey) -> u64 {
    sub(sub(id(tag), k.pid as u64), k.created as u64)
}

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "name", false), open: HashSet::new() }
    }

    /// Drops selections and expanded rows of programs that have exited.
    pub fn follow(&mut self, s: Option<&Arc<Snapshot>>) {
        let Some(s) = s else { return };
        let alive: HashSet<ProcKey> = s.groups.iter().map(|g| g.root).collect();
        self.open.retain(|k| alive.contains(k));
    }

    pub fn expand_all(&mut self, s: Option<&Snapshot>, on: bool) {
        self.open.clear();
        if let (Some(s), true) = (s, on) {
            self.open.extend(s.groups.iter().filter(|g| expandable(g)).map(|g| g.root));
        }
    }
}

fn expandable(g: &AppGroup) -> bool {
    g.procs.len() > 1 || !g.windows.is_empty() || (!g.services.is_empty() && is_host(g))
}

fn is_host(g: &AppGroup) -> bool {
    g.name.starts_with("Service Host")
}

/// "Google Chrome (29)"
pub fn title_of(g: &AppGroup) -> Cow<'_, str> {
    let n = if is_host(g) { g.services.len() } else { g.procs.len() };
    if n > 1 { Cow::Owned(format!("{} ({n})", g.name)) } else { Cow::Borrowed(&g.name) }
}

/// Rough energy cost, the way Task Manager words it.
fn power(cpu: f64, gpu: f64, disk: f64, net: f64) -> (usize, &'static str) {
    let score = cpu + gpu * 0.8 + (disk / 20e6).min(8.0) + (net / 5e6).min(4.0);
    match score {
        s if s < 1.5 => (0, "Very low"),
        s if s < 5.0 => (0, "Low"),
        s if s < 15.0 => (1, "Moderate"),
        s if s < 40.0 => (3, "High"),
        _ => (4, "Very high"),
    }
}

pub fn heat_load(p: f64) -> usize {
    match p {
        p if p < 2.0 => 0,
        p if p < 50.0 => 1,
        p if p < 75.0 => 2,
        p if p < 90.0 => 3,
        _ => 4,
    }
}

pub fn heat_memory(bytes: u64, used: u64) -> usize {
    match bytes as f64 / used.max(1) as f64 {
        p if p < 0.034 => 0,
        p if p < 0.5 => 1,
        p if p < 0.75 => 2,
        _ => 3,
    }
}

pub fn heat_disk(bps: f64) -> usize {
    match bps / 1048576.0 {
        m if m < 4.0 => 0,
        m if m < 100.0 => 1,
        m if m < 500.0 => 2,
        m if m < 1500.0 => 3,
        _ => 4,
    }
}

pub fn heat_net(bps: f64) -> usize {
    match bps * 8.0 / 1e6 {
        m if m < 1.0 => 0,
        m if m < 100.0 => 1,
        m if m < 400.0 => 2,
        m if m < 900.0 => 3,
        _ => 4,
    }
}

/// One line of figures, from a whole app or a single process.
struct Figures {
    cpu: f64,
    memory: u64,
    read: f64,
    write: f64,
    net: f64,
    send: Option<f64>,
    recv: Option<f64>,
    gpu: f64,
    gpumem: u64,
}

struct List<'a> {
    s: &'a Snapshot,
    set: &'a Settings,
    rows: &'a [Target],
    short: Option<Short>,
}

impl List<'_> {
    fn proc(&self, g: usize, i: usize) -> &Proc {
        &self.s.procs[self.s.groups[g].procs[i]]
    }
    fn figures(&self, t: Target) -> Option<Figures> {
        match t {
            Target::Group(g) => {
                let t = &self.s.groups[g].totals;
                Some(Figures { cpu: t.cpu, memory: t.memory, read: t.read_bps, write: t.write_bps, net: t.net_bps, send: t.net_send, recv: t.net_recv, gpu: t.gpu, gpumem: t.gpu_dedicated })
            }
            Target::Child(g, i) => {
                let p = self.proc(g, i);
                Some(Figures { cpu: p.cpu, memory: p.private_ws, read: p.read_bps, write: p.write_bps, net: p.net_bps, send: p.net_send, recv: p.net_recv, gpu: p.gpu, gpumem: p.gpu_dedicated })
            }
            _ => None,
        }
    }
    fn lead(&self, t: Target) -> Option<&Proc> {
        match t {
            Target::Group(g) => Some(self.proc(g, 0)),
            Target::Child(g, i) => Some(self.proc(g, i)),
            _ => None,
        }
    }
    fn status(&self, t: Target) -> Status {
        match t {
            Target::Group(g) => self.s.groups[g].status,
            Target::Child(g, i) => self.proc(g, i).status,
            Target::Window(g, w) => Status { hung: self.s.groups[g].windows[w].hung, ..Default::default() },
            _ => Status::default(),
        }
    }
}

pub fn status_text(s: Status) -> &'static str {
    if s.hung {
        "Not responding"
    } else if s.suspended {
        "Suspended"
    } else if s.eco {
        "Efficiency mode"
    } else {
        ""
    }
}

/// Status text on the left, state icons on the right edge.
pub fn paint_status(ui: &mut Ui, st: Status, r: Rect) {
    let t = ui.t;
    let mut right = r.right() - 10.0;
    for (on, g, c) in [(st.eco, icon::LEAF, t.good), (st.suspended, icon::PAUSE, t.caution)] {
        if on {
            let b = crate::gfx::rect(right - 16.0, r.y, 16.0, r.h);
            ui.c.glyph(g, b, 16.0, c);
            right -= 22.0;
        }
    }
    if st.hung {
        ui.c.text("Not responding", crate::gfx::rect(r.x + 7.0, r.y, right - r.x - 9.0, r.h), LIST, t.critical, Align::Left);
    }
}

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        let t = self.rows[row];
        if col == "name" {
            return match t {
                Target::Title(k, n) => format!("{} ({n})", k.title()).into(),
                Target::Group(g) => title_of(&self.s.groups[g]),
                Target::Child(g, i) => (&*self.proc(g, i).title).into(),
                Target::Window(g, w) => self.s.groups[g].windows[w].title.as_str().into(),
                Target::Service(g, i) => (&*self.s.groups[g].services[i].display).into(),
            };
        }
        if col == "status" {
            return status_text(self.status(t)).into();
        }
        if let (Some(p), true) = (self.lead(t), matches!(col, "type" | "publisher" | "pid" | "process" | "command" | "engine")) {
            let single = !matches!(t, Target::Group(g) if self.s.groups[g].procs.len() > 1);
            return match col {
                "type" => match t {
                    Target::Group(g) => self.s.groups[g].kind.type_label().into(),
                    _ => "".into(),
                },
                "publisher" => (&*p.publisher).into(),
                "pid" if single && p.key.pid != u32::MAX => p.key.pid.to_string().into(),
                "process" if single => (&*p.name).into(),
                "command" if single => (&*p.meta.command_line).into(),
                "engine" => {
                    let (e, i) = match t {
                        Target::Group(g) => (&self.s.groups[g].gpu_engine, self.s.groups[g].gpu_index),
                        _ => (&p.gpu_engine, p.gpu_index),
                    };
                    if e.is_empty() { "".into() } else { format!("GPU {i} - {e}").into() }
                }
                _ => "".into(),
            };
        }
        let Some(f) = self.figures(t) else { return "".into() };
        let b = self.set.net_bytes;
        let opt = |v: Option<f64>| v.map(|v| fmt::net_rate(v, b)).unwrap_or_else(|| "–".into());
        match col {
            "cpu" => fmt::pct1(f.cpu),
            "memory" => fmt::mem_mb(f.memory),
            "read" => fmt::disk_rate(f.read),
            "write" => fmt::disk_rate(f.write),
            "disk" => fmt::disk_rate(f.read + f.write),
            "network" => fmt::net_rate(f.net, b),
            "send" => opt(f.send),
            "recv" => opt(f.recv),
            "gpu" => fmt::pct1(f.gpu),
            "gpumem" => fmt::mem_mb(f.gpumem),
            "power" => power(f.cpu, f.gpu, f.read + f.write, f.net).1.into(),
            _ => String::new(),
        }
        .into()
    }

    fn heat(&self, row: usize, col: &str) -> usize {
        let Some(f) = self.figures(self.rows[row]) else { return 0 };
        match col {
            "cpu" => heat_load(f.cpu),
            "gpu" => heat_load(f.gpu),
            "memory" => heat_memory(f.memory, self.s.mem.in_use),
            "gpumem" => heat_memory(f.gpumem, self.s.gpus.iter().map(|g| g.dedicated).sum()),
            "read" => heat_disk(f.read),
            "write" => heat_disk(f.write),
            "disk" => heat_disk(f.read + f.write),
            "network" => heat_net(f.net),
            "send" => heat_net(f.send.unwrap_or(0.0)),
            "recv" => heat_net(f.recv.unwrap_or(0.0)),
            "power" => power(f.cpu, f.gpu, f.read + f.write, f.net).0,
            _ => 0,
        }
    }

    fn icon(&self, row: usize) -> Option<Icon> {
        match self.rows[row] {
            Target::Title(..) => None,
            Target::Service(..) => Some(Icon::Program),
            Target::Window(g, w) => {
                let win = &self.s.groups[g].windows[w];
                Some(self.s.proc_by_pid(win.pid).map(proc_icon).unwrap_or(Icon::Program))
            }
            t => self.lead(t).map(proc_icon),
        }
    }

    fn paint(&self, ui: &mut Ui, row: usize, col: &str, r: Rect) -> bool {
        if col == "status" {
            paint_status(ui, self.status(self.rows[row]), r);
            return true;
        }
        false
    }

    fn total(&self, col: &str) -> Option<String> {
        let s = self.s;
        Some(match col {
            "cpu" => fmt::pct_head(s.cpu.load),
            "memory" => fmt::pct0(s.mem.used_percent()),
            "read" => fmt::rate(s.disk_read()),
            "write" => fmt::rate(s.disk_write()),
            "disk" => fmt::pct_head(s.disk_active()),
            "network" => fmt::pct_head(s.net_percent()),
            "gpu" => fmt::pct_head(s.gpu_load()),
            _ => return None,
        })
    }

    /// Task Manager outlines the resource that is running short.
    fn contended(&self, col: &str) -> bool {
        let writes = self.s.disk_write() > self.s.disk_read();
        match self.short {
            Some(Short::Cpu) => col == "cpu",
            Some(Short::Memory) => col == "memory",
            Some(Short::Disk) => col == "disk" || col == if writes { "write" } else { "read" },
            Some(Short::Network) => col == "network",
            None => false,
        }
    }
}

fn order(s: &Snapshot, a: &AppGroup, b: &AppGroup, key: &str) -> Ordering {
    let (x, y) = (&a.totals, &b.totals);
    let lead = |g: &AppGroup| s.procs[g.procs[0]].clone();
    match key {
        "cpu" => x.cpu.total_cmp(&y.cpu),
        "memory" => x.memory.cmp(&y.memory),
        "read" => x.read_bps.total_cmp(&y.read_bps),
        "write" => x.write_bps.total_cmp(&y.write_bps),
        "disk" => (x.read_bps + x.write_bps).total_cmp(&(y.read_bps + y.write_bps)),
        "network" => x.net_bps.total_cmp(&y.net_bps),
        "send" => x.net_send.unwrap_or(0.0).total_cmp(&y.net_send.unwrap_or(0.0)),
        "recv" => x.net_recv.unwrap_or(0.0).total_cmp(&y.net_recv.unwrap_or(0.0)),
        "gpu" => x.gpu.total_cmp(&y.gpu),
        "gpumem" => x.gpu_dedicated.cmp(&y.gpu_dedicated),
        "power" => {
            let p = |t: &taskmgr_core::apps::Totals| t.cpu + t.gpu * 0.8 + t.read_bps / 20e6 + t.write_bps / 20e6;
            p(x).total_cmp(&p(y))
        }
        "status" => status_text(a.status).cmp(status_text(b.status)),
        "publisher" => cmp_names(&a.publisher, &b.publisher),
        "type" => a.kind.cmp(&b.kind),
        "pid" => a.root.pid.cmp(&b.root.pid),
        "process" => cmp_names(&lead(a).name, &lead(b).name),
        "command" => cmp_names(&lead(a).meta.command_line, &lead(b).meta.command_line),
        "engine" => a.gpu_engine.cmp(&b.gpu_engine),
        _ => cmp_names(&a.name, &b.name),
    }
}

/// The visible rows with what each one stands for.
fn build(s: &Snapshot, set: &Settings, st: &State, search: &str) -> (Vec<Target>, Vec<Row>) {
    let (key, desc) = st.view.sort();
    let mut list: Vec<usize> = (0..s.groups.len())
        .filter(|&i| {
            let g = &s.groups[i];
            let q = search.trim();
            q.is_empty()
                || matches(q, &[&g.name, &g.publisher])
                || g.procs.iter().any(|&p| {
                    let p = &s.procs[p];
                    matches(q, &[&p.name, &p.title]) || p.key.pid.to_string() == q
                })
                || g.windows.iter().any(|w| matches(q, &[&w.title]))
                || (is_host(g) && g.services.iter().any(|v| matches(q, &[&v.display, &v.name])))
        })
        .collect();
    list.sort_by(|&a, &b| {
        let (a, b) = (&s.groups[a], &s.groups[b]);
        let o = order(s, a, b, key);
        let o = if desc { o.reverse() } else { o };
        let by_kind = if set.group_by_type { a.kind.cmp(&b.kind) } else { Ordering::Equal };
        by_kind.then(o).then_with(|| cmp_names(&a.name, &b.name)).then(a.root.cmp(&b.root))
    });
    let mut targets = Vec::new();
    let mut rows = Vec::new();
    let mut kind = None;
    for i in list.iter().copied() {
        let g = &s.groups[i];
        if set.group_by_type && kind != Some(g.kind) {
            kind = Some(g.kind);
            let n = list.iter().filter(|&&j| s.groups[j].kind == g.kind).count();
            targets.push(Target::Title(g.kind, n));
            rows.push(Row { id: sub(id("title"), g.kind as u64), group: true, depth: 0, expand: None });
        }
        let open = st.open.contains(&g.root);
        targets.push(Target::Group(i));
        rows.push(Row { id: key_id("group", g.root), group: false, depth: 0, expand: expandable(g).then_some(open) });
        if !open {
            continue;
        }
        for (w, win) in g.windows.iter().enumerate() {
            targets.push(Target::Window(i, w));
            rows.push(Row { id: sub(id("window"), win.hwnd as u64), group: false, depth: 1, expand: None });
        }
        if is_host(g) {
            for (v, svc) in g.services.iter().enumerate() {
                targets.push(Target::Service(i, v));
                rows.push(Row { id: sub(key_id("service", g.root), id(&svc.name)), group: false, depth: 1, expand: None });
            }
        }
        if g.procs.len() > 1 {
            for c in 0..g.procs.len() {
                targets.push(Target::Child(i, c));
                rows.push(Row { id: key_id("proc", s.procs[g.procs[c]].key), group: false, depth: 1, expand: None });
            }
        }
    }
    (targets, rows)
}

/// What the commands apply to.
struct Picked {
    keys: Vec<ProcKey>,
    name: String,
    lead: Option<Proc>,
    group: Option<usize>,
    eco: bool,
    window: Option<isize>,
    hosts_services: bool,
}

fn picked(s: &Snapshot, t: Target) -> Option<Picked> {
    let real = |k: &ProcKey| k.pid != u32::MAX && k.pid != 0;
    Some(match t {
        Target::Title(..) => return None,
        Target::Group(g) => {
            let gr = &s.groups[g];
            Picked {
                keys: gr.procs.iter().map(|&i| s.procs[i].key).filter(real).collect(),
                name: gr.name.to_string(),
                lead: gr.procs.first().map(|&i| s.procs[i].clone()),
                group: Some(g),
                eco: gr.status.eco,
                window: gr.windows.first().map(|w| w.hwnd),
                hosts_services: !gr.services.is_empty(),
            }
        }
        Target::Child(g, i) => {
            let p = &s.procs[s.groups[g].procs[i]];
            Picked {
                keys: Some(p.key).into_iter().filter(real).collect(),
                name: p.title.to_string(),
                lead: Some(p.clone()),
                group: None,
                eco: p.status.eco,
                window: s.groups[g].windows.iter().find(|w| w.pid == p.key.pid).map(|w| w.hwnd),
                hosts_services: s.services.iter().any(|v| v.pid == p.key.pid),
            }
        }
        Target::Window(g, w) => {
            let gr = &s.groups[g];
            let win = &gr.windows[w];
            let p = s.proc_by_pid(win.pid).cloned();
            Picked {
                keys: p.iter().map(|p| p.key).filter(real).collect(),
                name: win.title.clone(),
                lead: p,
                group: None,
                eco: false,
                window: Some(win.hwnd),
                hosts_services: false,
            }
        }
        Target::Service(g, _) => picked(s, Target::Group(g))?,
    })
}

pub fn priority_menu(keys: &[ProcKey], current: u32) -> Item {
    Item::submenu(
        "Set priority",
        PRIORITIES.iter().map(|(c, l)| Item::new(l, Action::Priority(keys.to_vec(), *c)).radio(*c == current)).collect(),
    )
}

fn menu(s: &Snapshot, t: Target, row: &Row) -> Vec<Item> {
    let Some(p) = picked(s, t) else { return Vec::new() };
    let mut m = Vec::new();
    if let Some(open) = row.expand {
        m.push(Item::new(if open { "Collapse" } else { "Expand" }, Action::Expand(row.id)));
        m.push(Item::line());
    }
    if let Target::Service(g, v) = t {
        let svc = &s.groups[g].services[v];
        m.push(Item::new("Stop", Action::Service("stop", svc.name.to_string())).icon(icon::STOP).when(svc.can_stop));
        m.push(Item::new("Restart", Action::Service("restart", svc.name.to_string())).icon(icon::RESTART).when(svc.can_stop));
        m.push(Item::line());
        m.push(Item::new("Search online", Action::SearchOnline(format!("{} service {}", svc.name, svc.display))));
        m.push(Item::new("Go to service", Action::ToServices(svc.pid)));
        return m;
    }
    if let Some(h) = p.window {
        m.push(Item::new("Switch to", Action::SwitchTo(h)));
        if matches!(t, Target::Window(..)) {
            m.push(Item::new("Minimize", Action::MinimizeWindow(h)));
            m.push(Item::new("Maximize", Action::MaximizeWindow(h)));
            m.push(Item::new("Close window", Action::CloseWindow(h)));
        }
        m.push(Item::line());
    }
    let any = !p.keys.is_empty();
    let shell = p.lead.as_ref().filter(|l| l.name.eq_ignore_ascii_case("explorer.exe"));
    match shell {
        Some(e) => m.push(Item::new("Restart", Action::RestartExplorer(e.key)).icon(icon::RESTART)),
        None => m.push(Item::new("End task", Action::End(p.keys.clone(), p.name.clone())).icon(icon::END).when(any).keys("Del")),
    }
    m.push(Item::new("Efficiency mode", Action::Efficiency(p.keys.clone(), p.name.clone(), !p.eco)).icon(icon::LEAF).when(any).check(p.eco));
    if let Some(l) = p.lead.as_ref().filter(|_| any) {
        let sus = match p.group {
            Some(g) => s.groups[g].status.suspended,
            None => l.status.suspended,
        };
        m.push(Item::new(if sus { "Resume" } else { "Suspend" }, Action::Suspend(p.keys.clone(), !sus)).icon(if sus { icon::PLAY } else { icon::PAUSE }));
        m.push(priority_menu(&p.keys, l.priority_class));
    }
    m.push(Item::line());
    if let Some(l) = &p.lead {
        m.push(Item::new("Create memory dump file", Action::Dump(l.key, l.name.to_string())).when(any));
        m.push(Item::new("Go to details", Action::ToDetails(p.keys.iter().map(|k| k.pid).collect())).when(any));
        if p.hosts_services {
            m.push(Item::new("Go to service(s)", Action::ToServices(l.key.pid)));
        }
        let path = l.meta.path.as_deref().unwrap_or("").to_string();
        m.push(Item::line());
        m.push(Item::new("Open file location", Action::Reveal(path.clone())).icon(icon::FOLDER).when(!path.is_empty()));
        m.push(Item::new("Search online", Action::SearchOnline(format!("{} {}", l.name, l.title))).icon(icon::SEARCH));
        m.push(Item::new("Properties", Action::Properties(path.clone())).icon(icon::PROPERTIES).when(!path.is_empty()));
    }
    m
}

fn view_menu(app: &App) -> Vec<Item> {
    vec![
        Item::new("Group by type", Action::GroupByType).check(app.set.group_by_type),
        Item::line(),
        Item::new("Expand all", Action::ExpandAll(true)),
        Item::new("Collapse all", Action::ExpandAll(false)),
        Item::line(),
        Item::new("Select columns", Action::PickColumns("processes")),
    ]
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let snap = app.snap.clone();
    let (targets, rows) = match &snap {
        Some(s) => build(s, &app.set, &app.processes, &app.search),
        None => Default::default(),
    };
    let at = |id: u64| rows.iter().position(|r| r.id == id);
    let sel = app.processes.view.sel.first().copied().and_then(at);
    let pick = sel.zip(snap.as_ref()).and_then(|(i, s)| picked(s, targets[i]));
    let can = pick.as_ref().is_some_and(|p| !p.keys.is_empty());
    let explorer = pick.as_ref().and_then(|p| p.lead.as_ref()).filter(|l| l.name.eq_ignore_ascii_case("explorer.exe")).map(|l| l.key);
    let end = if explorer.is_some() { (icon::RESTART, "Restart task", can) } else { (icon::END, "End task", can) };
    let buttons = [end, (icon::LEAF, "Efficiency mode", can && explorer.is_none()), (icon::MORE, "", true)];
    if let Some((i, pos)) = app.header(ui, sheet, "Processes", &buttons) {
        match (i, &pick) {
            (0, Some(p)) => match explorer {
                Some(k) => app.act(Action::RestartExplorer(k)),
                None => app.act(Action::End(p.keys.clone(), p.name.clone())),
            },
            (1, Some(p)) => app.act(Action::Efficiency(p.keys.clone(), p.name.clone(), !p.eco)),
            (2, _) => {
                let m = view_menu(app);
                app.menu(m, pos);
            }
            _ => {}
        }
    }
    // The list starts two pixels inside the sheet, as in the original.
    let area = sheet.from_top(LIST_TOP).from_left(2.0);
    let Some(s) = snap else { return super::empty(app, ui, area, "") };

    let table = Table { id: id("processes"), cols: COLS, style: Style::Tiles, multi: false, header_h: 50.0 };
    let set = app.set.clone();
    let src = List { s: &s, set: &set, rows: &targets, short: app.live.short() };
    let out = table.show(ui, area, &mut app.processes.view, &rows, &src);
    if rows.is_empty() {
        super::empty(app, ui, area.from_top(50.0), "No processes");
    }
    if out.changed {
        app.changed();
    }
    let flip = |app: &mut App, row: u64| {
        if let Some(Target::Group(g)) = at(row).map(|i| targets[i]) {
            let k = s.groups[g].root;
            if !app.processes.open.remove(&k) {
                app.processes.open.insert(k);
            }
        }
    };
    if let Some(r) = out.toggled {
        flip(app, r);
    }
    if let Some((row, pos)) = out.menu {
        if let Some(i) = at(row) {
            let m = menu(&s, targets[i], &rows[i]);
            if !m.is_empty() {
                app.menu(m, pos);
            }
        }
    }
    if let Some(Target::Window(g, w)) = out.activated.and_then(at).map(|i| targets[i]) {
        app.act(Action::SwitchTo(s.groups[g].windows[w].hwnd));
    }
    if out.delete {
        if let Some(p) = pick.filter(|p| !p.keys.is_empty()) {
            app.act(Action::End(p.keys, p.name));
        }
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("processes", pos);
    }
    // "Expand" chosen from the menu arrives as an action with the row's ID.
    let pending: Vec<u64> = std::mem::take(&mut app.processes_pending);
    for r in pending {
        flip(app, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use taskmgr_core::apps::Totals;
    use taskmgr_core::util::arc;

    fn snap() -> Snapshot {
        let mut s = Snapshot::default();
        for (i, (name, kind, mem)) in [("Zed", Kind::App, 50u64), ("alpha", Kind::App, 90), ("beta", Kind::Background, 70)].into_iter().enumerate() {
            let key = ProcKey { pid: 10 + i as u32, created: 1 };
            s.procs.push(Proc { key, name: arc(&format!("{name}.exe")), title: arc(name), private_ws: mem, ..Default::default() });
            s.groups.push(AppGroup { root: key, kind, name: arc(name), procs: vec![i], totals: Totals { memory: mem, ..Default::default() }, ..Default::default() });
        }
        s
    }

    fn names(s: &Snapshot, set: &Settings, st: &State, q: &str) -> Vec<String> {
        let (t, _) = build(s, set, st, q);
        let l = List { s, set, rows: &t, short: None };
        (0..t.len()).map(|i| l.text(i, "name").into_owned()).collect()
    }

    #[test]
    fn rows_are_grouped_sorted_and_filtered() {
        let (s, mut set) = (snap(), Settings::default());
        let mut st = State::new(TableCfg::default());
        assert_eq!(names(&s, &set, &st, ""), ["Apps (2)", "alpha", "Zed", "Background processes (1)", "beta"]);
        set.group_by_type = false;
        st.view.cfg.sort = Some(("memory".into(), true));
        assert_eq!(names(&s, &set, &st, ""), ["alpha", "beta", "Zed"]);
        assert_eq!(names(&s, &set, &st, "ZED"), ["Zed"]);
        assert_eq!(names(&s, &set, &st, "12"), ["beta"]);
        assert!(names(&s, &set, &st, "nothing").is_empty());
    }

    #[test]
    fn heat_steps_match_what_task_manager_showed() {
        // Steps captured from the original while a test program raised its load.
        for (p, step) in [(0.6, 0), (1.0, 0), (3.5, 1), (8.3, 1), (37.4, 1), (53.3, 2), (75.0, 3), (94.7, 4)] {
            assert_eq!(heat_load(p), step, "{p}%");
        }
    }
}
