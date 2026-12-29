pub mod battery;
pub mod details;
pub mod history;
pub mod performance;
pub mod processes;
pub mod sensors;
pub mod services;
pub mod settings;
pub mod startup;
pub mod users;

use taskmgr_core::process::Proc;

use crate::app::{App, Page};
use crate::gfx::{rect, Align, Rect};
use crate::icons::Icon;
use crate::theme::*;
use crate::ui::{id, Ui};

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    match app.page {
        Page::Processes => processes::show(app, ui, sheet),
        Page::Performance => performance::show(app, ui, sheet),
        Page::Sensors => sensors::show(app, ui, sheet),
        Page::History => history::show(app, ui, sheet),
        Page::Startup => startup::show(app, ui, sheet),
        Page::Users => users::show(app, ui, sheet),
        Page::Details => details::show(app, ui, sheet),
        Page::Services => services::show(app, ui, sheet),
        Page::Settings => settings::show(app, ui, sheet),
    }
}

/// The icon Windows shows for a process.
pub fn proc_icon(p: &Proc) -> Icon {
    match (&p.meta.aumid, &p.meta.path) {
        (Some(a), _) => Icon::App(a.clone()),
        (None, Some(f)) => Icon::File(f.clone()),
        _ => Icon::Program,
    }
}

/// Shown instead of an empty list.
pub fn empty(app: &mut App, ui: &mut Ui, area: Rect, what: &str) {
    let cy = area.y + (area.h * 0.38).max(60.0);
    let r = rect(area.x, cy - 24.0, area.w, 26.0);
    // Column lines of the empty table stay out of the text.
    let text = if app.search.trim().is_empty() { what.to_string() } else { format!("No results for \"{}\"", app.search.trim()) };
    let w = ui.c.text_width(&text, BODY_SEMI).max(120.0) + 32.0;
    if app.snap.is_some() && !text.is_empty() {
        ui.c.fill(rect(area.cx() - w / 2.0, cy - 30.0, w, if app.search.trim().is_empty() { 38.0 } else { 80.0 }), ui.t.content);
    }
    if app.snap.is_none() {
        ui.c.text("Loading", r, BODY, ui.t.text2, Align::Center);
        return;
    }
    if app.search.trim().is_empty() {
        ui.c.text(what, r, BODY_SEMI, ui.t.text, Align::Center);
        return;
    }
    ui.c.text(&text, r, BODY_SEMI, ui.t.text, Align::Center);
    let label = "Clear the search";
    let w = ui.c.text_width(label, BODY);
    if ui.link(id("empty-clear"), area.cx() - w / 2.0, cy + 20.0, label, BODY) {
        app.search.clear();
    }
}
