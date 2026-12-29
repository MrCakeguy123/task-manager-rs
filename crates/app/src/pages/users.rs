//! Users: what each signed-in user is using.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::Instant;

use taskmgr_core::apps::{cmp_names, Totals};
use taskmgr_core::process::{Proc, Status};
use taskmgr_core::system::Snapshot;
use taskmgr_core::users::{sessions, Session};

use super::processes::{heat_disk, heat_load, heat_memory, heat_net, paint_status};
use crate::app::{matches, Action, App, Item, LIST_TOP};
use crate::fmt;
use crate::gfx::{Align, Rect};
use crate::icons::Icon;
use crate::pages::proc_icon;
use crate::settings::Settings;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "User", 260.0, true),
    num_col("session", "ID", 50.0, false),
    text_col("kind", "Session", 100.0, false),
    text_col("client", "Client name", 110.0, false),
    text_col("status", "Status", 120.0, true),
    heat_col("cpu", "CPU", 73.0, true),
    heat_col("memory", "Memory", 100.0, true),
    heat_col("read", "Disk read", 84.0, true),
    heat_col("write", "Disk write", 84.0, true),
    heat_col("network", "Network", 84.0, true),
    heat_col("gpu", "GPU", 73.0, true),
];

pub struct State {
    pub view: View,
    open: HashSet<u32>,
    list: Vec<Session>,
    at: Option<Instant>,
}

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "name", false), open: HashSet::new(), list: Vec::new(), at: None }
    }
}

enum Target<'a> {
    User(&'a Session, Totals, usize),
    Proc(&'a Proc),
}

struct List<'a> {
    rows: Vec<Target<'a>>,
    s: &'a Snapshot,
    set: &'a Settings,
}

impl List<'_> {
    fn totals(&self, i: usize) -> Totals {
        match &self.rows[i] {
            Target::User(_, t, _) => t.clone(),
            Target::Proc(p) => add([*p].into_iter()),
        }
    }
}

fn add<'a>(procs: impl Iterator<Item = &'a Proc>) -> Totals {
    let mut t = Totals::default();
    for p in procs {
        t.cpu += p.cpu;
        t.memory += p.private_ws;
        t.read_bps += p.read_bps;
        t.write_bps += p.write_bps;
        t.net_bps += p.net_bps;
        t.gpu = (t.gpu + p.gpu).min(100.0);
    }
    t
}

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        match (&self.rows[row], col) {
            (Target::User(u, _, n), "name") => return format!("{} ({n})", u.user).into(),
            (Target::Proc(p), "name") => return (&*p.title).into(),
            (Target::User(u, ..), "session") => return u.id.to_string().into(),
            (Target::User(u, ..), "kind") => return (&*u.kind).into(),
            (Target::User(u, ..), "client") => return (&*u.client).into(),
            (Target::User(u, ..), "status") => return u.status.into(),
            (Target::Proc(p), "status") => return super::processes::status_text(p.status).into(),
            (Target::Proc(_), "session" | "kind" | "client") => return "".into(),
            _ => {}
        }
        let t = self.totals(row);
        match col {
            "cpu" => fmt::pct1(t.cpu),
            "memory" => fmt::mem_mb(t.memory),
            "read" => fmt::disk_rate(t.read_bps),
            "write" => fmt::disk_rate(t.write_bps),
            "network" => fmt::net_rate(t.net_bps, self.set.net_bytes),
            "gpu" => fmt::pct1(t.gpu),
            _ => String::new(),
        }
        .into()
    }
    fn heat(&self, row: usize, col: &str) -> usize {
        let t = self.totals(row);
        match col {
            "cpu" => heat_load(t.cpu),
            "gpu" => heat_load(t.gpu),
            "memory" => heat_memory(t.memory, self.s.mem.in_use),
            "read" => heat_disk(t.read_bps),
            "write" => heat_disk(t.write_bps),
            "network" => heat_net(t.net_bps),
            _ => 0,
        }
    }
    fn icon(&self, row: usize) -> Option<Icon> {
        match &self.rows[row] {
            Target::User(..) => Some(Icon::Glyph('\u{E77B}')),
            Target::Proc(p) => Some(proc_icon(p)),
        }
    }
    fn paint(&self, ui: &mut Ui, row: usize, col: &str, r: Rect) -> bool {
        if col != "status" {
            return false;
        }
        match &self.rows[row] {
            Target::Proc(p) => paint_status(ui, p.status, r),
            Target::User(u, ..) => {
                paint_status(ui, Status::default(), r);
                ui.c.text(u.status, r.inset(7.0, 0.0), LIST, ui.t.text, Align::Left);
            }
        }
        true
    }
    fn total(&self, col: &str) -> Option<String> {
        let s = self.s;
        Some(match col {
            "cpu" => fmt::pct_head(s.cpu.load),
            "memory" => fmt::pct0(s.mem.used_percent()),
            "read" => fmt::rate(s.disk_read()),
            "write" => fmt::rate(s.disk_write()),
            "network" => fmt::pct_head(s.net_percent()),
            "gpu" => fmt::pct_head(s.gpu_load()),
            _ => return None,
        })
    }
}

fn menu(u: &Session) -> Vec<Item> {
    vec![
        Item::new("Disconnect", Action::Disconnect(u.id)).icon(icon::DISCONNECT).when(u.active),
        Item::new("Sign out", Action::AskSignOut(u.id, u.user.to_string())),
        Item::line(),
        Item::new("Manage user accounts", Action::OpenProgram("ms-settings:otherusers", "")).icon(icon::ACCOUNTS),
    ]
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    if app.users.at.is_none_or(|t| t.elapsed().as_secs() >= 3) {
        app.users.at = Some(Instant::now());
        app.users.list = sessions();
        if app.users.list.len() == 1 && app.users.open.is_empty() && app.users.view.cursor.is_none() {
            app.users.open.insert(app.users.list[0].id);
            app.users.view.cursor = Some(0);
        }
    }
    let snap = app.snap.clone();
    let list = app.users.list.clone();
    let sel_user = app.users.view.sel.first().and_then(|r| list.iter().find(|u| sub(id("user"), u.id as u64) == *r)).cloned();
    let buttons = [(icon::DISCONNECT, "Disconnect", sel_user.as_ref().is_some_and(|u| u.active)), (icon::ACCOUNTS, "Manage user accounts", true)];
    if let Some((i, _)) = app.header(ui, sheet, "Users", &buttons) {
        match (i, &sel_user) {
            (0, Some(u)) => app.act(Action::Disconnect(u.id)),
            (1, _) => app.act(Action::OpenProgram("ms-settings:otherusers", "")),
            _ => {}
        }
    }
    let area = sheet.from_top(LIST_TOP).from_left(2.0);
    let Some(s) = snap else { return super::empty(app, ui, area, "") };
    let (key, desc) = app.users.view.sort();
    let key = key.to_string();
    let search = app.search.clone();
    let cmp = |a: &Totals, b: &Totals| match key.as_str() {
        "cpu" => a.cpu.total_cmp(&b.cpu),
        "memory" => a.memory.cmp(&b.memory),
        "read" => a.read_bps.total_cmp(&b.read_bps),
        "write" => a.write_bps.total_cmp(&b.write_bps),
        "network" => a.net_bps.total_cmp(&b.net_bps),
        "gpu" => a.gpu.total_cmp(&b.gpu),
        _ => std::cmp::Ordering::Equal,
    };
    let dir = |o: std::cmp::Ordering| if desc { o.reverse() } else { o };
    let mut users: Vec<(&Session, Totals, Vec<&Proc>)> = list
        .iter()
        .map(|u| {
            let mut p: Vec<&Proc> = s.procs.iter().filter(|p| p.session == u.id && p.meta.user.eq_ignore_ascii_case(&u.user)).filter(|p| matches(&search, &[&u.user, &p.title, &p.name, &p.publisher])).collect();
            p.sort_by(|a, b| {
                let o = if key == "name" { cmp_names(&a.title, &b.title) } else { cmp(&add([*a].into_iter()), &add([*b].into_iter())) };
                dir(o).then_with(|| cmp_names(&a.title, &b.title)).then(a.key.cmp(&b.key))
            });
            (u, add(p.iter().copied()), p)
        })
        .collect();
    users.sort_by(|a, b| dir(if key == "name" { cmp_names(&a.0.user, &b.0.user) } else { cmp(&a.1, &b.1) }));
    let mut rows = Vec::new();
    let mut targets = Vec::new();
    for (u, t, procs) in users {
        let open = app.users.open.contains(&u.id);
        rows.push(Row { id: sub(id("user"), u.id as u64), group: false, depth: 0, expand: Some(open) });
        targets.push(Target::User(u, t, procs.len()));
        if open {
            for p in procs {
                rows.push(Row { id: sub(sub(id("user-proc"), p.key.pid as u64), p.key.created as u64), group: false, depth: 1, expand: None });
                targets.push(Target::Proc(p));
            }
        }
    }
    let set = app.set.clone();
    let src = List { rows: targets, s: &s, set: &set };
    let table = Table { id: id("users"), cols: COLS, style: Style::Tiles, multi: false, header_h: 50.0 };
    let out = table.show(ui, area, &mut app.users.view, &rows, &src);
    if out.changed {
        app.changed();
    }
    let at = |r: u64| rows.iter().position(|x| x.id == r).map(|i| &src.rows[i]);
    if let Some(Target::User(u, ..)) = out.toggled.and_then(at) {
        if !app.users.open.remove(&u.id) {
            app.users.open.insert(u.id);
        }
    }
    if let Some((r, pos)) = out.menu {
        match at(r) {
            Some(Target::User(u, ..)) => app.menu(menu(u), pos),
            Some(Target::Proc(p)) => {
                let m = vec![
                    Item::new("End task", Action::End(vec![p.key], p.title.to_string())).icon(icon::END).keys("Del"),
                    Item::new("Go to details", Action::ToDetails(vec![p.key.pid])),
                    Item::line(),
                    Item::new("Open file location", Action::Reveal(p.meta.path.as_deref().unwrap_or("").into())).icon(icon::FOLDER).when(p.meta.path.is_some()),
                    Item::new("Properties", Action::Properties(p.meta.path.as_deref().unwrap_or("").into())).icon(icon::PROPERTIES).when(p.meta.path.is_some()),
                ];
                app.menu(m, pos);
            }
            None => {}
        }
    }
    if out.delete {
        if let Some(Target::Proc(p)) = app.users.view.sel.first().copied().and_then(at) {
            app.act(Action::End(vec![p.key], p.title.to_string()));
        }
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("users", pos);
    }
}
