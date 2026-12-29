//! Sensors: temperatures at a glance, then every reading with its lowest and highest value.

use std::borrow::Cow;

use taskmgr_core::sensors::{collect, Sensor, Unit};
use taskmgr_core::system::Snapshot;

use crate::app::{matches, Action, App, Item, Missing, HEADER_H};
use crate::fmt;
use crate::gfx::{rect, Align, Rect};
use crate::live::{sensor_key, Live, Ring};
use crate::settings::Settings;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Role, Ui};

const COLS: &[Col] = &[
    text_col("name", "Sensor", 250.0, true),
    text_col("unit", "Type", 110.0, true),
    heat_col("value", "Value", 96.0, true),
    heat_col("low", "Lowest", 96.0, true),
    heat_col("high", "Highest", 96.0, true),
    text_col("source", "Source", 150.0, true),
];

#[derive(Default)]
pub struct State {
    view: View,
}

fn show_value(v: f64, u: Unit, set: &Settings) -> String {
    match u {
        Unit::Celsius => fmt::temp(v, set.fahrenheit),
        Unit::Watt => format!("{v:.1} W"),
        Unit::Volt => format!("{v:.3} V"),
        Unit::Rpm => format!("{} RPM", fmt::grouped(v, 0)),
        Unit::Percent => format!("{v:.0}%"),
        Unit::MHz => format!("{} MHz", fmt::grouped(v, 0)),
    }
}

/// The name the user gave, or the sensor's own.
fn label<'a>(set: &'a Settings, s: &'a Sensor) -> &'a str {
    set.sensor_names.get(&sensor_key(s)).map(String::as_str).unwrap_or(&s.name)
}

/// Warm colours only where a reading deserves attention.
fn heat(v: f64, u: Unit) -> usize {
    match u {
        Unit::Celsius => match v {
            v if v < 50.0 => 0,
            v if v < 70.0 => 1,
            v if v < 80.0 => 2,
            v if v < 90.0 => 3,
            _ => 4,
        },
        Unit::Percent => super::processes::heat_load(v),
        _ => 0,
    }
}

enum Line<'a> {
    Device(&'a str),
    Reading(&'a Sensor),
}

struct List<'a> {
    rows: Vec<Line<'a>>,
    live: &'a Live,
    set: &'a Settings,
}

impl List<'_> {
    fn value(&self, row: usize, col: &str) -> Option<(f64, Unit)> {
        let Line::Reading(s) = &self.rows[row] else { return None };
        let (lo, hi) = self.live.ranges.get(&sensor_key(s)).copied().unwrap_or((s.value, s.value));
        match col {
            "value" => Some((s.value, s.unit)),
            "low" => Some((lo, s.unit)),
            "high" => Some((hi, s.unit)),
            _ => None,
        }
    }
}

impl Source for List<'_> {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        match (&self.rows[row], col) {
            (Line::Device(d), "name") => (*d).into(),
            (Line::Device(_), _) => "".into(),
            (Line::Reading(s), "name") => label(self.set, s).into(),
            (Line::Reading(s), "unit") => s.unit.title().into(),
            (Line::Reading(s), "source") => s.source.into(),
            _ => self.value(row, col).map(|(v, u)| show_value(v, u, self.set)).unwrap_or_default().into(),
        }
    }
    fn heat(&self, row: usize, col: &str) -> usize {
        // Wear and fan speed are not load, so they stay calm.
        if matches!(&self.rows[row], Line::Reading(s) if matches!(&*s.name, "Life used" | "Fan" | "Charge" | "Health")) {
            return 0;
        }
        self.value(row, col).map(|(v, u)| heat(v, u)).unwrap_or(0)
    }
}

struct Card<'a> {
    name: String,
    model: String,
    temp: Option<f64>,
    past: Option<&'a Ring>,
    /// Shown in place of a missing temperature.
    without: &'static str,
}

/// One card per device that may report a temperature. `drives` explains a drive without one.
fn cards<'a>(s: &Snapshot, live: &'a Live, drives: &'static str) -> Vec<Card<'a>> {
    let mut v = vec![Card { name: "CPU".into(), model: s.cpu_info.name.clone(), temp: s.cpu_temp(), past: Some(&live.cpu_temp), without: "No temperature reported" }];
    for (i, g) in s.gpus.iter().enumerate() {
        v.push(Card {
            name: format!("GPU {i}"),
            model: g.info.name.clone(),
            temp: g.temp_c,
            past: live.gpus.get(&g.info.luid).map(|l| &l.temp),
            without: if g.asleep { "Switched off to save power" } else { "No temperature reported" },
        });
    }
    for d in &s.disks {
        let l = d.info.letters.join(" ");
        let name = if l.is_empty() { format!("Disk {}", d.index) } else { format!("Disk {} ({l})", d.index) };
        v.push(Card { name, model: d.info.model.clone(), temp: d.temp_c, past: live.disks.get(&d.index).map(|l| &l.temp), without: drives });
    }
    v
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    let on = app.snap.as_ref().is_some_and(|s| s.helper.is_some());
    if let Some((_, pos)) = app.header(ui, sheet, "Sensors", &[(icon::MORE, "", true)]) {
        let f = app.set.fahrenheit;
        app.menu(
            vec![
                Item::new("Show temperatures in Fahrenheit", Action::Fahrenheit(!f)).check(f),
                Item::new("Reset lowest and highest", Action::ResetRanges).icon(icon::RESET),
                Item::new("Show hidden sensors", Action::ShowSensors).when(!app.set.hidden_sensors.is_empty()),
                Item::line(),
                Item::new("CPU and motherboard sensors", Action::Sensors(!app.helper.sensors)).check(app.helper.sensors),
            ],
            pos,
        );
    }
    let area = sheet.from_top(HEADER_H).from_left(2.0);
    let Some(s) = app.snap.clone() else { return super::empty(app, ui, area, "") };
    let t = ui.t;

    let missing = app.sensors_missing();
    let drives = match missing {
        _ if on => "No temperature reported",
        Missing::Off => "Readable with the sensors turned on",
        _ => "",
    };
    let list = cards(&s, &app.live, drives);
    let set = app.set.clone();
    let mut all = collect(&s);
    all.retain(|x| set.hidden_sensors.is_empty() || !set.hidden_sensors.contains(&sensor_key(x)));
    // The fans of the mainboard; those of a graphics card belong to its card.
    let fans: Vec<(&str, f64)> = all.iter().filter(|x| x.unit == Unit::Rpm && x.source == "PawnIO").map(|x| (label(&set, x), x.value)).collect();
    let count = list.len() + !fans.is_empty() as usize;
    let (gap, left) = (10.0, area.x + 15.0);
    let width = area.w - 32.0;
    let cols = ((width + gap) / 204.0).floor().max(1.0).min(count as f32) as usize;
    let cw = (width - gap * (cols - 1) as f32) / cols as f32;
    let ch = 112.0;
    let place = |i: usize| rect(left + (i % cols) as f32 * (cw + gap), area.y + 14.0 + (i / cols) as f32 * (ch + gap), cw, ch);
    let f = app.set.fahrenheit;
    let mut turn_on = None;
    if !fans.is_empty() {
        let r = place(list.len());
        let text = fans.iter().map(|(n, v)| format!("{n} {} RPM", fmt::grouped(*v, 0))).collect::<Vec<_>>();
        ui.hit(sub(id("temp-card"), 99), r, Role::Text, &format!("Fans {}", text.join(", ")));
        ui.card(r);
        ui.c.text("Fans", rect(r.x + 14.0, r.y + 9.0, r.w - 28.0, 18.0), BODY_SEMI, t.text, Align::Left);
        for (i, (n, v)) in fans.iter().take(4).enumerate() {
            let line = rect(r.x + 14.0, r.y + 31.0 + i as f32 * 18.0, r.w - 28.0, 17.0);
            let speed = format!("{} RPM", fmt::grouped(*v, 0));
            let w = ui.c.text_width(&speed, CAPTION) + 8.0;
            ui.c.text(n, line.less_right(w), CAPTION, t.text2, Align::Left);
            ui.c.text(&speed, line, CAPTION, if *v > 0.0 { t.text } else { t.caution }, Align::Right);
        }
    }
    for (i, Card { name, model, temp, past: ring, without }) in list.iter().enumerate() {
        let r = place(i);
        let label = temp.map(|v| fmt::temp(v, f)).unwrap_or_else(|| "no reading".into());
        ui.hit(sub(id("temp-card"), i as u64), r, Role::Text, &format!("{name} {label}"));
        ui.card(r);
        ui.c.text(name, rect(r.x + 14.0, r.y + 9.0, r.w - 28.0, 18.0), BODY_SEMI, t.text, Align::Left);
        ui.c.text(model, rect(r.x + 14.0, r.y + 28.0, r.w - 28.0, 16.0), CAPTION, t.text2, Align::Left);
        match temp {
            Some(v) => {
                let c = match v {
                    v if *v >= 90.0 => t.critical,
                    v if *v >= 80.0 => t.caution,
                    _ => t.text,
                };
                ui.c.text(&fmt::temp(*v, f), rect(r.x + 14.0, r.y + 50.0, 110.0, 34.0), TITLE, c, Align::Left);
                if let Some((lo, hi)) = ring.and_then(|r| r.min_max()) {
                    let range = format!("{} to {}", fmt::temp(lo, f), fmt::temp(hi, f));
                    ui.c.text(&range, rect(r.x + 14.0, r.y + 86.0, 130.0, 16.0), CAPTION, t.text2, Align::Left);
                    spark(ui, rect(r.x + 128.0, r.y + 52.0, (r.w - 142.0).max(0.0), 46.0), ring.unwrap_or(&Ring::default()), lo, hi);
                }
            }
            None if i == 0 && !on => {
                let (text, button) = match missing {
                    Missing::Off => ("Needs administrator rights", Some(("Turn on", Action::Sensors(true)))),
                    Missing::Starting => ("Starting the sensors", None),
                    Missing::Stopped => ("The sensor helper is not running", Some(("Start", Action::StartSensors))),
                };
                ui.c.text(text, rect(r.x + 14.0, r.y + 50.0, r.w - 28.0, 18.0), CAPTION, t.text2, Align::Left);
                if let Some((label, action)) = button {
                    if ui.button(id("sensors-on"), rect(r.x + 14.0, r.y + 72.0, 96.0, 28.0), label, true, true) {
                        turn_on = Some(action);
                    }
                }
            }
            None => ui.c.text(without, rect(r.x + 14.0, r.y + 54.0, r.w - 28.0, 18.0), CAPTION, t.text2, Align::Left),
        }
    }
    let used = 14.0 + count.div_ceil(cols) as f32 * (ch + gap) + 4.0;
    drop(list);
    if let Some(a) = turn_on {
        app.act(a);
    }

    let mut area = area.from_top(used);
    if let Some(h) = &s.helper {
        for n in h.notes.iter().take(3) {
            ui.c.text(n, rect(left, area.y, width, 18.0), CAPTION, t.text2, Align::Left);
            area = area.from_top(20.0);
        }
    }
    let search = app.search.clone();
    let mut rows = Vec::new();
    let mut lines = Vec::new();
    let mut device = "";
    for x in all.iter().filter(|x| matches(&search, &[&x.device, label(&set, x), x.unit.title()])) {
        if &*x.device != device {
            device = &x.device;
            rows.push(Row { id: sub(id("sensor-device"), id(device)), group: true, depth: 0, expand: None });
            lines.push(Line::Device(device));
        }
        rows.push(Row { id: id(&sensor_key(x)), group: false, depth: 0, expand: None });
        lines.push(Line::Reading(x));
    }
    let src = List { rows: lines, live: &app.live, set: &set };
    let table = Table { id: id("sensors"), cols: COLS, style: Style::Tiles, multi: false, header_h: 30.0 };
    // Devices keep their order, so sorting is not offered here.
    app.sensors.view.cfg.sort = Some((String::new(), false));
    let out = table.show(ui, area, &mut app.sensors.view, &rows, &src);
    app.sensors.view.cfg.sort = Some((String::new(), false));
    if rows.is_empty() {
        super::empty(app, ui, area, "No sensors");
    }
    if let Some((r, pos)) = out.menu {
        if let Some(x) = all.iter().find(|x| id(&sensor_key(x)) == r) {
            let key = sensor_key(x);
            app.menu(
                vec![
                    Item::new("Rename", Action::AskRename(key.clone(), x.name.to_string())).icon(icon::RENAME),
                    Item::new("Hide", Action::HideSensor(key)).icon(icon::HIDE),
                    Item::line(),
                    Item::new("Copy", Action::CopyText(format!("{}\t{}", label(&set, x), show_value(x.value, x.unit, &set)))).icon(icon::COPY),
                ],
                pos,
            );
        }
    }
}

/// Small graph without a frame, scaled to its own range.
fn spark(ui: &mut Ui, r: Rect, ring: &Ring, lo: f64, hi: f64) {
    if r.w < 20.0 {
        return;
    }
    let (lo, hi) = if hi - lo < 6.0 { ((lo + hi) / 2.0 - 3.0, (lo + hi) / 2.0 + 3.0) } else { (lo, hi) };
    let v = ring.values();
    let step = r.w / (crate::live::POINTS - 1) as f32;
    let pts: Vec<(f32, f32)> = v
        .iter()
        .enumerate()
        .filter(|(_, x)| x.is_finite())
        .map(|(i, x)| (r.right() - (v.len() - 1 - i) as f32 * step, r.bottom() - ((x - lo) / (hi - lo)) as f32 * r.h))
        .collect();
    let c = ui.t.res(Res::Temp);
    ui.c.plot(&pts, r.bottom(), c, 1.4, Some(c.alpha(0.16)), false);
}
