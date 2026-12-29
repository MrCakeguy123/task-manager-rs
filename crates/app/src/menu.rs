//! Context menus: layout and drawing, independent of the window that shows them.

use crate::app::Item;
use crate::gfx::{rect, Align, Canvas, Rect};
use crate::theme::*;

const ROW: f32 = 30.0;
const LINE: f32 = 7.0;
const PAD: f32 = 4.0;

/// One open list; submenus open further lists next to it.
#[derive(Clone, Debug, Default)]
pub struct Panel {
    pub items: Vec<Item>,
    pub hover: Option<usize>,
    pub size: (f32, f32),
    lead: f32,
}

impl Panel {
    pub fn new(c: &Canvas, items: Vec<Item>, min_width: f32) -> Self {
        // Reserve the icon column only when something uses it.
        let lead = if items.iter().any(|i| i.icon.is_some() || i.checked.is_some()) { 40.0 } else { 12.0 };
        let mut w: f32 = 120.0f32.max(min_width);
        for i in &items {
            let keys = if i.keys.is_empty() { 0.0 } else { 24.0 + c.text_width(i.keys, CAPTION) };
            let arrow = if i.sub.is_empty() { 0.0 } else { 24.0 };
            w = w.max(lead + c.text_width(&i.label, BODY) + keys + arrow + 24.0);
        }
        let h: f32 = items.iter().map(|i| if i.separator { LINE } else { ROW }).sum::<f32>() + PAD * 2.0;
        Self { items, hover: None, size: (w.ceil(), h), lead }
    }

    pub fn row(&self, n: usize) -> Rect {
        let y: f32 = self.items[..n].iter().map(|i| if i.separator { LINE } else { ROW }).sum();
        rect(0.0, PAD + y, self.size.0, if self.items[n].separator { LINE } else { ROW })
    }

    pub fn at(&self, p: (f32, f32)) -> Option<usize> {
        (0..self.items.len()).find(|&i| !self.items[i].separator && self.row(i).contains(p))
    }

    /// Next choosable entry, wrapping around.
    pub fn step(&self, d: isize) -> Option<usize> {
        let n = self.items.len() as isize;
        let mut i = self.hover.map(|h| h as isize).unwrap_or(if d > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + d).rem_euclid(n);
            if !self.items[i as usize].separator && self.items[i as usize].enabled {
                return Some(i as usize);
            }
        }
        None
    }

    pub fn draw(&self, c: &Canvas, t: &Theme, at: (f32, f32), solid: bool) {
        let b = rect(at.0, at.1, self.size.0, self.size.1);
        if solid {
            c.fill_round(rect(b.x - 1.0, b.y + 3.0, b.w + 2.0, b.h), 9.0, crate::gfx::rgb(0).alpha(0.25));
            c.fill_round(b, 8.0, t.menu);
            c.stroke_round(b, 8.0, t.menu_edge, c.hair());
        }
        for (n, i) in self.items.iter().enumerate() {
            let r = self.row(n);
            let r = rect(b.x + r.x, b.y + r.y, r.w, r.h);
            if i.separator {
                c.hline(b.x, r.cy(), b.w, t.menu_edge.alpha(0.6));
                continue;
            }
            let on = self.hover == Some(n) && i.enabled;
            if on {
                c.fill_round(r.inset(4.0, 1.0), 4.0, t.hover);
            }
            let color = if i.enabled { t.text } else { t.disabled };
            let mark = rect(r.x + 13.0, r.y, 16.0, r.h);
            match (i.checked, i.radio, i.icon) {
                (Some(true), true, _) => c.circle(mark.cx(), mark.cy(), 2.5, color),
                (Some(true), false, _) => c.glyph(icon::CHECK, mark, 12.0, color),
                (_, _, Some(g)) => c.glyph(g, mark, 14.0, color),
                _ => {}
            }
            c.text(&i.label, rect(r.x + self.lead, r.y, r.w - self.lead - 8.0, r.h), BODY, color, Align::Left);
            if !i.sub.is_empty() {
                c.glyph(icon::RIGHT, rect(r.right() - 28.0, r.y, 16.0, r.h), 10.0, t.text2);
            } else if !i.keys.is_empty() {
                c.text(i.keys, r.less_right(14.0), CAPTION, t.text2, Align::Right);
            }
        }
    }
}
