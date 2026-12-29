//! Recorded history: one row per minute for 30 days, plus daily totals per app.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::system::Snapshot;

pub const KEEP_DAYS: u32 = 30;
const MAGIC: &[u8; 8] = b"TMRSHST1";
const ROW: usize = 16 * 4;

/// Averages for one minute. Temperatures are NaN when there was no reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Minute {
    /// Minutes since 1970.
    pub minute: u32,
    pub cpu: f32,
    pub cpu_peak: f32,
    pub mhz: f32,
    pub memory: f32,
    pub gpu: [f32; 2],
    pub cpu_temp: f32,
    pub gpu_temp: [f32; 2],
    pub read: f32,
    pub write: f32,
    pub recv: f32,
    pub send: f32,
    pub disk_active: f32,
    pub disk_temp: f32,
}

impl Minute {
    fn to_bytes(self) -> [u8; ROW] {
        let mut b = [0u8; ROW];
        b[..4].copy_from_slice(&self.minute.to_le_bytes());
        for (i, v) in self.values().iter().enumerate() {
            b[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    fn values(&self) -> [f32; 15] {
        [
            self.cpu, self.cpu_peak, self.mhz, self.memory, self.gpu[0], self.gpu[1], self.cpu_temp, self.gpu_temp[0], self.gpu_temp[1],
            self.read, self.write, self.recv, self.send, self.disk_active, self.disk_temp,
        ]
    }
    fn from_bytes(b: &[u8]) -> Self {
        let f = |i: usize| f32::from_le_bytes(b[4 + i * 4..8 + i * 4].try_into().unwrap());
        Self {
            minute: u32::from_le_bytes(b[..4].try_into().unwrap()),
            cpu: f(0),
            cpu_peak: f(1),
            mhz: f(2),
            memory: f(3),
            gpu: [f(4), f(5)],
            cpu_temp: f(6),
            gpu_temp: [f(7), f(8)],
            read: f(9),
            write: f(10),
            recv: f(11),
            send: f(12),
            disk_active: f(13),
            disk_temp: f(14),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AppUse {
    pub cpu_s: f64,
    pub gpu_s: f64,
    pub read: u64,
    pub write: u64,
    pub net: u64,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub publisher: String,
}

impl AppUse {
    fn add(&mut self, o: &AppUse) {
        self.cpu_s += o.cpu_s;
        self.gpu_s += o.gpu_s;
        self.read += o.read;
        self.write += o.write;
        self.net += o.net;
        if self.path.is_empty() {
            self.path = o.path.clone();
            self.publisher = o.publisher.clone();
        }
    }
}

#[derive(Default)]
struct Sum {
    minute: u32,
    n: f32,
    row: [f32; 15],
    /// Temperatures have their own count, because sensors can appear and disappear.
    temps: [f32; 15],
}

pub struct History {
    dir: PathBuf,
    pub minutes: Vec<Minute>,
    /// Day number (local) to use per app.
    pub days: BTreeMap<u32, HashMap<Arc<str>, AppUse>>,
    sum: Sum,
    dirty: bool,
    last_flush: u32,
}

const TEMPS: [usize; 4] = [6, 7, 8, 14];

impl History {
    pub fn load(dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(dir);
        let now = now_minute();
        let oldest = now.saturating_sub(KEEP_DAYS * 1440);
        let mut minutes = read_minutes(&dir.join("minutes.dat"));
        let before = minutes.len();
        minutes.retain(|m| m.minute >= oldest && m.minute <= now + 1);
        let mut h = Self { dir: dir.into(), minutes, days: BTreeMap::new(), sum: Sum::default(), dirty: false, last_flush: now };
        if h.minutes.len() != before {
            h.rewrite();
        }
        let today = local_day();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(day) = name.strip_prefix("apps-").and_then(|s| s.strip_suffix(".json")).and_then(|s| s.parse::<u32>().ok()) else { continue };
            if day + KEEP_DAYS < today {
                let _ = std::fs::remove_file(e.path());
            } else if let Some(m) = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                h.days.insert(day, m);
            }
        }
        h
    }

    fn rewrite(&self) {
        let mut b = Vec::with_capacity(8 + self.minutes.len() * ROW);
        b.extend_from_slice(MAGIC);
        for m in &self.minutes {
            b.extend_from_slice(&m.to_bytes());
        }
        let tmp = self.dir.join("minutes.tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(tmp, self.dir.join("minutes.dat"));
        }
    }

    fn append(&self, m: &Minute) {
        let path = self.dir.join("minutes.dat");
        let new = !path.exists();
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            if new {
                let _ = f.write_all(MAGIC);
            }
            let _ = f.write_all(&m.to_bytes());
        }
    }

    pub fn add(&mut self, s: &Snapshot) {
        let minute = (s.unix_ms / 60_000) as u32;
        if self.sum.minute != minute {
            self.close_minute();
            self.sum = Sum { minute, ..Default::default() };
        }
        let gpu = |i: usize| s.gpus.get(i).map(|g| g.load as f32).unwrap_or(0.0);
        let temp = |t: Option<f64>| t.map(|t| t as f32).unwrap_or(f32::NAN);
        let row = [
            s.cpu.load as f32,
            s.cpu.load as f32,
            s.cpu.mhz as f32,
            s.mem.used_percent() as f32,
            gpu(0),
            gpu(1),
            temp(s.cpu_temp()),
            temp(s.gpus.first().and_then(|g| g.temp_c)),
            temp(s.gpus.get(1).and_then(|g| g.temp_c)),
            s.disks.iter().map(|d| d.read_bps).sum::<f64>() as f32,
            s.disks.iter().map(|d| d.write_bps).sum::<f64>() as f32,
            s.nets.iter().map(|n| n.recv_bps).sum::<f64>() as f32,
            s.nets.iter().map(|n| n.send_bps).sum::<f64>() as f32,
            s.disks.iter().map(|d| d.active).fold(0.0, f64::max) as f32,
            temp(s.disks.iter().filter_map(|d| d.temp_c).reduce(f64::max)),
        ];
        self.sum.n += 1.0;
        for (i, v) in row.iter().enumerate() {
            if v.is_nan() {
                continue;
            }
            self.sum.temps[i] += 1.0;
            self.sum.row[i] = if i == 1 { self.sum.row[i].max(*v) } else { self.sum.row[i] + v };
        }
        let day = self.days.entry(local_day()).or_default();
        let dt = s.interval_s;
        for g in s.groups.iter().filter(|g| !g.name.is_empty()) {
            let t = &g.totals;
            let u = AppUse {
                cpu_s: t.cpu / 100.0 * dt * s.logical as f64,
                gpu_s: t.gpu / 100.0 * dt,
                read: (t.read_bps * dt) as u64,
                write: (t.write_bps * dt) as u64,
                net: (t.net_bps * dt) as u64,
                ..Default::default()
            };
            if u.cpu_s > 0.0 || u.gpu_s > 0.0 || u.read + u.write + u.net > 0 {
                let e = day.entry(g.name.clone()).or_default();
                e.add(&u);
                if e.path.is_empty() {
                    if let Some(p) = g.procs.first().and_then(|i| s.procs.get(*i)) {
                        e.path = p.meta.path.as_deref().unwrap_or_default().to_string();
                        e.publisher = g.publisher.to_string();
                    }
                }
                self.dirty = true;
            }
        }
        if minute >= self.last_flush + 5 {
            self.flush();
        }
    }

    fn close_minute(&mut self) {
        let s = &self.sum;
        if s.n == 0.0 {
            return;
        }
        let mut b = [0u8; ROW];
        b[..4].copy_from_slice(&s.minute.to_le_bytes());
        for i in 0..15 {
            let v = match (i, s.temps[i]) {
                (1, _) => s.row[1],
                (_, n) if n > 0.0 => s.row[i] / n,
                _ if TEMPS.contains(&i) => f32::NAN,
                _ => 0.0,
            };
            b[4 + i * 4..8 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let m = Minute::from_bytes(&b);
        self.append(&m);
        self.minutes.push(m);
        let oldest = m.minute.saturating_sub(KEEP_DAYS * 1440);
        let stale = self.minutes.iter().take_while(|x| x.minute < oldest).count();
        self.minutes.drain(..stale);
    }

    /// Saves today's app totals. The current minute is written when it ends.
    pub fn flush(&mut self) {
        self.last_flush = now_minute();
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let day = local_day();
        if let Some(m) = self.days.get(&day) {
            if let Ok(b) = serde_json::to_vec(m) {
                let tmp = self.dir.join("apps.tmp");
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(tmp, self.dir.join(format!("apps-{day}.json")));
                }
            }
        }
    }

    /// Totals per app over the last `days` days, today included.
    pub fn apps(&self, days: u32) -> Vec<(Arc<str>, AppUse)> {
        let from = local_day().saturating_sub(days.saturating_sub(1));
        let mut all: HashMap<Arc<str>, AppUse> = HashMap::new();
        for (_, m) in self.days.range(from..) {
            for (k, v) in m {
                all.entry(k.clone()).or_default().add(v);
            }
        }
        all.into_iter().collect()
    }

    pub fn first_day(&self) -> Option<u32> {
        self.days.keys().next().copied()
    }

    /// Deletes everything recorded so far.
    pub fn clear(&mut self) {
        self.minutes.clear();
        for d in self.days.keys() {
            let _ = std::fs::remove_file(self.dir.join(format!("apps-{d}.json")));
        }
        self.days.clear();
        let _ = std::fs::remove_file(self.dir.join("minutes.dat"));
        self.sum = Sum::default();
    }
}

fn read_minutes(path: &Path) -> Vec<Minute> {
    let Ok(b) = std::fs::read(path) else { return Vec::new() };
    if b.len() < 8 || &b[..8] != MAGIC {
        return Vec::new();
    }
    // A row cut short by a power loss is dropped by chunks_exact.
    b[8..].chunks_exact(ROW).map(Minute::from_bytes).collect()
}

pub fn now_minute() -> u32 {
    (crate::util::unix_ms() / 60_000) as u32
}

/// Minutes to add to UTC for local time.
pub fn utc_offset_minutes() -> i32 {
    use windows::Win32::System::Time::{GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION};
    let mut t = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // 2 = daylight time is in effect.
    let daylight = unsafe { GetDynamicTimeZoneInformation(&mut t) } == 2;
    -(t.Bias + if daylight { t.DaylightBias } else { t.StandardBias })
}

pub fn local_day() -> u32 {
    ((now_minute() as i64 + utc_offset_minutes() as i64) / 1440) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::arc;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("taskmgr-rs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn snap(minute: u32, cpu: f64, temp: Option<f64>) -> Snapshot {
        let mut s = Snapshot { unix_ms: minute as i64 * 60_000, interval_s: 1.0, logical: 4, ..Default::default() };
        s.cpu.load = cpu;
        s.cpu_sensors.package_c = temp;
        let mut g = crate::apps::AppGroup { name: arc("App"), ..Default::default() };
        g.totals.cpu = cpu;
        g.totals.write_bps = 1000.0;
        s.groups.push(g);
        s
    }

    #[test]
    fn minutes_are_averaged_saved_and_loaded() {
        let d = dir("history");
        let now = now_minute() - 3;
        let mut h = History::load(&d);
        h.add(&snap(now, 10.0, Some(40.0)));
        h.add(&snap(now, 30.0, None));
        h.add(&snap(now + 1, 50.0, None));
        h.add(&snap(now + 2, 0.0, None));
        h.flush();
        let l = History::load(&d);
        assert_eq!(l.minutes.len(), 2);
        assert_eq!((l.minutes[0].cpu, l.minutes[0].cpu_peak, l.minutes[0].cpu_temp), (20.0, 30.0, 40.0));
        assert!(l.minutes[1].cpu_temp.is_nan());
        let apps = l.apps(1);
        assert_eq!((apps.len(), apps[0].1.write), (1, 4000));
        // 90% of one second on 4 processors.
        assert!((apps[0].1.cpu_s - 3.6).abs() < 1e-9);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_damaged_file_keeps_its_good_rows() {
        let d = dir("damaged");
        let mut h = History::load(&d);
        let now = now_minute() - 5;
        for i in 0..4 {
            h.add(&snap(now + i, i as f64, None));
        }
        let f = d.join("minutes.dat");
        let mut b = std::fs::read(&f).unwrap();
        b.truncate(b.len() - 10);
        std::fs::write(&f, &b).unwrap();
        assert_eq!(History::load(&d).minutes.len(), 2);
        std::fs::write(&f, b"garbage").unwrap();
        assert!(History::load(&d).minutes.is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn rows_older_than_thirty_days_are_dropped() {
        let d = dir("old");
        std::fs::create_dir_all(&d).unwrap();
        let mut b = MAGIC.to_vec();
        for m in [now_minute() - KEEP_DAYS * 1440 - 5, now_minute() - 10] {
            let mut r = [0u8; ROW];
            r[..4].copy_from_slice(&m.to_le_bytes());
            b.extend(r);
        }
        std::fs::write(d.join("minutes.dat"), b).unwrap();
        assert_eq!(History::load(&d).minutes.len(), 1);
        assert_eq!(std::fs::metadata(d.join("minutes.dat")).unwrap().len(), 8 + ROW as u64);
        std::fs::remove_dir_all(d).unwrap();
    }
}
