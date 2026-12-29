//! Settings, laid out like the original's page.

use crate::app::{Action, App, Item, Page, Update};
use crate::fmt;
use crate::gfx::{rect, Align, Rect};
use crate::settings::{AlertLimits, Look, MiniView, Speed};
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
    ui.reach = true;
    ui.c.text("Settings", rect(f.x, f.y, f.w, 28.0), SUBTITLE, ui.t.text, Align::Left);
    f.y += 28.0;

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

    let st = app.helper.clone();
    if toggle(app, ui, &mut f, icon::POWER, "Start with Windows", "Starts in the notification area when you sign in, so alerts and App history cover the whole day", st.autostart) {
        app.act(Action::Autostart(!st.autostart));
    }

    f.title(ui, "Small view");
    if toggle(app, ui, &mut f, icon::SMALL_VIEW, "Show the small view", "Load and temperatures in a corner, above other windows and games in borderless mode. Drag it to move it, right-click it to choose the figures", app.set.mini.on) {
        app.act(Action::Mini(!app.set.mini.on));
    }
    let r = f.card(ui, icon::THEME, "Background", "How solid it is. With None, only the figures are visible", 200.0);
    let now = app.set.mini.opacity;
    let name = |v: u32| if v == 0 { "None".to_string() } else { format!("{v}%") };
    choice(app, ui, id("set-mini-opacity"), r, "Background", &name(now), MiniView::OPACITIES.iter().map(|v| Item::new(&name(*v), Action::MiniOpacity(*v)).radio(*v == now)).collect());
    if toggle(app, ui, &mut f, icon::WINDOW, "Click through", "Clicks on the small view go to the window below it", app.set.mini.through) {
        app.act(Action::MiniThrough(!app.set.mini.through));
    }

    f.title(ui, "Alerts");
    let a = app.set.alerts;
    let fahrenheit = app.set.fahrenheit;
    let limit = |app: &mut App, ui: &mut Ui, f: &mut Flow, title: &str, text: &str, now: Option<u32>, choices: &[u32], with: &dyn Fn(Option<u32>) -> AlertLimits| {
        let name = |v: Option<u32>| v.map(|v| fmt::temp(v as f64, fahrenheit)).unwrap_or_else(|| "Off".into());
        let r = f.card(ui, icon::BELL, title, text, 200.0);
        let items = choices.iter().map(|v| Some(*v)).chain([None]).map(|v| Item::new(&name(v), Action::SetAlerts(with(v))).radio(v == now)).collect();
        choice(app, ui, sub(sid, id(title)), r, title, &name(now), items);
    };
    let warm = [80, 85, 90, 95, 100];
    limit(app, ui, &mut f, "CPU temperature", "Notify when it stays this high for 10 seconds while the app runs. Needs the sensors", a.cpu, &warm, &|v| AlertLimits { cpu: v, ..a });
    limit(app, ui, &mut f, "GPU temperature", "Notify when a graphics card stays this hot", a.gpu, &warm, &|v| AlertLimits { gpu: v, ..a });
    limit(app, ui, &mut f, "Drive temperature", "Notify when a drive stays this hot", a.drive, &[55, 60, 65, 70, 75, 80], &|v| AlertLimits { drive: v, ..a });
    if toggle(app, ui, &mut f, icon::BELL, "Stopped fans", "Notify when a mainboard fan stops although the CPU is warm", a.fans) {
        app.act(Action::SetAlerts(AlertLimits { fans: !a.fans, ..a }));
    }

    f.title(ui, "Readings");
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

    f.title(ui, "Updates");
    let own = env!("CARGO_PKG_VERSION");
    let (text, button, on) = match &app.update {
        Update::Found(r) if r.setup.is_some() && app.can_install() => (format!("Version {} is available. This is {own}. The app downloads it, closes and opens again; Windows asks for administrator rights", r.version), "Update", true),
        Update::Found(r) => (format!("Version {} is available. This is {own}", r.version), "Open page", true),
        Update::Installing(r) => (format!("Installing version {}", r.version), "Update", false),
        Update::Asking => ("Asking GitHub".into(), "Check now", false),
        Update::Current => (format!("This is version {own}"), "Check now", true),
    };
    let found = matches!(app.update, Update::Found(_));
    let r = f.card(ui, icon::DOWNLOAD, "Task Manager RS", &text, 150.0);
    if ui.button(id("set-check"), r, button, found, on) {
        app.act(if found { Action::InstallUpdate } else { Action::CheckUpdates });
    }
    if toggle(app, ui, &mut f, icon::DOWNLOAD, "Check for updates", "Asks GitHub once a day whether there is a newer version. Nothing about you or this PC is sent along", app.set.check_updates) {
        app.set.check_updates = !app.set.check_updates;
    }

    f.y += 20.0;
    ui.m.scroll(height).max = f.y - top + 20.0;
    ui.reach = false;
    ui.scroll_keys(sid, sheet);
    ui.vbar(sid, sheet);
}
