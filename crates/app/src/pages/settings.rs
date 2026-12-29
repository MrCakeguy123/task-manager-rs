//! Settings, laid out like the original's page.

use taskmgr_core::elevated::APP_EXE;

use crate::app::{Action, App, Item, Page};
use crate::gfx::{rect, Align, Rect};
use crate::settings::{Look, Speed};
use crate::theme::*;
use crate::ui::{id, sub, Id, Ui};

/// Lays cards out from top to bottom.
struct Flow {
    x: f32,
    y: f32,
    w: f32,
}

const CARD_H: f32 = 68.0;

impl Flow {
    fn title(&mut self, ui: &mut Ui, s: &str) {
        self.y += 22.0;
        ui.c.text(s, rect(self.x, self.y, self.w, 20.0), BODY_SEMI, ui.t.text, Align::Left);
        self.y += 28.0;
    }

    /// Card with an icon, a title and a description. Returns the room for a control on its right.
    fn card(&mut self, ui: &mut Ui, g: char, title: &str, text: &str, control_w: f32) -> Rect {
        let tw = self.w - 58.0 - control_w - 32.0;
        let th = if text.is_empty() { 0.0 } else { ui.c.paragraph(text, rect(0.0, 0.0, tw, 0.0), CAPTION, ui.t.text.alpha(0.0)) };
        let h = CARD_H.max(th + 44.0);
        let r = rect(self.x, self.y, self.w, h);
        ui.card(r);
        ui.c.glyph(g, rect(r.x + 18.0, r.y, 20.0, r.h), 20.0, ui.t.text);
        let block = 20.0 + th;
        let ty = r.cy() - block / 2.0;
        ui.c.text(title, rect(r.x + 56.0, ty, tw, 20.0), BODY, ui.t.text, Align::Left);
        if th > 0.0 {
            ui.c.paragraph(text, rect(r.x + 56.0, ty + 20.0, tw, th), CAPTION, ui.t.text2);
        }
        self.y += h + 4.0;
        rect(r.right() - control_w - 16.0, r.cy() - 16.0, control_w, 32.0)
    }
}

fn choice(app: &mut App, ui: &mut Ui, cid: Id, r: Rect, name: &str, value: &str, items: Vec<Item>) {
    if ui.combo(cid, r, value, name) {
        app.cmds.push(crate::app::Cmd::Menu { items, at: (r.x, r.bottom() + 2.0), width: r.w });
    }
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let sid = id("settings");
    let height = sub(sid, 77);
    // The page's own height from the last pass; it depends on how the text wraps.
    let known = ui.m.scroll(height).max;
    let off = ui.scroll(sid, sheet, known);
    let w = (sheet.w - 48.0).min(1000.0);
    let mut f = Flow { x: sheet.x + 24.0, y: sheet.y + 20.0 - off, w };
    let top = f.y;
    ui.c.text("Settings", rect(f.x, f.y, f.w, 40.0), TITLE, ui.t.text, Align::Left);
    f.y += 36.0;

    f.title(ui, "Appearance");
    let look = app.set.look;
    let r = f.card(ui, icon::THEME, "App theme", "Select which app theme to display", 200.0);
    choice(app, ui, id("set-theme"), r, "App theme", look.label(), Look::ALL.iter().map(|l| Item::new(l.label(), Action::SetLook(*l)).radio(*l == look)).collect());

    f.title(ui, "General");
    let start = app.set.start_page;
    let r = f.card(ui, icon::HOME, "Default start page", "Choose which page opens when the app starts", 200.0);
    let mut items: Vec<Item> = Page::NAV.iter().map(|p| Item::new(p.title(), Action::SetStart(Some(*p))).radio(start == Some(*p))).collect();
    items.push(Item::new("The page used last", Action::SetStart(None)).radio(start.is_none()));
    choice(app, ui, id("set-start"), r, "Default start page", start.map(|p| p.title()).unwrap_or("The page used last"), items);
    let speed = app.set.speed;
    let r = f.card(ui, icon::SPEED, "Real time update speed", "Choose how often the figures update: every half second, second or four seconds", 200.0);
    choice(app, ui, id("set-speed"), r, "Update speed", speed.label(), Speed::ALL.iter().map(|s| Item::new(s.label(), Action::SetSpeed(*s)).radio(*s == speed)).collect());

    let toggle = |app: &mut App, ui: &mut Ui, f: &mut Flow, g: char, title: &str, text: &str, on: bool| -> bool {
        let r = f.card(ui, g, title, text, 96.0);
        let mut v = on;
        let hit = ui.toggle(sub(sid, id(title)), r, title, &mut v);
        if hit {
            app.changed();
        }
        hit
    };

    f.title(ui, "Window management");
    if toggle(app, ui, &mut f, icon::WINDOW, "Always on top", "Keep this window above other windows", app.set.on_top) {
        app.set.on_top = !app.set.on_top;
        app.cmds.push(crate::app::Cmd::OnTop);
    }
    if toggle(app, ui, &mut f, icon::WINDOW, "Minimize on use", "Minimize this window when Switch to is used", app.set.minimize_on_use) {
        app.set.minimize_on_use = !app.set.minimize_on_use;
    }
    if toggle(app, ui, &mut f, icon::WINDOW, "Hide when minimized", "Show only the icon in the notification area while minimized", app.set.hide_minimized) {
        app.set.hide_minimized = !app.set.hide_minimized;
    }
    if toggle(app, ui, &mut f, icon::HISTORY, "Keep running when closed", "Closing the window leaves the app in the notification area, so App history has no gaps", app.set.keep_running) {
        app.set.keep_running = !app.set.keep_running;
    }

    f.title(ui, "Readings");
    let st = app.helper.clone();
    let text = if st.driver {
        "Reads CPU temperature, power and voltage, motherboard fans, SATA drive temperatures, and send and receive rates per app. Windows asks for administrator rights once."
    } else {
        "Reads CPU temperature, power and voltage, motherboard fans, SATA drive temperatures, and send and receive rates per app. This also installs the PawnIO sensor driver. Windows asks for administrator rights once."
    };
    if toggle(app, ui, &mut f, icon::TEMPERATURE, "CPU and motherboard sensors", text, st.sensors) {
        app.act(Action::Sensors(!st.sensors));
    }
    if toggle(app, ui, &mut f, icon::TEMPERATURE, "Fahrenheit", "Show temperatures in °F instead of °C", app.set.fahrenheit) {
        app.set.fahrenheit = !app.set.fahrenheit;
    }
    if toggle(app, ui, &mut f, icon::SPEED, "Network rates in bytes", "Show MB/s instead of Mbps", app.set.net_bytes) {
        app.set.net_bytes = !app.set.net_bytes;
    }

    f.title(ui, "Other options");
    if toggle(app, ui, &mut f, icon::LEAF, "Ask before applying Efficiency mode", "Show a confirmation first", app.set.ask_efficiency) {
        app.set.ask_efficiency = !app.set.ask_efficiency;
    }
    let text = match &st.other {
        Some(o) => format!("Another program handles Ctrl+Shift+Esc now: {o}. Turning this on replaces it."),
        None => "Open this app instead of the Windows Task Manager. Windows asks for administrator rights. Turning it off restores the original.".into(),
    };
    if toggle(app, ui, &mut f, icon::KEYBOARD, "Open with Ctrl+Shift+Esc", &text, st.replaced) {
        app.act(Action::ReplaceTaskManager(!st.replaced));
    }
    if st.outdated {
        let r = f.card(ui, icon::RESTART, "Installed copy", "Ctrl+Shift+Esc and the sensors use a copy from another build. Update it to this one; Windows asks for administrator rights.", 150.0);
        if ui.button(id("set-update"), r, "Update", true, true) {
            app.act(Action::UpdateInstalled);
        }
    }
    if !app.elevated {
        let r = f.card(ui, icon::SHIELD, "Administrator rights", "Restart with administrator rights to manage programs that run with them", 150.0);
        if ui.button(id("set-admin"), r, "Restart", false, true) {
            app.act(Action::RestartElevated);
        }
    }
    let r = f.card(ui, icon::OPEN, "Windows Task Manager", "Open the original", 150.0);
    if ui.button(id("set-original"), r, "Open", false, true) {
        app.act(Action::OpenOriginal);
    }
    let r = f.card(ui, icon::RESET, "Reset settings", "Restore every setting and column to its default", 150.0);
    if ui.button(id("set-reset"), r, "Reset", false, true) {
        app.act(Action::ResetSettings);
    }

    f.y += 14.0;
    let v = format!("{} {}", APP_EXE.trim_end_matches(".exe"), env!("CARGO_PKG_VERSION"));
    ui.c.text(&v, rect(f.x, f.y, 300.0, 20.0), CAPTION, ui.t.text2, Align::Left);
    f.y += 36.0;
    ui.m.scroll(height).max = f.y - top + 20.0;
    ui.vbar(sid, sheet);
}
