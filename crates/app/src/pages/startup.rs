//! Startup apps: what starts at sign-in, with a switch for each.

use std::borrow::Cow;
use std::sync::mpsc::Sender;
use std::sync::Arc;

use taskmgr_core::apps::cmp_names;
use taskmgr_core::helper::Frame;
use taskmgr_core::startup::{bios_seconds, Impact, StartupItem};

use crate::app::{matches, Action, App, Item, Missing, Msg, LIST_TOP};
use crate::gfx::{rect, Align, Rect};
use crate::icons::Icon;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "Name", 260.0, true),
    text_col("publisher", "Publisher", 210.0, true),
    text_col("status", "Status", 100.0, true),
    text_col("impact", "Startup impact", 120.0, true),
    text_col("source", "Startup type", 180.0, true),
    text_col("command", "Command line", 480.0, false),
];

pub struct State {
    pub view: View,
    pub items: Option<Vec<StartupItem>>,
    /// The list already carries what the helper knows about it.
    rated: bool,
}

fn row_id(i: &StartupItem) -> u64 {
    sub(sub(id("startup-item"), id(&i.id)), id(i.source.id()) ^ i.family.as_deref().map(id).unwrap_or(0))
}

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "name", false), items: None, rated: false }
    }
    pub fn take(&mut self, items: Vec<StartupItem>, helper: Option<&Frame>) {
        self.items = Some(items);
        self.rated = false;
        self.rate(helper);
    }
    /// The measurements are readable by administrators only, so they come from the sensor helper.
    pub fn rate(&mut self, helper: Option<&Frame>) {
        if let (Some(l), Some(h), false) = (&mut self.items, helper, self.rated) {
            taskmgr_core::startup::rate(l, &h.startup);
            self.rated = true;
        }
    }
    /// Reads the list in the background: file details can take a moment.
    pub fn load(&mut self, tx: &Sender<Msg>, wake: &Arc<dyn Fn() + Send + Sync>) {
        let (tx, wake) = (tx.clone(), wake.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Startup(taskmgr_core::startup::list()));
            wake();
        });
    }
}

struct List<'a>(Vec<&'a StartupItem>);

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        let i = self.0[row];
        match col {
            "name" => (&*i.name).into(),
            "publisher" => (&*i.publisher).into(),
            "status" => if i.enabled { "Enabled" } else { "Disabled" }.into(),
            "impact" => i.impact.label().into(),
            "source" => i.source.label().into(),
            "command" => (&*i.command).into(),
            _ => "".into(),
        }
    }
    fn icon(&self, row: usize) -> Option<Icon> {
        let i = self.0[row];
        Some(match (&i.app_id, &i.path) {
            (Some(a), _) => Icon::App(a.clone()),
            (None, Some(p)) => Icon::File(p.clone()),
            _ => Icon::Program,
        })
    }
    fn dim(&self, row: usize) -> bool {
        !self.0[row].enabled
    }
}

fn switch(i: &StartupItem, on: bool) -> Action {
    Action::Startup(i.source, i.id.to_string(), i.family.as_deref().map(String::from), i.name.to_string(), on)
}

fn menu(i: &StartupItem) -> Vec<Item> {
    let path = i.path.as_deref().unwrap_or("").to_string();
    vec![
        Item::new(if i.enabled { "Disable" } else { "Enable" }, switch(i, !i.enabled)).icon(if i.enabled { icon::END } else { icon::CHECK }),
        Item::line(),
        Item::new("Open file location", Action::Reveal(path.clone())).icon(icon::FOLDER).when(!path.is_empty()),
        Item::new("Search online", Action::SearchOnline(format!("{} {}", i.name, i.publisher))).icon(icon::SEARCH),
        Item::new("Properties", Action::Properties(path.clone())).icon(icon::PROPERTIES).when(!path.is_empty()),
    ]
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let items = app.startup.items.clone();
    let search = app.search.clone();
    let mut list: Vec<&StartupItem> = items.iter().flatten().filter(|i| matches(&search, &[&i.name, &i.publisher, &i.command])).collect();
    let (key, desc) = app.startup.view.sort();
    let key = key.to_string();
    list.sort_by(|a, b| {
        let o = match key.as_str() {
            "publisher" => cmp_names(&a.publisher, &b.publisher),
            "status" => b.enabled.cmp(&a.enabled),
            "impact" => a.impact.cmp(&b.impact),
            "source" => a.source.label().cmp(b.source.label()),
            "command" => cmp_names(&a.command, &b.command),
            _ => cmp_names(&a.name, &b.name),
        };
        (if desc { o.reverse() } else { o }).then_with(|| cmp_names(&a.name, &b.name))
    });
    let sel = app.startup.view.sel.first().and_then(|r| list.iter().copied().find(|i| row_id(i) == *r));
    let buttons = [
        (icon::CHECK, "Enable", sel.is_some_and(|i| !i.enabled)),
        (icon::END, "Disable", sel.is_some_and(|i| i.enabled)),
        (icon::PROPERTIES, "Properties", sel.is_some_and(|i| i.path.is_some())),
        (icon::MORE, "", sel.is_some()),
    ];
    if let Some((b, pos)) = app.header(ui, sheet, "Startup apps", &buttons) {
        if let Some(i) = sel {
            match b {
                0 => app.act(switch(i, true)),
                1 => app.act(switch(i, false)),
                2 => app.act(Action::Properties(i.path.as_deref().unwrap_or("").to_string())),
                _ => app.menu(menu(i), pos),
            }
        }
    }
    let area = sheet.from_top(LIST_TOP).from_left(2.0);
    if area.w > 700.0 && app.sensors_missing() == Missing::Off && list.iter().any(|i| i.enabled && i.impact == Impact::NotMeasured) {
        let text = "The startup impact is readable with the sensors turned on.";
        let w = ui.c.text_width(text, LIST);
        ui.c.text(text, rect(area.x + 15.0, area.y + 14.0, w + 8.0, 20.0), LIST, ui.t.label, Align::Left);
        if ui.link(id("impact-hint"), area.x + w + 23.0, area.y + 24.0, "Turn them on", LIST) {
            app.act(Action::Sensors(true));
        }
    }
    if let Some(s) = bios_seconds() {
        let r = rect(area.x, area.y + 14.0, area.w - 18.0, 20.0);
        let v = format!("{s:.1} seconds");
        let vw = ui.c.text_width(&v, LIST);
        ui.c.text(&v, r, LIST, ui.t.text, Align::Right);
        ui.c.text("Last BIOS time:", r.less_right(vw + 8.0), LIST, ui.t.label, Align::Right);
    }
    let area = area.from_top(40.0);
    if items.is_none() {
        ui.c.text("Loading", rect(area.x, area.y + 80.0, area.w, 26.0), BODY, ui.t.text2, Align::Center);
        return;
    }
    let rows: Vec<Row> = list.iter().map(|i| Row { id: row_id(i), group: false, depth: 0, expand: None }).collect();
    let src = List(list);
    let table = Table { id: id("startup"), cols: COLS, style: Style::Tiles, multi: false, header_h: 34.0 };
    let out = table.show(ui, area, &mut app.startup.view, &rows, &src);
    if rows.is_empty() {
        super::empty(app, ui, area, "No startup apps");
    }
    if out.changed {
        app.changed();
    }
    if let Some((r, pos)) = out.menu {
        if let Some(i) = src.0.iter().find(|i| row_id(i) == r) {
            app.menu(menu(i), pos);
        }
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("startup", pos);
    }
}
