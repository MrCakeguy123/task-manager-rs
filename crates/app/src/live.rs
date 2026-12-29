//! The last minute of every graphed value.

use std::collections::HashMap;

use taskmgr_core::system::Snapshot;

/// Graphs show 60 intervals, which takes 61 points.
pub const POINTS: usize = 61;

#[derive(Clone, Debug, Default)]
pub struct Ring {
    v: Vec<f64>,
}

impl Ring {
    pub fn push(&mut self, x: f64) {
        if self.v.len() == POINTS {
            self.v.remove(0);
        }
        self.v.push(x);
    }
    pub fn values(&self) -> &[f64] {
        &self.v
    }
    pub fn max(&self) -> f64 {
        self.v.iter().copied().filter(|v| v.is_finite()).fold(0.0, f64::max)
    }
    pub fn min_max(&self) -> Option<(f64, f64)> {
        let mut it = self.v.iter().copied().filter(|v| v.is_finite());
        let first = it.next()?;
        Some(it.fold((first, first), |(a, b), v| (a.min(v), b.max(v))))
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiskLive {
    pub active: Ring,
    pub read: Ring,
    pub write: Ring,
    pub temp: Ring,
}

#[derive(Clone, Debug, Default)]
pub struct NetLive {
    pub send: Ring,
    pub recv: Ring,
}

#[derive(Clone, Debug, Default)]
pub struct GpuLive {
    pub load: Ring,
    pub engines: HashMap<String, Ring>,
    pub dedicated: Ring,
    pub shared: Ring,
    pub temp: Ring,
}

#[derive(Clone, Debug, Default)]
pub struct BatteryLive {
    pub charge: Ring,
    /// Watts, in either direction.
    pub power: Ring,
}

#[derive(Default)]
pub struct Live {
    /// Readings so far; moves the graphs' grid along with the data.
    pub ticks: u64,
    pub cpu: Ring,
    pub kernel: Ring,
    pub mhz: Ring,
    pub cpu_temp: Ring,
    pub cores: Vec<Ring>,
    pub core_kernel: Vec<Ring>,
    pub memory: Ring,
    pub disks: HashMap<u32, DiskLive>,
    pub nets: HashMap<u64, NetLive>,
    pub gpus: HashMap<i64, GpuLive>,
    pub batteries: HashMap<u32, BatteryLive>,
    /// Lowest and highest value per sensor since the app started.
    pub ranges: HashMap<String, (f64, f64)>,
    /// The last three readings of each resource in percent.
    recent: [[f64; 3]; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Short {
    Cpu,
    Memory,
    Disk,
    Network,
}

impl Live {
    /// The resource that is nearly used up. The rule is Task Manager's own: above 95% on average over
    /// three readings, and only the first one in this order.
    pub fn short(&self) -> Option<Short> {
        let full = |v: &[f64; 3]| self.ticks >= 3 && v.iter().sum::<f64>() / 3.0 > 95.0;
        [Short::Cpu, Short::Memory, Short::Disk, Short::Network].into_iter().zip(&self.recent).find(|(_, v)| full(v)).map(|(r, _)| r)
    }

    pub fn add(&mut self, s: &Snapshot) {
        for (v, now) in self.recent.iter_mut().zip([s.cpu.load, s.mem.used_percent(), s.disk_active(), s.net_percent()]) {
            v[(self.ticks % 3) as usize] = now;
        }
        self.ticks += 1;
        let nan = |v: Option<f64>| v.unwrap_or(f64::NAN);
        self.cpu.push(s.cpu.load);
        self.kernel.push(s.cpu.kernel);
        self.mhz.push(s.cpu.mhz);
        self.cpu_temp.push(nan(s.cpu_temp()));
        self.cores.resize_with(s.cpu.cores.len(), Ring::default);
        self.core_kernel.resize_with(s.cpu.cores.len(), Ring::default);
        for (r, v) in self.cores.iter_mut().zip(&s.cpu.cores) {
            r.push(*v);
        }
        for (r, v) in self.core_kernel.iter_mut().zip(&s.cpu.core_kernel) {
            r.push(*v);
        }
        self.memory.push(s.mem.in_use as f64);
        for d in &s.disks {
            let l = self.disks.entry(d.index).or_default();
            l.active.push(d.active);
            l.read.push(d.read_bps);
            l.write.push(d.write_bps);
            l.temp.push(nan(d.temp_c));
        }
        for n in &s.nets {
            let l = self.nets.entry(n.luid).or_default();
            l.send.push(n.send_bps);
            l.recv.push(n.recv_bps);
        }
        for g in s.gpus.iter().chain(&s.npus) {
            let l = self.gpus.entry(g.info.luid).or_default();
            l.load.push(g.load);
            l.dedicated.push(g.dedicated as f64);
            l.shared.push(g.shared as f64);
            l.temp.push(nan(g.temp_c));
            for e in &g.engines {
                l.engines.entry(e.name.to_string()).or_default().push(e.load);
            }
        }
        for b in &s.batteries {
            let l = self.batteries.entry(b.index).or_default();
            l.charge.push(b.percent);
            l.power.push(nan(b.rate_w.map(f64::abs)));
        }
        for x in taskmgr_core::sensors::collect(s) {
            let r = self.ranges.entry(sensor_key(&x)).or_insert((x.value, x.value));
            *r = (r.0.min(x.value), r.1.max(x.value));
        }
    }
}

pub fn sensor_key(s: &taskmgr_core::sensors::Sensor) -> String {
    format!("{}|{}|{:?}", s.device, s.name, s.unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_keep_the_newest_points() {
        let mut r = Ring::default();
        for i in 0..100 {
            r.push(i as f64);
        }
        assert_eq!((r.values().len(), r.values()[0], r.values()[POINTS - 1], r.max()), (POINTS, 39.0, 99.0, 99.0));
        r.push(f64::NAN);
        assert_eq!(r.min_max(), Some((40.0, 99.0)));
    }

    #[test]
    fn a_resource_runs_short_after_three_full_readings() {
        let mut l = Live::default();
        let mut s = Snapshot::default();
        s.cpu.load = 99.0;
        l.add(&s);
        l.add(&s);
        assert_eq!(l.short(), None);
        l.add(&s);
        assert_eq!(l.short(), Some(Short::Cpu));
        // One calm reading brings the average down again.
        s.cpu.load = 20.0;
        l.add(&s);
        assert_eq!(l.short(), None);
        (s.mem.total, s.mem.in_use) = (100, 97);
        for _ in 0..3 {
            l.add(&s);
        }
        assert_eq!(l.short(), Some(Short::Memory));
    }
}
