//! App history: recorded graphs for up to 30 days and what each app has used.

use std::borrow::Cow;
use std::sync::Arc;

use taskmgr_core::apps::cmp_names;
use taskmgr_core::history::{now_minute, utc_offset_minutes, AppUse, Minute};

use crate::app::{matches, Action, App, Item, HEADER_H};
use crate::fmt;
use crate::gfx::{rect, Align, Color, Rect};
use crate::icons::Icon;
use crate::table::*;
use crate::theme::*;
use crate::ui::{id, sub, Role, Ui};

pub const COLS: &[Col] = &[
    text_col("name", "Name", 280.0, true),
    text_col("publisher", "Publisher", 180.0, false),
    heat_col("cpu", "CPU time", 90.0, true),
    heat_col("gpu", "GPU time", 90.0, true),
    heat_col("read", "Read from disk", 104.0, true),
    heat_col("write", "Written to disk", 104.0, true),
    heat_col("net", "Network", 90.0, true),
];

pub struct State {
    pub view: View,
    /// Length of the graphs in hours.
    pub hours: u32,
    pub graph: Graph,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Graph {
    #[default]
    Load,
    Temperature,
    Disk,
    Network,
}

impl Graph {
    const ALL: [Graph; 4] = [Graph::Load, Graph::Temperature, Graph::Disk, Graph::Network];
    fn label(self) -> &'static str {
        match self {
            Graph::Load => "Load",
            Graph::Temperature => "Temperature",
            Graph::Disk => "Disk",
            Graph::Network => "Network",
        }
    }
}

const RANGES: [(u32, &str); 4] = [(1, "Last hour"), (24, "Last 24 hours"), (168, "Last 7 days"), (720, "Last 30 days")];

impl State {
    pub fn new(cfg: TableCfg) -> Self {
        Self { view: View::sorted(cfg, "cpu", true), hours: 24, graph: Graph::Load }
    }
}

struct List {
    rows: Vec<(Arc<str>, AppUse)>,
    max: AppUse,
}

fn share(v: f64, max: f64) -> usize {
    match if max > 0.0 { v / max } else { 0.0 } {
        s if s < 0.02 => 0,
        s if s < 0.35 => 1,
        s if s < 0.6 => 2,
        s if s < 0.85 => 3,
        _ => 4,
    }
}

impl Source for List {
    fn text(&self, row: usize, col: &str) -> Cow<'_, str> {
        let (n, u) = &self.rows[row];
        match col {
            "name" => return (&**n).into(),
            "publisher" => return u.publisher.as_str().into(),
            _ => {}
        }
        match col {
            "cpu" => fmt::hms(u.cpu_s),
            "gpu" => fmt::hms(u.gpu_s),
            "read" => fmt::size(u.read),
            "write" => fmt::size(u.write),
            "net" => fmt::size(u.net),
            _ => String::new(),
        }
        .into()
    }
    fn heat(&self, row: usize, col: &str) -> usize {
        let (u, m) = (&self.rows[row].1, &self.max);
        match col {
            // Less than a second reads as zero, so it stays without colour too.
            "cpu" if u.cpu_s >= 1.0 => share(u.cpu_s, m.cpu_s),
            "gpu" if u.gpu_s >= 1.0 => share(u.gpu_s, m.gpu_s),
            "read" => share(u.read as f64, m.read as f64),
            "write" => share(u.write as f64, m.write as f64),
            "net" => share(u.net as f64, m.net as f64),
            _ => 0,
        }
    }
    fn icon(&self, row: usize) -> Option<Icon> {
        let p = &self.rows[row].1.path;
        Some(if p.is_empty() { Icon::Program } else { Icon::File(Arc::from(p.as_str())) })
    }
}

struct Series {
    name: &'static str,
    color: Color,
    get: fn(&Minute) -> f32,
}

pub fn show(app: &mut App, ui: &mut Ui, sheet: Rect) {
    if let Some((_, _)) = app.header(ui, sheet, "App history", &[(icon::DELETE, "Delete usage history", true)]) {
        app.act(Action::AskClearHistory);
    }
    let area = sheet.from_top(HEADER_H).from_left(2.0);
    let Some(h) = app.history.clone() else { return super::empty(app, ui, area, "") };
    let (minutes, apps, first) = match h.read() {
        Ok(h) => {
            let from = now_minute().saturating_sub(app.app_history.hours * 60);
            let start = h.minutes.partition_point(|m| m.minute < from);
            (h.minutes[start..].to_vec(), h.apps(app.app_history.hours.div_ceil(24).max(1)), h.first_day())
        }
        Err(_) => return,
    };
    let t = ui.t;
    let (x, w) = (area.x + 15.0, area.w - 32.0);

    // Graph choice on the left, time range on the right.
    let mut bx = x;
    for (i, g) in Graph::ALL.into_iter().enumerate() {
        let bw = ui.c.text_width(g.label(), BODY) + 26.0;
        let r = rect(bx, area.y + 12.0, bw, 32.0);
        let on = app.app_history.graph == g;
        let bid = sub(id("history-graph"), i as u64);
        let resp = ui.hit_on(bid, r, Role::Tab, g.label(), on);
        let hv = ui.fade(bid, resp.hover || on, 90.0);
        ui.c.fill_round(r, 4.0, t.hover.alpha(hv));
        ui.c.text(g.label(), r, BODY, if on { t.text } else { t.text2 }, Align::Center);
        if on {
            ui.c.fill_round(rect(r.cx() - 8.0, r.bottom() - 3.0, 16.0, 3.0), 1.5, t.accent);
        }
        ui.ring(bid, r, 4.0);
        if resp.click {
            app.app_history.graph = g;
        }
        bx += bw + 4.0;
    }
    let range = RANGES.iter().find(|r| r.0 == app.app_history.hours).map(|r| r.1).unwrap_or("");
    let rr = rect((x + w - 170.0).max(bx), area.y + 12.0, 170.0, 32.0);
    if ui.combo(id("history-range"), rr, range, "Time range") {
        let m = RANGES.iter().map(|(h, l)| Item::new(l, Action::HistoryRange(*h)).radio(*h == app.app_history.hours)).collect();
        app.menu(m, (rr.x, rr.bottom() + 2.0));
    }

    let gh = (area.h * 0.34).clamp(130.0, 260.0);
    let g = rect(x, area.y + 54.0, w, gh);
    graph(app, ui, g, &minutes);

    let y = g.bottom() + 26.0;
    let since = first.map(fmt::date).unwrap_or_else(|| "today".into());
    ui.c.text(&format!("Usage by app in the {}. Recorded since {since} while this app was running.", range.to_lowercase()), rect(x, y, w, 20.0), LIST, t.label, Align::Left);
    let area = rect(area.x, y + 26.0, area.w, (area.bottom() - y - 26.0).max(0.0));
    let search = app.search.clone();
    let mut rows: Vec<(Arc<str>, AppUse)> = apps.into_iter().filter(|(n, u)| matches(&search, &[n, &u.publisher])).collect();
    let (key, desc) = app.app_history.view.sort();
    let key = key.to_string();
    rows.sort_by(|a, b| {
        let (x, y) = (&a.1, &b.1);
        let o = match key.as_str() {
            "cpu" => x.cpu_s.total_cmp(&y.cpu_s),
            "gpu" => x.gpu_s.total_cmp(&y.gpu_s),
            "read" => x.read.cmp(&y.read),
            "write" => x.write.cmp(&y.write),
            "net" => x.net.cmp(&y.net),
            "publisher" => cmp_names(&x.publisher, &y.publisher),
            _ => cmp_names(&a.0, &b.0),
        };
        (if desc { o.reverse() } else { o }).then_with(|| cmp_names(&a.0, &b.0))
    });
    let mut max = AppUse::default();
    for (_, u) in &rows {
        max.cpu_s = max.cpu_s.max(u.cpu_s);
        max.gpu_s = max.gpu_s.max(u.gpu_s);
        max.read = max.read.max(u.read);
        max.write = max.write.max(u.write);
        max.net = max.net.max(u.net);
    }
    let list: Vec<Row> = rows.iter().map(|r| Row { id: sub(id("history-app"), id(&r.0)), group: false, depth: 0, expand: None }).collect();
    let src = List { rows, max };
    let table = Table { id: id("history"), cols: COLS, style: Style::Tiles, multi: false, header_h: 30.0 };
    let out = table.show(ui, area, &mut app.app_history.view, &list, &src);
    if list.is_empty() {
        super::empty(app, ui, area, "Nothing recorded yet");
    }
    if out.changed {
        app.changed();
    }
    if let Some((r, pos)) = out.menu {
        if let Some((n, u)) = list.iter().position(|x| x.id == r).map(|i| &src.rows[i]) {
            let p = u.path.clone();
            app.menu(
                vec![
                    Item::new("Open file location", Action::Reveal(p.clone())).icon(icon::FOLDER).when(!p.is_empty()),
                    Item::new("Search online", Action::SearchOnline(n.to_string())).icon(icon::SEARCH),
                ],
                pos,
            );
        }
    }
    if let Some(pos) = out.head_menu {
        app.column_menu("history", pos);
    }
}

fn graph(app: &App, ui: &mut Ui, r: Rect, minutes: &[Minute]) {
    let t = ui.t;
    let hours = app.app_history.hours;
    let two = app.snap.as_ref().is_some_and(|s| s.gpus.len() > 1);
    let hot = t.res(Res::Temp);
    let mut series: Vec<Series> = match app.app_history.graph {
        Graph::Load => vec![
            Series { name: "CPU", color: t.res(Res::Cpu), get: |m| m.cpu },
            Series { name: "Memory", color: t.res(Res::Memory), get: |m| m.memory },
            Series { name: "GPU 0", color: t.res(Res::Gpu), get: |m| m.gpu[0] },
        ],
        Graph::Temperature => vec![
            Series { name: "CPU", color: t.res(Res::Cpu), get: |m| m.cpu_temp },
            Series { name: "GPU 0", color: t.res(Res::Gpu), get: |m| m.gpu_temp[0] },
            Series { name: "Warmest drive", color: hot, get: |m| m.disk_temp },
        ],
        Graph::Disk => vec![Series { name: "Read", color: t.res(Res::Disk), get: |m| m.read }, Series { name: "Write", color: hot, get: |m| m.write }],
        Graph::Network => vec![Series { name: "Receive", color: t.res(Res::Network), get: |m| m.recv }, Series { name: "Send", color: t.res(Res::Memory), get: |m| m.send }],
    };
    if two && app.app_history.graph == Graph::Load {
        series.push(Series { name: "GPU 1", color: t.res(Res::Network), get: |m| m.gpu[1] });
    }
    if two && app.app_history.graph == Graph::Temperature {
        series.push(Series { name: "GPU 1", color: t.res(Res::Network), get: |m| m.gpu_temp[1] });
    }
    let (f, bytes) = (app.set.fahrenheit, app.set.net_bytes);
    let g = app.app_history.graph;
    let show = |v: f64| match g {
        Graph::Load => format!("{v:.0}%"),
        Graph::Temperature => fmt::temp(v, f),
        Graph::Disk => fmt::rate(v),
        Graph::Network => fmt::bits(v, bytes),
    };
    let peak = minutes.iter().flat_map(|m| series.iter().map(|s| (s.get)(m) as f64)).filter(|v| v.is_finite()).fold(0.0, f64::max);
    let max = match g {
        Graph::Load | Graph::Temperature => 100.0,
        Graph::Disk => fmt::nice_bytes(peak),
        Graph::Network if bytes => fmt::nice_bytes(peak),
        Graph::Network => fmt::nice_bits(peak),
    };

    let resp = ui.hit(id("history-chart"), r, Role::Text, app.app_history.graph.label());
    let edge = t.label.alpha(0.45);
    for i in 1..4 {
        ui.c.hline(r.x, r.y + r.h * i as f32 / 4.0, r.w, t.line);
    }
    let now = now_minute();
    let span = hours * 60;
    let start = now.saturating_sub(span);
    let x_of = |minute: u32| r.x + (minute.saturating_sub(start)) as f32 / span as f32 * r.w;
    // Several minutes share a pixel on long ranges; averaging them keeps the line readable.
    let bucket = (span as f32 / (r.w / 2.0)).ceil().max(1.0) as u32;
    for s in &series {
        let mut run: Vec<(f32, f32)> = Vec::new();
        let mut last = 0u32;
        let mut i = 0;
        while i < minutes.len() {
            let b = minutes[i].minute / bucket;
            let (mut sum, mut n) = (0.0f64, 0u32);
            while i < minutes.len() && minutes[i].minute / bucket == b {
                let v = (s.get)(&minutes[i]) as f64;
                if v.is_finite() {
                    sum += v;
                    n += 1;
                }
                i += 1;
            }
            // A gap means the app was not running.
            if !run.is_empty() && (n == 0 || b > last + 2) {
                ui.c.plot(&run, r.bottom(), s.color, 1.4, None, false);
                run.clear();
            }
            if n > 0 {
                let v = sum / n as f64;
                run.push((x_of(b * bucket + bucket / 2).min(r.right()), r.bottom() - (v / max).clamp(0.0, 1.0) as f32 * (r.h - 1.0)));
                last = b;
            }
        }
        ui.c.plot(&run, r.bottom(), s.color, 1.4, None, false);
    }
    ui.c.frame(r, edge);
    ui.c.text(&show(max), rect(r.x + 6.0, r.y + 3.0, 120.0, 15.0), LIST_SMALL, t.label, Align::Left);

    // Legend above the right edge, times below the graph.
    let mut lx = r.right() - 8.0;
    for s in series.iter().rev() {
        let w = ui.c.text_width(s.name, LIST_SMALL);
        ui.c.text(s.name, rect(lx - w, r.y + 3.0, w + 2.0, 15.0), LIST_SMALL, t.text2, Align::Left);
        ui.c.fill_round(rect(lx - w - 14.0, r.y + 9.0, 9.0, 3.0), 1.5, s.color);
        lx -= w + 26.0;
    }
    let off = utc_offset_minutes();
    let when = |m: u32| {
        let day = fmt::date(((m as i64 + off as i64) / 1440) as u32);
        let short = day.rsplit_once('/').map(|d| d.0.to_string()).unwrap_or(day);
        if hours <= 24 { fmt::clock(m as i64, off) } else { format!("{short} {}", fmt::clock(m as i64, off)) }
    };
    for i in 0..=4u32 {
        let m = start + span * i / 4;
        let cx = r.x + r.w * i as f32 / 4.0;
        let (align, bx) = match i {
            0 => (Align::Left, cx),
            4 => (Align::Right, cx - 120.0),
            _ => (Align::Center, cx - 60.0),
        };
        ui.c.text(&if i == 4 { "Now".into() } else { when(m) }, rect(bx, r.bottom() + 2.0, 120.0, 15.0), LIST_SMALL, t.label, align);
    }
    if minutes.is_empty() {
        ui.c.text("The graph fills while this app is running", r, BODY, t.text2, Align::Center);
    }
    if resp.hover && !minutes.is_empty() {
        let want = start + ((ui.mouse.0 - r.x) / r.w * span as f32) as u32;
        let Some(m) = minutes.iter().min_by_key(|m| m.minute.abs_diff(want)).filter(|m| m.minute.abs_diff(want) <= bucket * 4 + 2) else { return };
        let x = x_of(m.minute);
        ui.c.vline(x, r.y, r.h, t.text.alpha(0.35));
        let lines: Vec<(Color, String)> = series
            .iter()
            .filter(|s| (s.get)(m).is_finite())
            .map(|s| (s.color, format!("{}  {}", s.name, show((s.get)(m) as f64))))
            .collect();
        let head = when(m.minute);
        let w = lines.iter().map(|l| ui.c.text_width(&l.1, CAPTION) + 16.0).fold(ui.c.text_width(&head, CAPTION), f32::max) + 20.0;
        let h = 26.0 + lines.len() as f32 * 18.0;
        let bx = if x + 12.0 + w > r.right() { x - 12.0 - w } else { x + 12.0 };
        let b = rect(bx, r.y + 22.0, w, h);
        ui.c.fill_round(b, 4.0, t.menu);
        ui.c.stroke_round(b, 4.0, t.menu_edge, ui.c.hair());
        ui.c.text(&head, rect(b.x + 10.0, b.y + 4.0, w, 18.0), CAPTION, t.text2, Align::Left);
        for (i, (c, s)) in lines.iter().enumerate() {
            let y = b.y + 22.0 + i as f32 * 18.0;
            ui.c.fill_round(rect(b.x + 10.0, y + 4.0, 3.0, 10.0), 1.5, *c);
            ui.c.text(s, rect(b.x + 20.0, y, w, 18.0), CAPTION, t.text, Align::Left);
        }
    }
}
