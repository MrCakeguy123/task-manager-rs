//! The list control behind every page: columns, sorting, selection, keyboard and heat map cells.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::gfx::{rect, Align, Rect};
use crate::icons::Icon;
use crate::theme::*;
use crate::ui::{sub, Btn, Cursor, Event, Id, Key, Role, Ui};

#[derive(Clone, Copy, Debug)]
pub struct Col {
    pub key: &'static str,
    pub title: &'static str,
    pub width: f32,
    /// Numbers align right and sort from high to low first.
    pub number: bool,
    pub heat: bool,
    /// Shown unless the user changes it.
    pub on: bool,
}

pub const fn text_col(key: &'static str, title: &'static str, width: f32, on: bool) -> Col {
    Col { key, title, width, number: false, heat: false, on }
}
pub const fn num_col(key: &'static str, title: &'static str, width: f32, on: bool) -> Col {
    Col { key, title, width, number: true, heat: false, on }
}
pub const fn heat_col(key: &'static str, title: &'static str, width: f32, on: bool) -> Col {
    Col { key, title, width, number: true, heat: true, on }
}

/// The part of a table the user can change, saved with the settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableCfg {
    pub widths: BTreeMap<String, f32>,
    pub shown: Option<Vec<String>>,
    /// Column and whether it sorts from high to low.
    pub sort: Option<(String, bool)>,
}

impl TableCfg {
    pub fn columns<'a>(&self, all: &'a [Col]) -> Vec<&'a Col> {
        match &self.shown {
            Some(list) => {
                let mut v: Vec<&Col> = list.iter().filter_map(|k| all.iter().find(|c| c.key == k)).collect();
                // The first column carries icons and expanders, so it always leads.
                v.retain(|c| c.key != all[0].key);
                v.insert(0, &all[0]);
                v
            }
            None => all.iter().filter(|c| c.on).collect(),
        }
    }
    pub fn is_shown(&self, all: &[Col], key: &str) -> bool {
        self.columns(all).iter().any(|c| c.key == key)
    }
    pub fn toggle(&mut self, all: &[Col], key: &str) {
        let mut v: Vec<String> = self.columns(all).iter().map(|c| c.key.to_string()).collect();
        if let Some(i) = v.iter().position(|k| k == key) {
            v.remove(i);
        } else {
            // Insert at its usual place.
            let rank = |k: &str| all.iter().position(|c| c.key == k).unwrap_or(usize::MAX);
            let i = v.iter().position(|k| rank(k) > rank(key)).unwrap_or(v.len());
            v.insert(i, key.to_string());
        }
        self.shown = Some(v);
    }
    pub fn width(&self, c: &Col) -> f32 {
        self.widths.get(c.key).copied().unwrap_or(c.width).clamp(40.0, 1600.0)
    }
}

#[derive(Default)]
pub struct View {
    pub cfg: TableCfg,
    pub sel: Vec<u64>,
    pub cursor: Option<u64>,
    anchor: Option<u64>,
    typed: Option<(String, Instant)>,
    /// Scroll the cursor row into view on the next pass.
    pub reveal: bool,
}

impl View {
    pub fn sorted(cfg: TableCfg, key: &str, desc: bool) -> Self {
        let mut v = Self { cfg, ..Default::default() };
        v.cfg.sort.get_or_insert((key.to_string(), desc));
        v
    }
    pub fn sort(&self) -> (&str, bool) {
        self.cfg.sort.as_ref().map(|s| (s.0.as_str(), s.1)).unwrap_or(("name", false))
    }
    pub fn select(&mut self, id: u64) {
        self.sel = vec![id];
        self.cursor = Some(id);
        self.anchor = Some(id);
        self.reveal = true;
    }
    pub fn clear(&mut self) {
        self.sel.clear();
        self.cursor = None;
        self.anchor = None;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub id: u64,
    pub group: bool,
    pub depth: u8,
    /// `Some(open)` when the row can be expanded.
    pub expand: Option<bool>,
}

pub trait Source {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str>;
    /// Heat map step, 0 to 4.
    fn heat(&self, _row: usize, _col: &str) -> usize {
        0
    }
    fn icon(&self, _row: usize) -> Option<Icon> {
        None
    }
    /// Draws a cell its own way. False means plain text.
    fn paint(&self, _ui: &mut Ui, _row: usize, _col: &str, _r: Rect) -> bool {
        false
    }
    /// Large figure in the column header.
    fn total(&self, _col: &str) -> Option<String> {
        None
    }
    fn contended(&self, _col: &str) -> bool {
        false
    }
    fn dim(&self, _row: usize) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    /// Processes, Startup apps, Users, App history: 28 px rows and tall headers.
    Tiles,
    /// Details and Services: dense rows.
    Dense,
}

#[derive(Default, Debug)]
pub struct Out {
    pub activated: Option<u64>,
    pub menu: Option<(u64, (f32, f32))>,
    pub head_menu: Option<(f32, f32)>,
    pub toggled: Option<u64>,
    pub changed: bool,
    pub delete: bool,
}

pub struct Table<'a> {
    pub id: Id,
    pub cols: &'a [Col],
    pub style: Style,
    pub multi: bool,
    pub header_h: f32,
}

impl Table<'_> {
    pub fn row_h(&self) -> f32 {
        if self.style == Style::Tiles { 28.0 } else { 24.0 }
    }
    fn height(&self, r: &Row) -> f32 {
        if r.group { 38.0 } else { self.row_h() }
    }

    pub fn show(&self, ui: &mut Ui, area: Rect, view: &mut View, rows: &[Row], src: &dyn Source) -> Out {
        let mut out = Out::default();
        let cols = view.cfg.columns(self.cols);
        let body = area.from_top(self.header_h + 1.0);
        let mut tops = Vec::with_capacity(rows.len() + 1);
        let mut y = 0.0;
        for r in rows {
            tops.push(y);
            y += self.height(r);
        }
        tops.push(y);
        let content_h = y + 6.0;

        // Horizontal scrolling keeps the first column in place.
        let widths: Vec<f32> = cols.iter().map(|c| view.cfg.width(c)).collect();
        let total: f32 = widths.iter().sum();
        let hid = sub(self.id, 5);
        let over = area.contains(ui.mouse);
        let hx = {
            let (ev, shift) = (ui.ev, ui.mods.shift);
            let s = ui.m.scroll(hid);
            s.max = (total - area.w).max(0.0);
            match ev {
                Event::HWheel(d) if over => s.jump(s.target + d),
                Event::Wheel(d) if over && shift => s.jump(s.target - d),
                _ => s.jump(s.target),
            }
            s.pos
        };
        if ui.mods.shift && matches!(ui.ev, Event::Wheel(_)) {
            ui.ev = Event::Move;
        }

        self.keys(ui, body, view, rows, src, &tops, &mut out);
        if std::mem::take(&mut view.reveal) {
            if let Some(i) = view.cursor.and_then(|c| rows.iter().position(|r| r.id == c)) {
                let s = ui.m.scroll(self.id);
                s.max = (content_h - body.h).max(0.0);
                let (t, b) = (tops[i], tops[i + 1]);
                if t < s.target {
                    s.jump(t);
                } else if b > s.target + body.h {
                    s.jump(b - body.h);
                }
            }
        }
        let sy = ui.scroll(self.id, body, content_h);

        let mut xs = Vec::with_capacity(cols.len());
        let mut x = area.x;
        for (i, w) in widths.iter().enumerate() {
            xs.push(if i == 0 { x } else { x - hx });
            x += w;
        }
        let first_right = area.x + widths[0].min(area.w);
        let rest = rect(first_right, area.y, (area.right() - first_right).max(0.0), area.h);

        // Rows
        let from = tops.partition_point(|t| *t <= sy).saturating_sub(1);
        ui.clip(body, |ui| {
            for i in from..rows.len() {
                let ry = body.y + tops[i] - sy;
                if ry >= body.bottom() {
                    break;
                }
                let row = &rows[i];
                let r = rect(area.x, ry, area.w, self.height(row));
                self.row(ui, r, i, row, view, rows, src, &cols, &xs, &widths, rest, &mut out);
            }
            // Column lines continue below the last row.
            let end = body.y + tops[rows.len()] - sy;
            if self.style == Style::Tiles && end < body.bottom() {
                self.column_lines(ui, rect(area.x, end.max(body.y), area.w, body.bottom() - end), &cols, &xs, &widths, rest, false);
            }
            // A click on the empty area clears the selection.
            if let Event::Down(_) = ui.ev {
                if ui.m.hot == sub(self.id, 9) {
                    view.clear();
                }
            }
        });
        // The empty area lies under the rows, so it is registered in the previous pass's order.
        if end_of(&tops, sy) < body.h {
            let e = end_of(&tops, sy).max(0.0);
            ui.hit(sub(self.id, 9), body.from_top(e), Role::Pane, "");
        }

        self.header(ui, area, view, src, &cols, &xs, &widths, rest, &mut out);
        ui.vbar(self.id, body);
        self.hbar(ui, hid, area, hx);
        out
    }

    fn hbar(&self, ui: &mut Ui, id: Id, area: Rect, hx: f32) {
        let max = ui.m.scroll(id).max;
        if max <= 0.5 {
            return;
        }
        let track = rect(area.x, area.bottom() - 10.0, area.w - 12.0, 10.0);
        let resp = ui.hit(sub(id, 1), track, Role::Pane, "");
        let len = (track.w * area.w / (area.w + max)).max(30.0);
        let x = track.x + (track.w - len) * hx / max;
        if resp.pressed {
            ui.m.drag_from = ui.mouse.0 - x;
        } else if resp.held && track.w > len {
            let to = (ui.mouse.0 - ui.m.drag_from - track.x) / (track.w - len) * max;
            ui.m.scroll(id).jump(to);
        }
        let h = if resp.hover || resp.held { 6.0 } else { 2.0 };
        ui.c.fill_round(rect(x, track.bottom() - 2.0 - h, len, h), h / 2.0, ui.t.scroll);
    }

    #[allow(clippy::too_many_arguments)]
    fn row(&self, ui: &mut Ui, r: Rect, i: usize, row: &Row, view: &mut View, rows: &[Row], src: &dyn Source, cols: &[&Col], xs: &[f32], widths: &[f32], rest: Rect, out: &mut Out) {
        let t = ui.t;
        let rid = sub(self.id, row.id);
        let selected = view.sel.contains(&row.id);
        let name = src.text(i, cols[0].key).into_owned();
        let resp = ui.hit_on(rid, r, if row.group { Role::Text } else { Role::Row }, &name, selected);
        if ui.m.accessible && !row.group {
            let cells: Vec<String> = cols[1..].iter().map(|c| (c.title, src.text(i, c.key))).filter(|c| !c.1.is_empty()).map(|c| format!("{} {}", c.0, c.1)).collect();
            ui.describe(cells.join(", "));
        }
        if row.group {
            ui.c.text(&name, rect(r.x + 15.0, r.y + 10.0, r.w - 30.0, 21.0), GROUP, t.accent_text, Align::Left);
            return;
        }
        match ui.ev {
            Event::Down(b) if resp.hover => {
                self.click(ui, b, row.id, view, rows);
            }
            _ => {}
        }
        if resp.right {
            out.menu = Some((row.id, ui.mouse));
        }

        // Background: the state colour fills plain cells and brightens heat cells.
        let tint = if selected { 0.115 } else if resp.hover { 0.055 } else { 0.0 };
        let wash = if t.dark { crate::gfx::rgb(0xFFFFFF) } else { crate::gfx::rgb(0) };
        let tiles = self.style == Style::Tiles;
        for (k, c) in cols.iter().enumerate().skip(1) {
            let cell = rect(xs[k], r.y, widths[k], r.h);
            if c.heat && ui.visible(cell) {
                ui.clip(rest, |ui| ui.c.fill(cell, t.heat[src.heat(i, c.key).min(4)]));
            }
        }
        if tint > 0.0 {
            if tiles {
                ui.c.fill(r, wash.alpha(tint));
            } else {
                ui.c.fill_round(r.inset(4.0, 1.0), 4.0, wash.alpha(tint));
            }
        }
        if tiles {
            self.column_lines(ui, r, cols, xs, widths, rest, true);
        }

        let dim = src.dim(i);
        let color = if dim { t.text3 } else { t.text };
        for (k, c) in cols.iter().enumerate() {
            let cell = rect(xs[k], r.y, widths[k], r.h);
            let draw = |ui: &mut Ui| {
                if k == 0 {
                    self.first_cell(ui, cell, i, row, &name, rid, src, color, out);
                    return;
                }
                if src.paint(ui, i, c.key, cell) {
                    return;
                }
                let s = src.text(i, c.key);
                let align = if c.number { Align::Right } else { Align::Left };
                ui.c.text(&s, cell.inset(7.0, 0.0), LIST, color, align);
            };
            if k == 0 {
                let mut draw = draw;
                ui.clip(rect(cell.x, r.y, cell.w.min(r.w), r.h), &mut draw);
            } else if cell.intersect(rest).w > 0.0 {
                ui.clip(rest, draw);
            }
        }
        // Expanding happens on the arrow only, so a double click elsewhere stays free.
        if resp.double && row.expand.is_none() {
            out.activated = Some(row.id);
        } else if resp.double && !self.on_arrow(ui, r, row) {
            out.toggled = Some(row.id);
        }
        if view.cursor == Some(row.id) && ui.m.ring {
            ui.c.stroke_round(r.inset(1.0, 1.0), 4.0, t.text, 1.0);
        }
    }

    fn arrow(&self, r: Rect, row: &Row) -> Rect {
        rect(r.x + 9.0 + row.depth as f32 * 22.0, r.y, 24.0, r.h)
    }

    fn on_arrow(&self, ui: &Ui, r: Rect, row: &Row) -> bool {
        row.expand.is_some() && self.arrow(r, row).contains(ui.mouse)
    }

    #[allow(clippy::too_many_arguments)]
    fn first_cell(&self, ui: &mut Ui, cell: Rect, i: usize, row: &Row, name: &str, rid: Id, src: &dyn Source, color: crate::gfx::Color, out: &mut Out) {
        let t = ui.t;
        let mut x = cell.x + 15.0;
        if self.style == Style::Tiles {
            if let Some(open) = row.expand {
                let a = self.arrow(cell, row);
                let turn = ui.fade(sub(rid, 3), open, 110.0);
                let g = if turn > 0.5 { icon::DOWN } else { icon::RIGHT };
                let size = if turn > 0.5 { 11.0 } else { 12.0 };
                ui.c.glyph(g, a, size, color);
                if ui.ev == Event::Down(Btn::Left) && ui.m.hot == rid && a.contains(ui.mouse) {
                    out.toggled = Some(row.id);
                }
            }
            x = cell.x + 36.0 + row.depth as f32 * 22.0;
        } else {
            x -= 6.0;
        }
        if let Some(ic) = src.icon(i) {
            ui.icon(&ic, rect(x, cell.y + ((cell.h - 16.0) / 2.0).floor(), 16.0, 16.0), if color == t.text3 { 0.5 } else { 1.0 });
            x += if self.style == Style::Tiles { 22.0 } else { 21.0 };
        } else if self.style == Style::Tiles && row.expand.is_none() && row.depth == 0 {
            x = cell.x + 15.0;
        }
        ui.c.text(name, rect(x, cell.y, (cell.right() - x - 4.0).max(0.0), cell.h), LIST, color, Align::Left);
    }

    #[allow(clippy::too_many_arguments)]
    fn column_lines(&self, ui: &mut Ui, r: Rect, cols: &[&Col], xs: &[f32], widths: &[f32], rest: Rect, heat: bool) {
        let t = ui.t;
        for (k, c) in cols.iter().enumerate() {
            let x = xs[k] + widths[k] - ui.c.hair();
            if (k == 0 && x < r.right()) || (k > 0 && x >= rest.x && x < rest.right()) {
                ui.c.vline(x, r.y, r.h, if c.heat && heat { t.heat_line } else { t.line });
            }
        }
    }

    fn click(&self, ui: &Ui, b: Btn, id: u64, view: &mut View, rows: &[Row]) {
        if b == Btn::Right && view.sel.contains(&id) {
            view.cursor = Some(id);
            return;
        }
        if self.multi && ui.mods.ctrl && b == Btn::Left {
            if let Some(i) = view.sel.iter().position(|s| *s == id) {
                view.sel.remove(i);
            } else {
                view.sel.push(id);
            }
            view.cursor = Some(id);
            view.anchor = Some(id);
        } else if self.multi && ui.mods.shift && b == Btn::Left {
            self.extend(id, view, rows);
        } else {
            view.sel = vec![id];
            view.cursor = Some(id);
            view.anchor = Some(id);
        }
    }

    fn extend(&self, to: u64, view: &mut View, rows: &[Row]) {
        let pos = |id: Option<u64>| id.and_then(|id| rows.iter().position(|r| r.id == id));
        let (Some(a), Some(b)) = (pos(view.anchor.or(view.cursor)), pos(Some(to))) else { return };
        view.sel = rows[a.min(b)..=a.max(b)].iter().filter(|r| !r.group).map(|r| r.id).collect();
        view.cursor = Some(to);
    }

    #[allow(clippy::too_many_arguments)]
    fn keys(&self, ui: &mut Ui, body: Rect, view: &mut View, rows: &[Row], src: &dyn Source, tops: &[f32], out: &mut Out) {
        // Keys go to the list unless a button or text box has the focus.
        let busy = ui.m.hits.iter().any(|h| h.id == ui.m.focus && !matches!(h.role, Role::Row | Role::Header | Role::Pane | Role::Tab));
        if busy || rows.is_empty() {
            return;
        }
        let cur = view.cursor.and_then(|c| rows.iter().position(|r| r.id == c));
        let last = rows.len() - 1;
        // `d` must not be zero: its sign says which way to leave a group title.
        let step = |from: Option<usize>, d: isize| -> usize {
            let mut i = match from {
                Some(i) => (i as isize + d).clamp(0, last as isize) as usize,
                None if d < 0 => last,
                None => 0,
            };
            // Group titles cannot be selected.
            while rows[i].group {
                let n = i as isize + d.signum();
                if n < 0 || n > last as isize {
                    return from.unwrap_or(i + 1).min(last);
                }
                i = n as usize;
            }
            i
        };
        let page = (body.h / self.row_h()) as isize - 1;
        let to = match ui.ev {
            Event::Key(Key::Down) => Some(step(cur, 1)),
            Event::Key(Key::Up) => Some(step(cur, -1)),
            Event::Key(Key::PageDown) => Some(step(cur, page.max(1))),
            Event::Key(Key::PageUp) => Some(step(cur, -page.max(1))),
            Event::Key(Key::Home) => Some(step(None, 1)),
            Event::Key(Key::End) => Some(step(None, -1)),
            Event::Key(k @ (Key::Right | Key::Left)) => {
                if let Some((i, open)) = cur.and_then(|i| rows[i].expand.map(|e| (i, e))) {
                    if open != (k == Key::Right) {
                        out.toggled = Some(rows[i].id);
                    }
                    None
                } else if k == Key::Left {
                    // From a child to its parent.
                    cur.filter(|i| rows[*i].depth > 0).and_then(|i| (0..i).rev().find(|j| rows[*j].depth < rows[i].depth && !rows[*j].group))
                } else {
                    None
                }
            }
            Event::Key(Key::Enter) => {
                out.activated = view.cursor;
                None
            }
            Event::Key(Key::Delete) => {
                out.delete = !view.sel.is_empty();
                None
            }
            Event::Key(Key::Menu) => {
                if let Some(i) = cur {
                    let y = body.y + tops[i] - ui.m.scroll(self.id).pos + self.row_h();
                    out.menu = Some((rows[i].id, (body.x + 60.0, y.clamp(body.y, body.bottom()))));
                }
                None
            }
            Event::Key(Key::Letter('A')) if ui.mods.ctrl && self.multi => {
                view.sel = rows.iter().filter(|r| !r.group).map(|r| r.id).collect();
                None
            }
            Event::Key(Key::Letter('C')) if ui.mods.ctrl && !view.sel.is_empty() => {
                let cols = view.cfg.columns(self.cols);
                let line = |i: usize| cols.iter().map(|c| src.text(i, c.key).into_owned()).collect::<Vec<_>>().join("\t");
                let text: Vec<String> = rows.iter().enumerate().filter(|(_, r)| view.sel.contains(&r.id)).map(|(i, _)| line(i)).collect();
                crate::clipboard::set(&text.join("\r\n"));
                None
            }
            // Typing jumps to the next name that starts with it.
            Event::Text(ch) if !ch.is_control() && !ui.mods.ctrl => {
                let old = view.typed.take().filter(|(_, at)| at.elapsed().as_millis() < 900).map(|t| t.0).unwrap_or_default();
                let same = old.chars().all(|c| c == ch) && !old.is_empty();
                let want: String = if same { ch.to_string() } else { old.clone() + &ch.to_lowercase().to_string() };
                view.typed = Some((if same { old } else { want.clone() }, Instant::now()));
                let start = cur.map(|c| if want.chars().count() > 1 { c } else { c + 1 }).unwrap_or(0);
                (0..rows.len()).map(|k| (start + k) % rows.len()).find(|i| !rows[*i].group && src.text(*i, self.cols[0].key).to_lowercase().starts_with(&want.to_lowercase()))
            }
            _ => None,
        };
        if let Some(i) = to {
            let id = rows[i].id;
            if self.multi && ui.mods.shift {
                self.extend(id, view, rows);
            } else {
                view.sel = vec![id];
                view.anchor = Some(id);
                view.cursor = Some(id);
            }
            ui.m.focus = sub(self.id, id);
            ui.m.ring = true;
            view.reveal = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn header(&self, ui: &mut Ui, area: Rect, view: &mut View, src: &dyn Source, cols: &[&Col], xs: &[f32], widths: &[f32], rest: Rect, out: &mut Out) {
        let t = ui.t;
        let head = rect(area.x, area.y, area.w, self.header_h);
        let bg = ui.hit(sub(self.id, 8), head, Role::Pane, "");
        if bg.right {
            out.head_menu = Some(ui.mouse);
        }
        let (sort_key, desc) = view.sort();
        let sort_key = sort_key.to_string();
        let mut sort_to = None;
        let mut moved: Option<(usize, usize)> = None;
        for (k, c) in cols.iter().enumerate() {
            let full = rect(xs[k], head.y, widths[k], head.h);
            let bounds = if k == 0 { head } else { rect(rest.x, head.y, rest.w, head.h) };
            if full.intersect(bounds).w <= 0.0 {
                continue;
            }
            let hid = sub(sub(self.id, 100), k as u64 + crate::ui::id(c.key));
            ui.clip(bounds, |ui| {
                let resp = ui.hit_on(hid, full, Role::Header, c.title, c.key == sort_key);
                let h = ui.fade(hid, resp.hover || resp.held, 90.0);
                ui.c.fill(full.less_right(ui.c.hair()), t.row_hover.alpha(h));
                if resp.right {
                    out.head_menu = Some(ui.mouse);
                }
                let dragged = resp.held && (ui.mouse.0 - ui.m.press_at.0).abs() > 8.0 && k > 0;
                if dragged || (ui.ev == Event::Up(Btn::Left) && ui.m.active == hid && (ui.mouse.0 - ui.m.press_at.0).abs() > 8.0 && k > 0) {
                    let to = (1..cols.len()).min_by(|a, b| {
                        let d = |i: usize| (xs[i] + widths[i] / 2.0 - ui.mouse.0).abs();
                        d(*a).total_cmp(&d(*b))
                    });
                    if let Some(to) = to {
                        if ui.ev == Event::Up(Btn::Left) {
                            moved = Some((k, to));
                        } else if to != k {
                            let x = if to > k { xs[to] + widths[to] } else { xs[to] };
                            ui.c.fill(rect(x - 1.0, head.y, 2.0, head.h), t.accent);
                        }
                    }
                } else if resp.click {
                    sort_to = Some(c);
                }

                let sorted = c.key == sort_key;
                if self.style == Style::Tiles {
                    let align = if c.number { Align::Right } else { Align::Left };
                    let pad = if k == 0 { 15.0 } else { 7.0 };
                    // Titles stand one pixel left of the values below them.
                    let off = if k == 0 { 0.0 } else { 1.0 };
                    let label = rect(full.x + pad - off, head.bottom() - if c.heat { 21.0 } else { 20.0 }, full.w - pad - 7.0, 18.0);
                    ui.c.text(c.title, label, LIST, t.head, align);
                    if let Some(v) = src.total(c.key) {
                        ui.c.text(&v, rect(full.x + 1.0, head.y + 6.0, full.w - 9.0, 22.0), HEAD_VALUE, t.text, Align::Right);
                    }
                    if sorted {
                        let x = if c.heat { full.x + 14.0 } else { full.x + full.w / 2.0 };
                        ui.c.glyph(if desc { icon::DOWN } else { icon::UP }, rect(x - 8.0, head.y + 1.0, 16.0, 16.0), 8.0, t.text);
                    }
                    if src.contended(c.key) {
                        ui.c.frame(rect(full.x, head.y, full.w, head.h), t.text);
                    }
                } else {
                    let align = if c.number { Align::Right } else { Align::Left };
                    ui.c.text(c.title, full.inset(if k == 0 { 9.0 } else { 7.0 }, 0.0), LIST, t.head, align);
                    if sorted {
                        ui.c.glyph(if desc { icon::DOWN } else { icon::UP }, rect(full.cx() - 8.0, head.y - 1.0, 16.0, 9.0), 7.0, t.text2);
                    }
                }
                ui.c.vline(full.right() - ui.c.hair(), head.y, head.h, t.line);
            });
        }
        // Resize handles lie across two columns, so they come after all titles.
        for (k, c) in cols.iter().enumerate() {
            let right = xs[k] + widths[k];
            let bounds = if k == 0 { head } else { rest };
            let edge = rect(right - 5.0, head.y, 9.0, head.h);
            if right < bounds.x || right - 5.0 > bounds.right() {
                continue;
            }
            let gid = sub(sub(self.id, 200), crate::ui::id(c.key));
            let g = ui.hit(gid, edge, Role::Pane, "");
            if g.hover || g.held {
                ui.m.cursor = Cursor::SizeWE;
            }
            if g.double {
                // Ends the press as well, or the next movement would start resizing again.
                ui.m.active = 0;
                view.cfg.widths.remove(c.key);
                out.changed = true;
            } else if g.pressed {
                ui.m.drag_from = widths[k];
            } else if g.held && ui.ev == Event::Move {
                view.cfg.widths.insert(c.key.into(), (ui.m.drag_from + ui.mouse.0 - ui.m.press_at.0).clamp(40.0, 1600.0));
                out.changed = true;
            }
        }
        ui.c.hline(area.x, head.bottom(), area.w, t.line);
        if let Some(c) = sort_to {
            let same = c.key == sort_key;
            view.cfg.sort = Some((c.key.into(), if same { !desc } else { c.number }));
            view.reveal = false;
            out.changed = true;
        }
        if let Some((a, b)) = moved.filter(|(a, b)| a != b) {
            let mut v: Vec<String> = cols.iter().map(|c| c.key.to_string()).collect();
            let k = v.remove(a);
            v.insert(b, k);
            view.cfg.shown = Some(v);
            out.changed = true;
        }
    }
}

fn end_of(tops: &[f32], sy: f32) -> f32 {
    tops.last().copied().unwrap_or(0.0) - sy
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLS: [Col; 4] = [text_col("name", "Name", 200.0, true), heat_col("cpu", "CPU", 70.0, true), heat_col("mem", "Memory", 90.0, false), text_col("path", "Path", 90.0, true)];

    #[test]
    fn hidden_columns_return_to_their_place() {
        let mut c = TableCfg::default();
        assert_eq!(c.columns(&COLS).iter().map(|c| c.key).collect::<Vec<_>>(), ["name", "cpu", "path"]);
        c.toggle(&COLS, "mem");
        assert_eq!(c.columns(&COLS).iter().map(|c| c.key).collect::<Vec<_>>(), ["name", "cpu", "mem", "path"]);
        c.toggle(&COLS, "cpu");
        c.toggle(&COLS, "cpu");
        assert_eq!(c.columns(&COLS).iter().map(|c| c.key).collect::<Vec<_>>(), ["name", "cpu", "mem", "path"]);
        assert!(c.is_shown(&COLS, "mem"));
    }

    #[test]
    fn unknown_columns_in_saved_settings_are_ignored() {
        let c = TableCfg { shown: Some(vec!["gone".into(), "path".into(), "name".into()]), ..Default::default() };
        assert_eq!(c.columns(&COLS).iter().map(|c| c.key).collect::<Vec<_>>(), ["name", "path"]);
    }
}
