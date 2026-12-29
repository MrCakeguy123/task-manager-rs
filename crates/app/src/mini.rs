//! The small view: a few figures in a corner of the screen, above other windows.

use taskmgr_core::system::Snapshot;

use crate::fmt;
use crate::gfx::{font, rect, Align, Canvas, Color, Face, Font};
use crate::settings::{MiniRow, Settings};
use crate::theme::{Res, Theme};

const NAME: Font = font(Face::BodySemi, 12.0);
const VALUE: Font = font(Face::BodySemi, 13.0);
const ROW_H: f32 = 21.0;
const PAD: f32 = 9.0;
const WIDTH: f32 = 236.0;
/// Right edges of the columns, so that figures stay in place while they change.
const EDGES: [f32; 3] = [96.0, 164.0, WIDTH - PAD - 1.0];

pub struct Row {
    name: &'static str,
    color: Res,
    /// Load, a second figure, and the temperature.
    cells: [String; 3],
    hot: bool,
}

pub fn rows(s: &Snapshot, set: &Settings) -> Vec<Row> {
    let temp = |t: Option<f64>| t.map(|t| fmt::temp(t, set.fahrenheit)).unwrap_or_default();
    let is_hot = |t: Option<f64>| t.is_some_and(|t| t >= 90.0);
    let mut out = Vec::new();
    for r in MiniRow::ALL.into_iter().filter(|r| set.mini.rows.contains(r)) {
        match r {
            MiniRow::Cpu => out.push(Row { name: "CPU", color: Res::Cpu, cells: [fmt::pct_head(s.cpu.load), fmt::ghz(s.cpu.mhz), temp(s.cpu_temp())], hot: is_hot(s.cpu_temp()) }),
            MiniRow::Gpu => {
                // The card with the most memory of its own is the one that games use.
                if let Some(g) = s.gpus.iter().filter(|g| !g.asleep).max_by_key(|g| g.info.dedicated_total) {
                    let second = g.power_w.map(|w| format!("{w:.0} W")).unwrap_or_default();
                    out.push(Row { name: "GPU", color: Res::Gpu, cells: [fmt::pct_head(g.load), second, temp(g.temp_c)], hot: is_hot(g.temp_c) });
                }
            }
            MiniRow::Memory => out.push(Row { name: "RAM", color: Res::Memory, cells: [fmt::pct0(s.mem.used_percent()), String::new(), fmt::gb(s.mem.in_use)], hot: false }),
            MiniRow::Disk => out.push(Row { name: "Disk", color: Res::Disk, cells: [fmt::pct_head(s.disk_active()), String::new(), fmt::rate(s.disk_read() + s.disk_write())], hot: false }),
            MiniRow::Network => out.push(Row { name: "Net", color: Res::Network, cells: [String::new(), String::new(), fmt::bits(s.net_bps(), set.net_bytes)], hot: false }),
            MiniRow::Battery => {
                if let Some(b) = s.batteries.first() {
                    let left = b.seconds.map(short_time).unwrap_or_default();
                    out.push(Row { name: "Battery", color: Res::Battery, cells: [String::new(), fmt::pct0(b.percent), left], hot: false });
                }
            }
        }
    }
    out
}

/// "2 h 05 min"
pub fn short_time(s: u64) -> String {
    let m = s / 60;
    if m >= 60 { format!("{} h {:02} min", m / 60, m % 60) } else { format!("{m} min") }
}

pub fn size(rows: usize) -> (f32, f32) {
    (WIDTH, rows.max(1) as f32 * ROW_H + PAD * 2.0 - 4.0)
}

pub fn draw(c: &Canvas, t: &Theme, rows: &[Row], opacity: f32) {
    let b = c.bounds();
    c.set_opaque(false);
    c.fill_round(b, 8.0, crate::gfx::rgb(0x161616).alpha(opacity));
    if opacity > 0.0 {
        c.stroke_round(b, 8.0, t.menu_edge, c.hair());
    }
    // Without a background, a soft copy below keeps the text readable on bright pictures.
    let put = |s: &str, r: crate::gfx::Rect, f: Font, ink: Color, a: Align| {
        if opacity < 0.6 {
            c.text(s, rect(r.x + 1.0, r.y + 1.0, r.w, r.h), f, crate::gfx::rgb(0).alpha(0.8), a);
        }
        c.text(s, r, f, ink, a);
    };
    if rows.is_empty() {
        put("Right-click to choose figures", rect(PAD, 0.0, b.w - PAD, b.h), NAME, t.text2, Align::Left);
    }
    for (i, r) in rows.iter().enumerate() {
        let y = PAD - 2.0 + i as f32 * ROW_H;
        put(r.name, rect(PAD + 2.0, y, 56.0, ROW_H), NAME, t.res(r.color).mix(t.text, 0.25), Align::Left);
        for (k, v) in r.cells.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
            let ink = if k == 2 && r.hot { t.critical } else { t.text };
            put(v, rect(0.0, y, EDGES[k], ROW_H), VALUE, ink, Align::Right);
        }
    }
    c.set_opaque(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chosen_figures_that_exist_are_shown() {
        let mut set = Settings::default();
        set.mini.rows = MiniRow::ALL.to_vec();
        // No graphics card and no battery in an empty reading.
        let names: Vec<_> = rows(&Snapshot::default(), &set).iter().map(|r| r.name).collect();
        assert_eq!(names, ["CPU", "RAM", "Disk", "Net"]);
        set.mini.rows = vec![MiniRow::Memory];
        assert_eq!(rows(&Snapshot::default(), &set).len(), 1);
    }

    #[test]
    fn times_are_short() {
        assert_eq!((short_time(7500).as_str(), short_time(300).as_str()), ("2 h 05 min", "5 min"));
    }
}
