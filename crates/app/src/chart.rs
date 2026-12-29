//! Task Manager's graphs, with a readout under the pointer.

use crate::gfx::{rect, Align, Color, Rect};
use crate::live::{Ring, POINTS};
use crate::theme::*;
use crate::ui::{Id, Role, Ui};

pub struct Line<'a> {
    pub data: &'a Ring,
    pub color: Color,
    pub fill: bool,
    pub dashed: bool,
    /// Shown in the readout; empty hides the line there.
    pub name: &'a str,
}

pub struct Chart<'a> {
    pub lines: Vec<Line<'a>>,
    pub max: f64,
    pub edge: Color,
    pub rows: u32,
    pub cols: u32,
    pub ticks: u64,
    /// Seconds between points, for the readout.
    pub step_s: f64,
    pub value: &'a dyn Fn(f64) -> String,
}

impl Chart<'_> {
    pub fn show(&self, ui: &mut Ui, id: Id, r: Rect, name: &str) {
        let r = rect(ui.c.snap(r.x), ui.c.snap(r.y), ui.c.snap(r.w), ui.c.snap(r.h));
        let resp = ui.hit(id, r, Role::Text, name);
        let grid = self.edge.alpha(if ui.t.dark { 0.17 } else { 0.22 });
        for i in 1..self.rows {
            ui.c.hline(r.x, r.y + r.h * i as f32 / self.rows as f32, r.w, grid);
        }
        let step = r.w / (POINTS - 1) as f32;
        // Vertical lines travel with the data.
        if let Some(every) = (POINTS as u32 - 1).checked_div(self.cols) {
            for i in 0..POINTS as u32 {
                let from_right = i as u64;
                if (from_right + self.ticks).is_multiple_of(every.max(1) as u64) {
                    let x = r.right() - i as f32 * step;
                    if x > r.x + 1.0 && x < r.right() - 1.0 {
                        ui.c.vline(x, r.y, r.h, grid);
                    }
                }
            }
        }
        ui.clip(r, |ui| {
            for l in &self.lines {
                let v = l.data.values();
                let mut run: Vec<(f32, f32)> = Vec::with_capacity(v.len());
                for (i, x) in v.iter().enumerate() {
                    if x.is_finite() {
                        let px = r.right() - (v.len() - 1 - i) as f32 * step;
                        let py = r.bottom() - (x / self.max).clamp(0.0, 1.0) as f32 * (r.h - 1.0);
                        run.push((px, py));
                    } else if !run.is_empty() {
                        self.stroke(ui, &run, r, l);
                        run.clear();
                    }
                }
                self.stroke(ui, &run, r, l);
            }
        });
        ui.c.frame(r, self.edge.alpha(0.85));
        if resp.hover {
            self.readout(ui, r, step);
        }
    }

    fn stroke(&self, ui: &Ui, run: &[(f32, f32)], r: Rect, l: &Line) {
        let fill = l.fill.then(|| l.color.alpha(if ui.t.dark { 0.20 } else { 0.14 }));
        ui.c.plot(run, r.bottom(), l.color, 1.2, fill, l.dashed);
    }

    fn readout(&self, ui: &mut Ui, r: Rect, step: f32) {
        let back = ((r.right() - ui.mouse.0) / step).round().max(0.0) as usize;
        let x = r.right() - back as f32 * step;
        let mut rows: Vec<(Color, String)> = Vec::new();
        for l in self.lines.iter().filter(|l| !l.name.is_empty()) {
            let v = l.data.values();
            let Some(val) = v.len().checked_sub(back + 1).map(|i| v[i]).filter(|v| v.is_finite()) else { continue };
            let y = r.bottom() - (val / self.max).clamp(0.0, 1.0) as f32 * (r.h - 1.0);
            ui.c.circle(x, y, 3.5, ui.t.content);
            ui.c.circle(x, y, 2.5, l.color);
            rows.push((l.color, format!("{}  {}", l.name, (self.value)(val))));
        }
        if rows.is_empty() {
            return;
        }
        ui.c.vline(x, r.y, r.h, ui.t.text.alpha(0.35));
        let ago = back as f64 * self.step_s;
        let when = if back == 0 { "Now".to_string() } else { format!("{ago:.0} seconds ago") };
        let w = rows.iter().map(|r| ui.c.text_width(&r.1, CAPTION) + 16.0).fold(ui.c.text_width(&when, CAPTION), f32::max) + 20.0;
        let h = 26.0 + rows.len() as f32 * 18.0;
        let bounds = ui.c.bounds();
        let bx = if x + 12.0 + w > bounds.right() - 4.0 { x - 12.0 - w } else { x + 12.0 };
        let b = rect(bx, (ui.mouse.1 - h / 2.0).clamp(r.y + 2.0, (r.bottom() - h - 2.0).max(r.y + 2.0)), w, h);
        ui.c.fill_round(b, 4.0, ui.t.menu);
        ui.c.stroke_round(b, 4.0, ui.t.menu_edge, ui.c.hair());
        ui.c.text(&when, rect(b.x + 10.0, b.y + 4.0, w, 18.0), CAPTION, ui.t.text2, Align::Left);
        for (i, (c, s)) in rows.iter().enumerate() {
            let y = b.y + 22.0 + i as f32 * 18.0;
            ui.c.fill_round(rect(b.x + 10.0, y + 4.0, 3.0, 10.0), 1.5, *c);
            ui.c.text(s, rect(b.x + 20.0, y, w, 18.0), CAPTION, ui.t.text, Align::Left);
        }
    }
}
