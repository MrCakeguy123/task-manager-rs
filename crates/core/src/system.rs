//! Takes one complete reading per interval on a background thread and hands it to the UI.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::apps::{group, AppGroup};
use crate::battery::{BatteryMonitor, BatterySample};
use crate::cpu::{CpuInfo, CpuMonitor, CpuSample};
use crate::disk::{DiskMonitor, DiskSample};
use crate::gpu::{GpuSample, GpuWorker};
use crate::helper::{CpuSensors, Frame, HelperLink};
use crate::history::History;
use crate::memory::{MemInfo, MemMonitor, MemSample};
use crate::names::{Names, APP_PREFIX};
use crate::network::{NetMonitor, NetSample};
use crate::process::{Proc, ProcMonitor};
use crate::services::Service;
use crate::util::{arc, unix_ms};

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub seq: u64,
    pub unix_ms: i64,
    /// Seconds since the previous reading.
    pub interval_s: f64,
    pub logical: usize,
    pub uptime_s: u64,
    pub cpu: CpuSample,
    pub cpu_info: Arc<CpuInfo>,
    pub cpu_sensors: CpuSensors,
    pub mem: MemSample,
    pub mem_info: Arc<MemInfo>,
    pub disks: Vec<DiskSample>,
    pub nets: Vec<NetSample>,
    pub gpus: Vec<GpuSample>,
    pub npus: Vec<GpuSample>,
    pub batteries: Vec<BatterySample>,
    pub procs: Vec<Proc>,
    pub groups: Vec<AppGroup>,
    pub services: Arc<Vec<Service>>,
    /// Present while the elevated helper is running.
    pub helper: Option<Arc<Frame>>,
}

impl Snapshot {
    pub fn cpu_temp(&self) -> Option<f64> {
        self.cpu_sensors.package_c.or(self.cpu_sensors.max_core_c)
    }
    pub fn proc_by_pid(&self, pid: u32) -> Option<&Proc> {
        self.procs.iter().find(|p| p.key.pid == pid)
    }
    /// Busiest disk, which is what the Disk column header shows.
    pub fn disk_active(&self) -> f64 {
        self.disks.iter().map(|d| d.active).fold(0.0, f64::max)
    }
    pub fn disk_read(&self) -> f64 {
        self.disks.iter().map(|d| d.read_bps).sum()
    }
    pub fn disk_write(&self) -> f64 {
        self.disks.iter().map(|d| d.write_bps).sum()
    }
    pub fn net_bps(&self) -> f64 {
        self.nets.iter().map(|n| n.send_bps + n.recv_bps).sum()
    }
    /// Use of the busiest adapter's link.
    pub fn net_percent(&self) -> f64 {
        let f = |n: &NetSample| if n.link_bps > 0 { n.send_bps.max(n.recv_bps) * 8.0 / n.link_bps as f64 * 100.0 } else { 0.0 };
        self.nets.iter().map(f).fold(0.0, f64::max).min(100.0)
    }
    pub fn gpu_load(&self) -> f64 {
        self.gpus.iter().map(|g| g.load).fold(0.0, f64::max)
    }
}

/// Every collector, usable directly from tests and the probe tool.
pub struct Collector {
    cpu: CpuMonitor,
    cpu_info: Arc<CpuInfo>,
    mem: MemMonitor,
    mem_info: Arc<MemInfo>,
    disks: DiskMonitor,
    nets: NetMonitor,
    gpu: GpuWorker,
    batteries: BatteryMonitor,
    pub procs: ProcMonitor,
    names: Names,
    helper: HelperLink,
    services: Arc<Vec<Service>>,
    services_at: Option<Instant>,
    seq: u64,
    last: Option<Instant>,
}

impl Collector {
    pub fn new() -> Self {
        let cpu = CpuMonitor::new();
        let mem = MemMonitor::new();
        let cpu_info = Arc::new(cpu.info.clone());
        let mem_info = Arc::new(mem.info.clone());
        let mut gpu = GpuWorker::start();
        gpu.begin();
        let mut procs = ProcMonitor::new(cpu_info.logical);
        let mut names = Names::new();
        // Baselines for every rate, and the names for the first list.
        if let Ok(list) = procs.sample() {
            for p in &list {
                name_key(p).map(|k| names.get(&k));
            }
        }
        Self {
            cpu_info,
            mem_info,
            cpu,
            mem,
            disks: DiskMonitor::new(),
            nets: NetMonitor::new(),
            gpu,
            batteries: BatteryMonitor::default(),
            procs,
            names,
            helper: HelperLink::start(),
            services: Arc::default(),
            services_at: None,
            seq: 0,
            last: None,
        }
    }

    pub fn sample(&mut self) -> Snapshot {
        self.gpu.begin();
        let now = Instant::now();
        let interval_s = self.last.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.last = Some(now);
        let first = self.seq == 0;
        self.seq += 1;

        if self.services_at.is_none_or(|t| t.elapsed() > Duration::from_millis(2500)) {
            self.services_at = Some(now);
            if let Ok(l) = crate::services::list() {
                self.services = Arc::new(l);
            }
        }
        let windows = crate::winenum::app_windows();
        if let Some(h) = self.helper.latest() {
            self.procs.learn(&h.owners);
        }
        let mut procs = self.procs.sample().unwrap_or_default();
        let cpu = self.cpu.sample().unwrap_or_default();
        let mut mem = self.mem.sample();
        let mut disks = self.disks.sample();
        let nets = self.nets.sample();
        let helper = self.helper.latest();
        let gpu = self.gpu.finish(Duration::from_millis(if first { 1500 } else { 250 }));
        let (npus, gpus): (Vec<_>, Vec<_>) = gpu.gpus.into_iter().partition(|g| g.info.npu);
        if first {
            self.names.settle(Duration::from_millis(600));
        }

        if let Some(h) = &helper {
            for d in disks.iter_mut().filter(|d| d.temp_c.is_none()) {
                d.temp_c = h.disk_c.get(&d.index).copied();
            }
        }

        let mut hung: HashMap<u32, bool> = HashMap::new();
        for w in &windows {
            *hung.entry(w.pid).or_default() |= w.hung;
        }
        for p in procs.iter_mut() {
            let facts = name_key(p).and_then(|k| self.names.get(&k));
            let file = p.meta.path.as_ref().and_then(|k| self.names.get(k));
            let described = facts.iter().chain(file.iter()).map(|f| f.description.clone()).find(|d| !d.is_empty());
            p.title = described.unwrap_or_else(|| p.name.clone());
            p.publisher = file.map(|f| f.company.clone()).unwrap_or_default();
            if &*p.name == "System" {
                p.title = arc("System");
                p.publisher = arc("Microsoft Corporation");
            }
            if &*p.name == "Memory Compression" {
                mem.compressed = p.working_set;
            }
            p.status.hung = hung.get(&p.key.pid).copied().unwrap_or(false);
            if let Some(g) = gpu.procs.get(&p.key.pid) {
                p.gpu = g.load;
                p.gpu_index = g.gpu;
                p.gpu_engine = g.engine.clone();
                p.gpu_dedicated = g.dedicated;
                p.gpu_shared = g.shared;
            }
            if let Some(h) = helper.as_ref().filter(|h| h.net_ok) {
                let (s, r) = h.net.get(&p.key.pid).copied().unwrap_or_default();
                p.net_send = Some(s);
                p.net_recv = Some(r);
            }
        }
        // Time spent in interrupts belongs to no process; Task Manager lists it as one.
        procs.push(Proc {
            key: crate::process::ProcKey { pid: u32::MAX, created: 0 },
            name: arc("System interrupts"),
            title: arc("System interrupts"),
            cpu: cpu.interrupts,
            meta: Arc::new(crate::process::ProcMeta { user: arc("SYSTEM"), arch: "", ..Default::default() }),
            ..Default::default()
        });
        let groups = group(&procs, &windows, &crate::services::by_pid(&self.services));
        Snapshot {
            seq: self.seq,
            unix_ms: unix_ms(),
            interval_s,
            logical: self.cpu_info.logical,
            uptime_s: unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000,
            cpu,
            cpu_info: self.cpu_info.clone(),
            cpu_sensors: helper.as_ref().map(|h| h.cpu.clone()).unwrap_or_default(),
            mem,
            mem_info: self.mem_info.clone(),
            disks,
            nets,
            gpus,
            npus,
            batteries: self.batteries.sample(),
            procs,
            groups,
            services: self.services.clone(),
            helper,
        }
    }
}

/// Store apps are named by their application ID, everything else by its file.
fn name_key(p: &Proc) -> Option<Arc<str>> {
    match &p.meta.aumid {
        Some(a) => Some(arc(&format!("{APP_PREFIX}{a}"))),
        None => p.meta.path.clone(),
    }
}

enum Cmd {
    /// `None` pauses.
    Interval(Option<Duration>),
    Refresh,
    Quit,
}

/// The background thread that owns the collectors.
pub struct Sampler {
    cmd: Sender<Cmd>,
    gui_objects: Arc<AtomicBool>,
    pub history: Arc<RwLock<History>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    pub fn start(interval: Option<Duration>, history_dir: PathBuf, deliver: impl Fn(Arc<Snapshot>) + Send + 'static) -> Self {
        let (cmd, rx) = channel();
        let gui_objects = Arc::new(AtomicBool::new(false));
        let history = Arc::new(RwLock::new(History::load(&history_dir)));
        let (gui, hist) = (gui_objects.clone(), history.clone());
        let thread = std::thread::Builder::new()
            .name("sampler".into())
            .spawn(move || {
                let mut interval = interval;
                let mut c = Collector::new();
                // A short first interval, so the window shows real rates straight away.
                std::thread::sleep(Duration::from_millis(150));
                let mut next = Instant::now();
                loop {
                    let wait = match interval {
                        Some(_) => next.saturating_duration_since(Instant::now()),
                        None if c.seq == 0 => Duration::ZERO,
                        None => Duration::from_secs(3600),
                    };
                    match rx.recv_timeout(wait) {
                        Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(Cmd::Interval(i)) => {
                            interval = i;
                            next = Instant::now() + i.unwrap_or_default();
                            continue;
                        }
                        Ok(Cmd::Refresh) => {}
                        Err(RecvTimeoutError::Timeout) if interval.is_none() && c.seq > 0 => continue,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    c.procs.want_gui_objects = gui.load(Ordering::Relaxed);
                    let s = Arc::new(c.sample());
                    if s.seq > 1 {
                        if let Ok(mut h) = hist.write() {
                            h.add(&s);
                        }
                    }
                    deliver(s);
                    let step = interval.unwrap_or(Duration::from_secs(1));
                    next += step;
                    if next < Instant::now() {
                        next = Instant::now() + step;
                    }
                }
                if let Ok(mut h) = hist.write() {
                    h.flush();
                }
            })
            .ok();
        Self { cmd, gui_objects, history, thread }
    }

    pub fn set_interval(&self, i: Option<Duration>) {
        let _ = self.cmd.send(Cmd::Interval(i));
    }
    pub fn refresh(&self) {
        let _ = self.cmd.send(Cmd::Refresh);
    }
    pub fn want_gui_objects(&self, on: bool) {
        self.gui_objects.store(on, Ordering::Relaxed);
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.cmd.send(Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
