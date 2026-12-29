//! Services: every Windows service with its state and controls.

use std::borrow::Cow;

use taskmgr_core::apps::cmp_names;
use taskmgr_core::services::{Service, State as Svc};
use taskmgr_core::system::Snapshot;

use crate::app::{matches, Action, App, Item, LIST_TOP};
use crate::gfx::Rect;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "Name", 230.0, true),
    num_col("pid", "PID", 60.0, true),
    text_col("display", "Description", 330.0, true),
    text_col("status", "Status", 90.0, true),
    text_col("group", "Group", 210.0, true),
    text_col("start", "Startup type", 96.0, false),
    text_col("account", "Log on as", 140.0, false),
    text_col("about", "Details", 500.0, false),
];

pub struct State {
    pub view: View,
}

fn row_id(name: &str) -> u64 {
    sub(id("svc"), id(name))
}

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "name", false) }
    }
    /// Selects the services a process hosts.
    pub fn pick(&mut self, s: Option<&Snapshot>, pid: u32) {
        let Some(s) = s else { return };
        let mut l: Vec<&Service> = s.services.iter().filter(|v| v.pid == pid).collect();
        l.sort_by(|a, b| cmp_names(&a.name, &b.name));
        if let Some(f) = l.first() {
            self.view.select(row_id(&f.name));
        }
    }
}

struct List<'a>(Vec<&'a Service>);

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        let s = self.0[row];
        match col {
            "name" => (&*s.name).into(),
            "pid" => if s.pid == 0 { "".into() } else { s.pid.to_string().into() },
            "display" => (&*s.display).into(),
            "status" => s.state.label().into(),
            "group" => (&*s.group).into(),
            "start" => s.start.into(),
            "account" => (&*s.account).into(),
            "about" => (&*s.description).into(),
            _ => "".into(),
        }
    }
    fn icon(&self, _: usize) -> Option<crate::icons::Icon> {
        Some(crate::icons::Icon::Glyph(icon::SETTINGS))
    }
}

fn menu(s: &Service) -> Vec<Item> {
    let n = s.name.to_string();
    vec![
        Item::new("Start", Action::Service("start", n.clone())).icon(icon::PLAY).when(s.state == Svc::Stopped && s.start != "Disabled"),
        Item::new("Stop", Action::Service("stop", n.clone())).icon(icon::STOP).when(s.can_stop),
        Item::new("Restart", Action::Service("restart", n.clone())).icon(icon::RESTART).when(s.can_stop),
        Item::line(),
        Item::new("Open Services", Action::OpenProgram("services.msc", "")).icon(icon::SERVICES),
        Item::new("Search online", Action::SearchOnline(format!("{} service {}", s.name, s.display))).icon(icon::SEARCH),
        Item::new("Go to details", Action::ToDetails(vec![s.pid])).when(s.pid != 0),
    ]
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let snap = app.snap.clone();
    let search = app.search.clone();
    let mut list: Vec<&Service> = match &snap {
        Some(s) => s.services.iter().filter(|v| matches(&search, &[&v.name, &v.display, &v.group]) || (v.pid != 0 && v.pid.to_string() == search.trim())).collect(),
        None => Vec::new(),
    };
    let (key, desc) = app.services.view.sort();
    let key = key.to_string();
    list.sort_by(|a, b| {
        let o = match key.as_str() {
            "pid" => a.pid.cmp(&b.pid),
            "display" => cmp_names(&a.display, &b.display),
            "status" => a.state.cmp(&b.state),
            "group" => cmp_names(&a.group, &b.group),
            "start" => a.start.cmp(b.start),
            "account" => cmp_names(&a.account, &b.account),
            "about" => cmp_names(&a.description, &b.description),
            _ => cmp_names(&a.name, &b.name),
        };
        (if desc { o.reverse() } else { o }).then_with(|| cmp_names(&a.name, &b.name))
    });
    let sel = app.services.view.sel.first().and_then(|i| list.iter().copied().find(|s| row_id(&s.name) == *i));
    let on = |f: &dyn Fn(&Service) -> bool| sel.is_some_and(f);
    let buttons = [
        (icon::PLAY, "Start", on(&|s| s.state == Svc::Stopped && s.start != "Disabled")),
        (icon::STOP, "Stop", on(&|s| s.can_stop)),
        (icon::RESTART, "Restart", on(&|s| s.can_stop)),
        (icon::MORE, "", true),
    ];
    if let Some((i, pos)) = app.header(ui, sheet, "Services", &buttons) {
        match (i, sel) {
            (3, Some(s)) => app.menu(menu(s), pos),
            (3, None) => app.menu(vec![Item::new("Open Services", Action::OpenProgram("services.msc", "")).icon(icon::SERVICES)], pos),
            (i, Some(s)) => app.act(Action::Service(["start", "stop", "restart"][i.min(2)], s.name.to_string())),
            _ => {}
        }
    }
    let area = sheet.from_top(LIST_TOP).from_left(2.0);
    if snap.is_none() {
        return super::empty(app, ui, area, "");
    }
    let rows: Vec<Row> = list.iter().map(|s| Row { id: row_id(&s.name), group: false, depth: 0, expand: None }).collect();
    let src = List(list);
    let table = Table { id: id("services"), cols: COLS, style: Style::Dense, multi: false, header_h: 26.0 };
    let out = table.show(ui, area, &mut app.services.view, &rows, &src);
    if rows.is_empty() {
        super::empty(app, ui, area, "No services");
    }
    if out.changed {
        app.changed();
    }
    if let Some((r, pos)) = out.menu {
        if let Some(s) = src.0.iter().find(|s| row_id(&s.name) == r) {
            app.menu(menu(s), pos);
        }
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("services", pos);
    }
}
