//! The battery's page: a battery that fills like a glass, gauges beside it and its power below.

use std::time::Instant;

use taskmgr_core::battery::BatterySample;
use taskmgr_core::system::Snapshot;

use super::performance::{chart, context, graph, heading, more_menu};
use crate::app::App;
use crate::chart::Line;
use crate::fmt;
use crate::gfx::{font, rect, rgb, Align, Color, Face, Font, Rect};
use crate::mini::short_time;
use crate::theme::*;
use crate::ui::{id, sub, Role, Ui};

const HUGE: Font = font(Face::BodySemi, 76.0);
const SIGN: Font = font(Face::BodySemi, 32.0);
const GAUGE: Font = font(Face::BodySemi, 20.0);

/// When the page was opened and last drawn, for the movement of the liquid.
#[derive(Default)]
pub struct State {
    opened: Option<Instant>,
    drawn: Option<Instant>,
}

impl State {
    /// Seconds since the page was opened.
    fn age(&mut self) -> f32 {
        let now = Instant::now();
        if self.drawn.is_none_or(|t| now.duration_since(t).as_secs_f32() > 3.0) {
            self.opened = Some(now);
        }
        self.drawn = Some(now);
        now.duration_since(self.opened.unwrap_or(now)).as_secs_f32()
    }
}

pub fn name(s: &Snapshot, b: &BatterySample) -> String {
    let what = if b.info.ups { "Backup battery" } else { "Battery" };
    if s.batteries.len() > 1 { format!("{what} {}", b.index) } else { what.into() }
}

/// Light and deep shade of the liquid.
fn shades(b: &BatterySample) -> (Color, Color) {
    match b.percent {
        _ if b.charging => (rgb(0x4DF0C0), rgb(0x0B8F8A)),
        p if p < 10.0 => (rgb(0xFF7B72), rgb(0xB3202B)),
        p if p < 25.0 => (rgb(0xFFCB52), rgb(0xD9600B)),
        _ => (rgb(0x5DEB9B), rgb(0x0E8A5F)),
    }
}

pub fn show(app: &mut App, ui: &mut Ui, r: Rect, s: &Snapshot, index: u32) {
    let Some(b) = s.batteries.iter().find(|b| b.index == index) else { return };
    let i = &b.info;
    let maker = [&i.maker, &i.name].into_iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let body = heading(ui, r, &name(s, b), &maker);
    let t = ui.t;
    let (light, deep) = shades(b);
    let ink = if t.dark { light } else { deep };

    let facts_h = 52.0;
    let graph_h = if body.h > 440.0 { (body.h * 0.31).clamp(110.0, 260.0) } else { 0.0 };
    let top = rect(body.x, body.y + 4.0, body.w, (body.h - graph_h - facts_h - 18.0).clamp(120.0, 340.0));

    let still = !ui.m.motion;
    let age = if still { 60.0 } else { app.performance.battery.age() };
    // While charging the liquid keeps moving. On battery it settles, because drawing costs power too.
    let calm = if b.charging { 1.0 } else { (1.0 - age / 4.0).clamp(0.0, 1.0) };
    if !still && app.focused && (b.charging || age < 4.0) {
        ui.m.animating = true;
    }
    let rise = 1.0 - (1.0 - (age / 1.1).min(1.0)).powi(3);
    let bw = (top.h * 0.54).min(body.w * 0.3);
    let shell = rect(top.x + 6.0, top.y + 13.0, bw, top.h - 15.0);
    vessel(ui, shell, b.percent as f32 / 100.0 * rise, (light, deep), age, 0.35 + 0.65 * calm, b.charging);
    ui.hit(id("battery-vessel"), shell, Role::Text, &format!("{:.0}% {}", b.percent, b.state()));

    // The figure, with the state and the time beside it.
    let x = shell.right() + 34.0;
    let w = top.right() - x;
    let number = format!("{:.0}", b.percent);
    let nw = ui.c.text_width(&number, HUGE);
    ui.c.text(&number, rect(x - 3.0, top.y - 2.0, nw + 12.0, 88.0), HUGE, t.text, Align::Left);
    ui.c.text("%", rect(x + nw + 3.0, top.y + 26.0, 44.0, 44.0), SIGN, ink, Align::Left);
    let sx = x + nw + 58.0;
    if top.right() - sx > 110.0 {
        let state = b.state();
        let sw = (ui.c.text_width(state, BODY_SEMI) + 40.0).min(top.right() - sx);
        let pill = rect(sx, top.y + 14.0, sw, 28.0);
        ui.c.fill_round(pill, 14.0, ink.alpha(0.16));
        let sign = if b.charging { icon::BOLT } else if b.discharging { icon::BATTERY } else { icon::PLUG };
        ui.c.glyph(sign, rect(pill.x + 9.0, pill.y, 16.0, 28.0), 14.0, ink);
        ui.c.text(state, rect(pill.x + 30.0, pill.y, sw - 34.0, 28.0), BODY_SEMI, ink, Align::Left);
        let line = match b.seconds {
            Some(s) if b.charging => format!("{} until full", short_time(s)),
            Some(s) => format!("{} left", short_time(s)),
            None if b.discharging || b.charging => "Working out the time".into(),
            None => String::new(),
        };
        ui.c.text(&line, rect(sx + 2.0, top.y + 48.0, top.right() - sx, 26.0), SUBTITLE, t.text, Align::Left);
    }

    // Three gauges.
    let gauges_y = top.y + 96.0;
    let gh = top.bottom() - gauges_y;
    if gh > 84.0 {
        let gap = 10.0;
        let gw = (w - gap * 2.0) / 3.0;
        let watts = b.rate_w.map(f64::abs);
        let scale = [15.0, 30.0, 65.0, 100.0, 240.0].into_iter().find(|m| watts.unwrap_or(0.0) <= *m).unwrap_or(500.0);
        let wh = |v: Option<u32>| v.map(|v| v as f64 / 1000.0);
        let warm = t.res(Res::Temp);
        let left = wh(b.remaining_mwh);
        let healthy = match i.health() {
            Some(h) if h < 60.0 => t.critical,
            Some(h) if h < 80.0 => warm,
            _ => t.res(Res::Battery),
        };
        let list = [
            ("Health", i.health().map(|h| (format!("{h:.0}%"), h / 100.0)), healthy),
            (if b.charging { "Charging with" } else { "Using" }, watts.map(|v| (format!("{v:.1} W"), v / scale)), warm),
            ("Energy", left.map(|v| (format!("{v:.1} Wh"), v / wh(i.full_mwh).unwrap_or(v).max(0.1))), t.res(Res::Cpu)),
        ];
        for (k, (label, value, c)) in list.into_iter().enumerate() {
            let card = rect(x + k as f32 * (gw + gap), gauges_y, gw, gh);
            let shown = value.as_ref().map(|v| v.0.clone()).unwrap_or_else(|| "–".into());
            ui.hit(sub(id("battery-gauge"), k as u64), card, Role::Text, &format!("{label} {shown}"));
            ui.card(card);
            let share = ui.ease(sub(id("battery-share"), k as u64), value.map(|v| v.1 as f32).unwrap_or(0.0).clamp(0.0, 1.0), 500.0) * rise;
            gauge(ui, card, label, &shown, share, c);
        }
    }

    // What it takes or gives, over the last minute.
    let mut y = top.bottom() + 12.0;
    if graph_h > 0.0 {
        let empty = Default::default();
        let live = app.live.batteries.get(&index).unwrap_or(&empty);
        let max = [5.0, 10.0, 20.0, 50.0, 100.0, 200.0].into_iter().find(|m| live.power.max() <= *m).unwrap_or(500.0);
        let watt = |v: f64| format!("{v:.1} W");
        let c = t.res(Res::Temp);
        let mut ch = chart(app, vec![Line { data: &live.power, color: c, fill: true, dashed: false, name: "Power" }], max, c, &watt);
        ch.rows = 4;
        let title = if b.charging { "Power into the battery" } else { "Power from the battery" };
        graph(ui, rect(body.x, y, body.w, graph_h), id("battery-power"), &ch, title, &format!("{max:.0} W"), app.set.speed.span(), "0");
        y += graph_h + 6.0;
    }

    let energy = |v: u32| format!("{:.1} Wh", v as f64 / 1000.0);
    let mut facts: Vec<(&str, String)> = Vec::new();
    facts.extend(i.full_mwh.map(|v| ("Full charge", energy(v))));
    facts.extend(i.design_mwh.map(|v| ("When new", energy(v))));
    facts.extend(i.cycles.map(|v| ("Charge cycles", v.to_string())));
    facts.extend(b.voltage_v.map(|v| ("Voltage", format!("{v:.2} V"))));
    facts.extend(b.temp_c.map(|v| ("Temperature", fmt::temp(v, app.set.fahrenheit))));
    if !i.chemistry.is_empty() {
        facts.push(("Type", i.chemistry.clone()));
    }
    let step = body.w / facts.len().max(1) as f32;
    for (k, (label, value)) in facts.iter().enumerate() {
        let fx = body.x + k as f32 * step;
        ui.c.text(label, rect(fx, y, step - 6.0, 17.0), LIST, t.label, Align::Left);
        ui.c.text(value, rect(fx, y + 17.0, step - 6.0, 22.0), font(Face::BodySemi, 15.0), t.text, Align::Left);
    }
    let menu = more_menu(app);
    context(app, ui, body, menu);
}

/// A battery standing up, filled to `level`. `time` moves the waves and `swing` is their size.
fn vessel(ui: &mut Ui, r: Rect, level: f32, (light, deep): (Color, Color), time: f32, swing: f32, charging: bool) {
    let c = &ui.c;
    let edge = if ui.t.dark { rgb(0xFFFFFF) } else { rgb(0x000000) };
    c.glow((r.cx(), r.cy() + r.h * 0.12), r.w * 0.78, light.alpha(if ui.t.dark { 0.20 } else { 0.16 }));
    let radius = (r.w * 0.17).min(28.0);
    let cap_w = r.w * 0.36;
    c.fill_round(rect(r.cx() - cap_w / 2.0, r.y - 12.0, cap_w, 14.0), 5.0, edge.alpha(0.42));
    c.fill_round(r, radius, ui.t.content);
    c.stroke_round(r, radius, edge.alpha(0.42), 3.0);
    let inner = r.inset(8.0, 8.0);
    let ir = radius - 6.0;
    c.fill_round(inner, ir, edge.alpha(0.05));

    c.clip_round(inner, ir);
    let y0 = inner.bottom() - inner.h * level.clamp(0.0, 1.0);
    // A full or an empty battery has no surface to move.
    let size = 5.0 * swing * (level * 12.0).min(1.0) * ((1.0 - level) * 12.0).min(1.0);
    let wave = |phase: f32, len: f32| -> Vec<(f32, f32)> {
        (0..=36)
            .map(|k| {
                let u = k as f32 / 36.0;
                (inner.x + u * inner.w, y0 + size * ((u * len + phase).sin() + 0.4 * (u * len * 1.9 - phase * 1.3).sin()))
            })
            .collect()
    };
    if level > 0.0 {
        c.gradient_area(&wave(time * 1.6 + 2.2, 5.2), inner.bottom(), light.alpha(0.42), deep.alpha(0.42));
        let front = wave(-time * 2.1, 6.4);
        c.gradient_area(&front, inner.bottom(), light, deep);
        c.plot(&front, inner.bottom(), rgb(0xFFFFFF).alpha(0.55), 1.4, None, false);
        let depth = inner.bottom() - y0;
        for k in 0..if charging { 9 } else { 0 } {
            // Each bubble has its own place, size and speed.
            let f = |m: u32| ((k as u32 * m + 13) % 97) as f32 / 97.0;
            let up = (time * (0.16 + 0.18 * f(31)) + f(57)).fract();
            let x = inner.x + inner.w * (0.12 + 0.76 * f(71)) + 3.0 * (time * 2.0 + k as f32).sin();
            c.circle(x, inner.bottom() - depth * up * 0.94, 1.6 + 2.6 * f(43), rgb(0xFFFFFF).alpha(0.38 * (1.0 - up)));
        }
    }
    // Marks at every quarter, and a reflection along the glass.
    for k in 1..4 {
        let y = inner.bottom() - inner.h * k as f32 / 4.0;
        c.fill(rect(inner.right() - 16.0, y, 16.0, 1.0), edge.alpha(0.28));
    }
    c.fill_round(rect(inner.x + 9.0, inner.y + 14.0, 6.0, inner.h - 28.0), 3.0, rgb(0xFFFFFF).alpha(0.13));
    c.unclip_round();

    if charging {
        let beat = 0.86 + 0.14 * (time * 3.0).sin();
        let h = r.w * 0.52;
        let bolt = |dx: f32, dy: f32| [(0.14, -0.5), (-0.30, 0.08), (-0.03, 0.08), (-0.14, 0.5), (0.30, -0.10), (0.03, -0.10)].map(|(x, y)| (r.cx() + x * h + dx, r.cy() + y * h + dy));
        c.polygon(&bolt(1.5, 2.5), rgb(0).alpha(0.25));
        c.polygon(&bolt(0.0, 0.0), rgb(0xFFFFFF).alpha(beat));
    }
}

/// Three quarters of a ring, filled to `share`, with its value in the middle.
fn gauge(ui: &mut Ui, card: Rect, label: &str, value: &str, share: f32, c: Color) {
    use std::f32::consts::PI;
    let t = ui.t;
    let radius = ((card.h - 38.0) / 1.85).min(card.w / 2.0 - 16.0).min(74.0);
    let width = (radius * 0.15).clamp(5.0, 9.0);
    let (cx, cy) = (card.cx(), card.y + (card.h - 26.0) / 2.0 + radius * 0.14 + 2.0);
    let (from, sweep) = (PI * 0.75, PI * 1.5);
    ui.c.arc((cx, cy), radius, from, from + sweep, width, t.text.alpha(0.09));
    if share > 0.005 {
        let end = from + sweep * share;
        ui.c.arc((cx, cy), radius, from, end, width + 6.0, c.alpha(0.13));
        ui.c.arc((cx, cy), radius, from, end, width, c);
        ui.c.circle(cx + radius * end.cos(), cy + radius * end.sin(), width * 0.24, rgb(0xFFFFFF).alpha(0.9));
    }
    let f = if ui.c.text_width(value, GAUGE) > radius * 1.6 { BODY_SEMI } else { GAUGE };
    ui.c.text(value, rect(card.x, cy - 16.0, card.w, 32.0), f, t.text, Align::Center);
    ui.c.text(label, rect(card.x, card.bottom() - 27.0, card.w, 18.0), CAPTION, t.text2, Align::Center);
}
