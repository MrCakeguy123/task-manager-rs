//! Details: every process with exact figures and all of its facts.

use std::borrow::Cow;
use std::cmp::Ordering;

use taskmgr_core::actions::priority_label;
use taskmgr_core::apps::cmp_names;
use taskmgr_core::process::{Proc, ProcKey};
use taskmgr_core::system::Snapshot;

use crate::app::{matches, Action, App, Item, LIST_TOP};
use crate::fmt;
use crate::gfx::Rect;
use crate::icons::Icon;
use crate::pages::{proc_icon, processes::priority_menu};
use crate::settings::Settings;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "Name", 220.0, true),
    num_col("pid", "PID", 60.0, true),
    text_col("status", "Status", 100.0, true),
    text_col("user", "User name", 120.0, true),
    num_col("cpu", "CPU", 56.0, true),
    num_col("memory", "Memory (private)", 110.0, true),
    num_col("read", "Disk read", 86.0, true),
    num_col("write", "Disk write", 86.0, true),
    num_col("network", "Network", 86.0, true),
    text_col("arch", "Architecture", 84.0, true),
    text_col("description", "Description", 280.0, true),
    text_col("publisher", "Publisher", 180.0, false),
    text_col("package", "Package name", 260.0, false),
    num_col("session", "Session ID", 76.0, false),
    num_col("parent", "Parent PID", 80.0, false),
    text_col("started", "Start time", 140.0, false),
    num_col("cputime", "CPU time", 76.0, false),
    num_col("ws", "Working set", 100.0, false),
    num_col("peak", "Peak working set", 110.0, false),
    num_col("shared", "Shared working set", 120.0, false),
    num_col("commit", "Commit size", 100.0, false),
    num_col("paged", "Paged pool", 86.0, false),
    num_col("nonpaged", "NP pool", 80.0, false),
    num_col("faults", "Page faults", 96.0, false),
    num_col("pfdelta", "PF Delta", 76.0, false),
    text_col("priority", "Base priority", 96.0, false),
    num_col("handles", "Handles", 70.0, false),
    num_col("threads", "Threads", 64.0, false),
    num_col("userobj", "USER objects", 90.0, false),
    num_col("gdi", "GDI objects", 86.0, false),
    num_col("readtotal", "Read in total", 96.0, false),
    num_col("writetotal", "Written in total", 104.0, false),
    num_col("send", "Send", 86.0, false),
    num_col("recv", "Receive", 86.0, false),
    num_col("gpu", "GPU", 56.0, false),
    text_col("engine", "GPU engine", 130.0, false),
    num_col("gpumem", "Dedicated GPU memory", 140.0, false),
    num_col("gpushared", "Shared GPU memory", 130.0, false),
    text_col("elevated", "Elevated", 66.0, false),
    text_col("efficiency", "Power throttling", 104.0, false),
    text_col("path", "Image path name", 340.0, false),
    text_col("command", "Command line", 420.0, false),
];

pub struct State {
    pub view: View,
}

pub fn row_id(k: ProcKey) -> u64 {
    sub(sub(id("detail"), k.pid as u64), k.created as u64)
}

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "name", false) }
    }
    /// Selects the given processes and scrolls to the first.
    pub fn pick(&mut self, s: Option<&Snapshot>, pids: &[u32]) {
        let Some(s) = s else { return };
        let ids: Vec<u64> = s.procs.iter().filter(|p| pids.contains(&p.key.pid)).map(|p| row_id(p.key)).collect();
        if let Some(first) = pids.first().and_then(|f| s.proc_by_pid(*f)) {
            self.view.select(row_id(first.key));
            self.view.sel = ids;
        }
    }
    fn shows(&self, key: &str) -> bool {
        self.view.cfg.is_shown(COLS, key)
    }
}

struct List<'a> {
    procs: Vec<&'a Proc>,
    set: &'a Settings,
}

fn status(p: &Proc) -> &'static str {
    if p.status.suspended {
        "Suspended"
    } else if p.status.hung {
        "Not responding"
    } else {
        "Running"
    }
}

fn elevated(p: &Proc) -> &'static str {
    match p.meta.elevated {
        Some(true) => "Yes",
        Some(false) => "No",
        None => "",
    }
}

/// "12/29/2026 10:15 AM"
fn started(p: &Proc) -> String {
    if p.key.created == 0 {
        return String::new();
    }
    let minute = taskmgr_core::util::filetime_to_unix_ms(p.key.created) / 60_000;
    let off = taskmgr_core::history::utc_offset_minutes();
    format!("{} {}", fmt::date(((minute + off as i64) / 1440) as u32), fmt::clock(minute, off))
}

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        let p = self.procs[row];
        let b = self.set.net_bytes;
        let opt = |v: Option<f64>| v.map(|v| fmt::net_rate(v, b)).unwrap_or_else(|| "–".into());
        match col {
            "name" => (&*p.name).into(),
            "pid" => if p.key.pid == u32::MAX { "-".into() } else { p.key.pid.to_string().into() },
            "status" => status(p).into(),
            "user" => (&*p.meta.user).into(),
            "cpu" => fmt::pct1(p.cpu).into(),
            "memory" => fmt::kb(p.private_ws).into(),
            "read" => fmt::disk_rate(p.read_bps).into(),
            "write" => fmt::disk_rate(p.write_bps).into(),
            "network" => fmt::net_rate(p.net_bps, b).into(),
            "arch" => p.meta.arch.into(),
            "description" => (&*p.title).into(),
            "publisher" => (&*p.publisher).into(),
            "package" => p.meta.package.as_deref().unwrap_or("").into(),
            "session" => p.session.to_string().into(),
            "parent" => p.ppid.to_string().into(),
            "started" => started(p).into(),
            "cputime" => fmt::hms(p.cpu_time as f64 / 1e7).into(),
            "ws" => fmt::kb(p.working_set).into(),
            "peak" => fmt::kb(p.peak_ws).into(),
            "shared" => fmt::kb(p.working_set.saturating_sub(p.private_ws)).into(),
            "commit" => fmt::kb(p.commit).into(),
            "paged" => fmt::kb(p.paged_pool).into(),
            "nonpaged" => fmt::kb(p.nonpaged_pool).into(),
            "faults" => fmt::count(p.page_faults as u64).into(),
            "pfdelta" => fmt::count(p.page_faults_delta as u64).into(),
            "priority" => priority_label(p.priority_class).into(),
            "handles" => fmt::count(p.handles as u64).into(),
            "threads" => p.threads.to_string().into(),
            "userobj" => p.user_objects.to_string().into(),
            "gdi" => p.gdi.to_string().into(),
            "readtotal" => fmt::size(p.read_total).into(),
            "writetotal" => fmt::size(p.write_total).into(),
            "send" => opt(p.net_send).into(),
            "recv" => opt(p.net_recv).into(),
            "gpu" => fmt::pct1(p.gpu).into(),
            "engine" => if p.gpu_engine.is_empty() { "".into() } else { format!("GPU {} - {}", p.gpu_index, p.gpu_engine).into() },
            "gpumem" => fmt::kb(p.gpu_dedicated).into(),
            "gpushared" => fmt::kb(p.gpu_shared).into(),
            "elevated" => elevated(p).into(),
            "efficiency" => if p.status.eco { "Enabled" } else { "Disabled" }.into(),
            "path" => p.meta.path.as_deref().unwrap_or("").into(),
            "command" => (&*p.meta.command_line).into(),
            _ => "".into(),
        }
    }
    fn icon(&self, row: usize) -> Option<Icon> {
        Some(proc_icon(self.procs[row]))
    }
    fn dim(&self, row: usize) -> bool {
        self.procs[row].status.suspended
    }
}

fn order(a: &Proc, b: &Proc, key: &str) -> Ordering {
    match key {
        "pid" => a.key.pid.cmp(&b.key.pid),
        "status" => status(a).cmp(status(b)),
        "user" => cmp_names(&a.meta.user, &b.meta.user),
        "cpu" => a.cpu.total_cmp(&b.cpu),
        "memory" => a.private_ws.cmp(&b.private_ws),
        "read" => a.read_bps.total_cmp(&b.read_bps),
        "write" => a.write_bps.total_cmp(&b.write_bps),
        "network" => a.net_bps.total_cmp(&b.net_bps),
        "arch" => a.meta.arch.cmp(b.meta.arch),
        "description" => cmp_names(&a.title, &b.title),
        "publisher" => cmp_names(&a.publisher, &b.publisher),
        "package" => a.meta.package.cmp(&b.meta.package),
        "session" => a.session.cmp(&b.session),
        "parent" => a.ppid.cmp(&b.ppid),
        "started" => a.key.created.cmp(&b.key.created),
        "cputime" => a.cpu_time.cmp(&b.cpu_time),
        "ws" => a.working_set.cmp(&b.working_set),
        "peak" => a.peak_ws.cmp(&b.peak_ws),
        "shared" => (a.working_set.saturating_sub(a.private_ws)).cmp(&b.working_set.saturating_sub(b.private_ws)),
        "commit" => a.commit.cmp(&b.commit),
        "paged" => a.paged_pool.cmp(&b.paged_pool),
        "nonpaged" => a.nonpaged_pool.cmp(&b.nonpaged_pool),
        "faults" => a.page_faults.cmp(&b.page_faults),
        "pfdelta" => a.page_faults_delta.cmp(&b.page_faults_delta),
        "priority" => a.base_priority.cmp(&b.base_priority),
        "handles" => a.handles.cmp(&b.handles),
        "threads" => a.threads.cmp(&b.threads),
        "userobj" => a.user_objects.cmp(&b.user_objects),
        "gdi" => a.gdi.cmp(&b.gdi),
        "readtotal" => a.read_total.cmp(&b.read_total),
        "writetotal" => a.write_total.cmp(&b.write_total),
        "send" => a.net_send.unwrap_or(0.0).total_cmp(&b.net_send.unwrap_or(0.0)),
        "recv" => a.net_recv.unwrap_or(0.0).total_cmp(&b.net_recv.unwrap_or(0.0)),
        "gpu" => a.gpu.total_cmp(&b.gpu),
        "engine" => a.gpu_engine.cmp(&b.gpu_engine),
        "gpumem" => a.gpu_dedicated.cmp(&b.gpu_dedicated),
        "gpushared" => a.gpu_shared.cmp(&b.gpu_shared),
        "elevated" => elevated(a).cmp(elevated(b)),
        "efficiency" => a.status.eco.cmp(&b.status.eco),
        "path" => cmp_names(a.meta.path.as_deref().unwrap_or(""), b.meta.path.as_deref().unwrap_or("")),
        "command" => cmp_names(&a.meta.command_line, &b.meta.command_line),
        _ => cmp_names(&a.name, &b.name),
    }
}

fn menu(sel: &[&Proc]) -> Vec<Item> {
    let Some(p) = sel.first() else { return Vec::new() };
    let keys: Vec<ProcKey> = sel.iter().map(|p| p.key).filter(|k| k.pid != 0 && k.pid != u32::MAX).collect();
    let any = !keys.is_empty();
    let one = any && sel.len() == 1;
    let name = if sel.len() == 1 { p.name.to_string() } else { format!("{} processes", sel.len()) };
    let path = p.meta.path.as_deref().unwrap_or("").to_string();
    let services = p.name.eq_ignore_ascii_case("svchost.exe") || p.name.eq_ignore_ascii_case("services.exe");
    vec![
        Item::new("End task", Action::End(keys.clone(), name.clone())).icon(icon::END).when(any).keys("Del"),
        Item::new("End process tree", Action::EndTree(p.key, name.clone())).when(one),
        Item::line(),
        priority_menu(&keys, p.priority_class).when(any),
        Item::new("Set affinity", Action::AskAffinity(p.key, p.name.to_string())).when(one),
        Item::new("Efficiency mode", Action::Efficiency(keys.clone(), name.clone(), !p.status.eco)).icon(icon::LEAF).when(any).check(p.status.eco),
        Item::new(if p.status.suspended { "Resume" } else { "Suspend" }, Action::Suspend(keys.clone(), !p.status.suspended)).icon(if p.status.suspended { icon::PLAY } else { icon::PAUSE }).when(any),
        Item::line(),
        Item::new("Create memory dump file", Action::Dump(p.key, p.name.to_string())).when(one),
        Item::new("Go to service(s)", Action::ToServices(p.key.pid)).when(one && services),
        Item::line(),
        Item::new("Open file location", Action::Reveal(path.clone())).icon(icon::FOLDER).when(!path.is_empty()),
        Item::new("Search online", Action::SearchOnline(format!("{} {}", p.name, p.title))).icon(icon::SEARCH),
        Item::new("Properties", Action::Properties(path.clone())).icon(icon::PROPERTIES).when(!path.is_empty()),
        Item::line(),
        Item::new("Copy path", Action::CopyText(path.clone())).icon(icon::COPY).when(!path.is_empty()),
    ]
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let snap = app.snap.clone();
    let search = app.search.clone();
    let mut procs: Vec<&Proc> = match &snap {
        Some(s) => s.procs.iter().filter(|p| matches(&search, &[&p.name, &p.title, &p.publisher, &p.meta.user]) || p.key.pid.to_string() == search.trim()).collect(),
        None => Vec::new(),
    };
    let (key, desc) = app.details.view.sort();
    let key = key.to_string();
    procs.sort_by(|a, b| {
        let o = order(a, b, &key);
        (if desc { o.reverse() } else { o }).then_with(|| cmp_names(&a.name, &b.name)).then(a.key.cmp(&b.key))
    });
    let sel: Vec<&Proc> = procs.iter().copied().filter(|p| app.details.view.sel.contains(&row_id(p.key))).collect();
    let keys: Vec<ProcKey> = sel.iter().map(|p| p.key).filter(|k| k.pid != 0 && k.pid != u32::MAX).collect();
    let name = if sel.len() == 1 { sel[0].name.to_string() } else { format!("{} processes", sel.len()) };
    let buttons = [(icon::END, "End task", !keys.is_empty()), (icon::MORE, "", true)];
    if let Some((i, pos)) = app.header(ui, sheet, "Details", &buttons) {
        if i == 0 {
            app.act(Action::End(keys.clone(), name.clone()));
        } else {
            let mut m = menu(&sel);
            if !m.is_empty() {
                m.push(Item::line());
            }
            m.push(Item::new("Select columns", Action::PickColumns("details")));
            app.menu(m, pos);
        }
    }
    let area = sheet.from_top(LIST_TOP).from_left(2.0);
    if snap.is_none() {
        return super::empty(app, ui, area, "");
    }
    app.want_gui = app.details.shows("gdi") || app.details.shows("userobj");
    let rows: Vec<Row> = procs.iter().map(|p| Row { id: row_id(p.key), group: false, depth: 0, expand: None }).collect();
    let set = app.set.clone();
    let src = List { procs, set: &set };
    let table = Table { id: id("details"), cols: COLS, style: Style::Dense, multi: true, header_h: 26.0 };
    let out = table.show(ui, area, &mut app.details.view, &rows, &src);
    if rows.is_empty() {
        super::empty(app, ui, area, "No processes");
    }
    if out.changed {
        app.changed();
    }
    if let Some((_, pos)) = out.menu {
        // The right click may just have changed the selection.
        let sel: Vec<&Proc> = src.procs.iter().copied().filter(|p| app.details.view.sel.contains(&row_id(p.key))).collect();
        app.menu(menu(&sel), pos);
    }
    if out.delete && !keys.is_empty() {
        app.act(Action::End(keys, name));
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("details", pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column without a case in `text` would silently stay empty.
    #[test]
    fn every_column_has_text() {
        let mut m = taskmgr_core::process::ProcMonitor::new(8);
        m.want_gui_objects = true;
        let mut p = m.sample().unwrap().into_iter().find(|p| p.key.pid == std::process::id()).unwrap();
        p.title = p.name.clone();
        p.publisher = p.name.clone();
        p.gpu_engine = p.name.clone();
        let set = Settings::default();
        let l = List { procs: vec![&p], set: &set };
        for c in COLS.iter().filter(|c| c.key != "package") {
            assert!(!l.text(0, c.key).is_empty(), "{}", c.key);
        }
    }
}
