//! GPUs: engine load, memory, clocks, temperature and per-process use.
//!
//! Load and memory come from the same Windows counters Task Manager uses, so every vendor
//! works. NVML adds clocks, power and fan speed on NVIDIA cards.

use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
use nvml_wrapper::Nvml;
use windows::core::{s, w, Interface, PCSTR};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERADDRESS, D3DKMT_ADAPTERINFO,
    D3DKMT_ADAPTERREGISTRYINFO, D3DKMT_ENUMADAPTERS3, D3DKMT_SEGMENTSIZEINFO,
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
    KMTQAITYPE_ADAPTERADDRESS, KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_ADAPTERTYPE,
    KMTQAITYPE_GETSEGMENTSIZE, KMTQUERYADAPTERINFOTYPE,
};
use windows::Win32::Foundation::{LUID, NTSTATUS};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::util::{arc, reg_string, Pdh, RegKey};

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub luid: i64,
    /// A chip for AI work without any graphics.
    pub npu: bool,
    pub dedicated_total: u64,
    pub shared_total: u64,
    pub driver_version: String,
    pub driver_date: String,
    pub directx: String,
    pub location: String,
    pub bus: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Engine {
    pub name: Arc<str>,
    pub load: f64,
}

#[derive(Clone, Debug, Default)]
pub struct GpuSample {
    /// Switched off to save power, so it was not asked for readings.
    pub asleep: bool,
    pub info: Arc<GpuInfo>,
    /// Load of the busiest engine.
    pub load: f64,
    pub engines: Vec<Engine>,
    pub dedicated: u64,
    pub shared: u64,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub fan_percent: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub core_mhz: Option<f64>,
    pub mem_mhz: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct ProcGpu {
    pub load: f64,
    pub gpu: u8,
    pub engine: Arc<str>,
    pub dedicated: u64,
    pub shared: u64,
}

#[derive(Clone, Debug, Default)]
pub struct GpuFrame {
    pub gpus: Vec<GpuSample>,
    pub procs: HashMap<u32, ProcGpu>,
}

/// Runs the collector on its own thread, because the GPU counters can stall while a driver is busy.
pub struct GpuWorker {
    ask: SyncSender<()>,
    frames: Receiver<GpuFrame>,
    last: GpuFrame,
    waiting: bool,
}

impl GpuWorker {
    pub fn start() -> Self {
        let (ask, asked) = sync_channel::<()>(1);
        let (tx, frames) = sync_channel::<GpuFrame>(1);
        let _ = std::thread::Builder::new().name("gpu".into()).spawn(move || {
            let mut m = GpuMonitor::new();
            while asked.recv().is_ok() {
                if tx.send(m.sample()).is_err() {
                    break;
                }
            }
        });
        Self { ask, frames, last: GpuFrame::default(), waiting: false }
    }

    /// Starts a reading; `finish` collects it.
    pub fn begin(&mut self) {
        if !self.waiting {
            self.waiting = self.ask.try_send(()).is_ok();
        }
    }

    /// The reading started by `begin`, or the previous one if the driver is slow.
    pub fn finish(&mut self, wait: Duration) -> GpuFrame {
        if self.waiting {
            if let Ok(f) = self.frames.recv_timeout(wait) {
                self.last = f;
                self.waiting = false;
            }
        }
        self.last.clone()
    }
}

struct Adapter {
    info: Arc<GpuInfo>,
    kmt: u32,
    nvml: Option<u32>,
}

impl Adapter {
    fn nvidia(&self) -> bool {
        self.info.name.contains("NVIDIA")
    }
}

/// Laptops switch their second graphics chip off while nothing uses it. Asking NVIDIA's library for
/// readings would switch it on again and drain the battery, so it is only asked while it works.
struct Rest {
    may_sleep: bool,
    busy_at: Option<Instant>,
}

impl Rest {
    const AFTER: Duration = Duration::from_secs(15);

    fn awake(&mut self, load: f64, now: Instant) -> bool {
        if load >= 0.5 {
            self.busy_at = Some(now);
        }
        !self.may_sleep || self.busy_at.is_some_and(|t| now.duration_since(t) < Self::AFTER)
    }
}

struct GpuMonitor {
    adapters: Vec<Adapter>,
    rest: Rest,
    nvml: Option<Nvml>,
    /// This PC has no NVIDIA library, so there is no point in trying again.
    no_nvml: bool,
    pdh: Option<Pdh>,
    engine: Option<PDH_HCOUNTER>,
    proc_ded: Option<PDH_HCOUNTER>,
    proc_shared: Option<PDH_HCOUNTER>,
    ded: Option<PDH_HCOUNTER>,
    shared: Option<PDH_HCOUNTER>,
    names: HashMap<String, Arc<str>>,
}

fn luid_i64(l: LUID) -> i64 {
    ((l.HighPart as i64) << 32) | l.LowPart as i64
}

/// Parts of "pid_12_luid_0x0_0xD3A5_phys_0_eng_3_engtype_VideoDecode".
#[derive(Debug, PartialEq)]
pub struct Instance<'a> {
    pub pid: Option<u32>,
    pub luid: i64,
    pub engine: Option<u32>,
    pub kind: &'a str,
}

pub fn parse_instance(s: &str) -> Option<Instance<'_>> {
    let (pid, rest) = match s.strip_prefix("pid_") {
        Some(r) => {
            let (p, r) = r.split_once('_')?;
            (Some(p.parse().ok()?), r)
        }
        None => (None, s),
    };
    let rest = rest.strip_prefix("luid_0x")?;
    let (hi, rest) = rest.split_once("_0x")?;
    let (lo, rest) = rest.split_once('_')?;
    let luid = (i64::from_str_radix(hi, 16).ok()? << 32) | i64::from_str_radix(lo, 16).ok()?;
    let (engine, kind) = match rest.split_once("eng_") {
        Some((_, r)) => {
            let (n, r) = r.split_once('_')?;
            (Some(n.parse().ok()?), r.strip_prefix("engtype_").unwrap_or(""))
        }
        None => (None, ""),
    };
    Some(Instance { pid, luid, engine, kind })
}

/// "VideoDecode" -> "Video Decode"; names that already have spaces or underscores stay as they are.
fn pretty_engine(kind: &str) -> String {
    if kind.is_empty() {
        return "Other".into();
    }
    if kind.contains([' ', '_']) || kind == "3D" {
        return kind.replace('_', " ");
    }
    let mut out = String::with_capacity(kind.len() + 2);
    let mut prev_lower = false;
    for c in kind.chars() {
        if c.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_lowercase();
        out.push(c);
    }
    out
}

impl GpuMonitor {
    fn new() -> Self {
        let pdh = Pdh::new();
        let add = |s: &str| pdh.as_ref().and_then(|p| p.add(s));
        let engine = add("\\GPU Engine(*)\\Utilization Percentage");
        let proc_ded = add("\\GPU Process Memory(*)\\Dedicated Usage");
        let proc_shared = add("\\GPU Process Memory(*)\\Shared Usage");
        let ded = add("\\GPU Adapter Memory(*)\\Dedicated Usage");
        let shared = add("\\GPU Adapter Memory(*)\\Shared Usage");
        if let Some(p) = &pdh {
            p.collect();
        }
        let mut adapters = adapters();
        let cards = adapters.len();
        adapters.extend(npus(&adapters));
        let rest = Rest { may_sleep: cards > 1 && crate::util::is_laptop(), busy_at: None };
        Self { adapters, rest, nvml: None, no_nvml: false, pdh, engine, proc_ded, proc_shared, ded, shared, names: HashMap::new() }
    }

    /// Connects to NVIDIA's library and matches its cards with the adapters.
    fn connect(&mut self) {
        let Ok(n) = Nvml::init() else {
            self.no_nvml = true;
            return;
        };
        for i in 0..n.device_count().unwrap_or(0) {
            if let Some(pci) = n.device_by_index(i).ok().and_then(|d| d.pci_info().ok()) {
                for a in self.adapters.iter_mut().filter(|a| a.info.bus == pci.bus) {
                    a.nvml = Some(i);
                }
            }
        }
        self.nvml = Some(n);
    }

    fn sample(&mut self) -> GpuFrame {
        let mut frame = GpuFrame::default();
        let index: HashMap<i64, usize> = self.adapters.iter().enumerate().map(|(i, a)| (a.info.luid, i)).collect();
        let mut engines: Vec<HashMap<u32, (Arc<str>, f64)>> = vec![HashMap::new(); self.adapters.len()];
        let mut mem = vec![(0u64, 0u64); self.adapters.len()];
        let names = &mut self.names;
        let npu: Vec<bool> = self.adapters.iter().map(|a| a.info.npu).collect();
        if let Some(p) = self.pdh.as_mut() {
            p.collect();
            // A process can use one engine through several contexts, so sum per engine first.
            let mut use_: HashMap<(u32, u8, u32), (Arc<str>, f64)> = HashMap::new();
            p.each(self.engine, |name, v| {
                let Some(i) = parse_instance(name) else { return };
                let (Some(&a), Some(eng)) = (index.get(&i.luid), i.engine) else { return };
                let label = match names.get(i.kind) {
                    Some(l) => l.clone(),
                    None => names.entry(i.kind.to_string()).or_insert_with(|| arc(&pretty_engine(i.kind))).clone(),
                };
                engines[a].entry(eng).or_insert_with(|| (label.clone(), 0.0)).1 += v.max(0.0);
                if let (Some(pid), true, false) = (i.pid, v > 0.0, npu[a]) {
                    use_.entry((pid, a as u8, eng)).or_insert_with(|| (label, 0.0)).1 += v;
                }
            });
            for ((pid, a, _), (label, v)) in use_ {
                let e = frame.procs.entry(pid).or_default();
                if v > e.load {
                    (e.load, e.gpu, e.engine) = (v.min(100.0), a, label);
                }
            }
            p.each(self.proc_ded, |name, v| {
                if let Some(Instance { pid: Some(pid), .. }) = parse_instance(name) {
                    frame.procs.entry(pid).or_default().dedicated += v.max(0.0) as u64;
                }
            });
            p.each(self.proc_shared, |name, v| {
                if let Some(Instance { pid: Some(pid), .. }) = parse_instance(name) {
                    frame.procs.entry(pid).or_default().shared += v.max(0.0) as u64;
                }
            });
            p.each(self.ded, |name, v| {
                if let Some(&a) = parse_instance(name).and_then(|i| index.get(&i.luid)) {
                    mem[a].0 += v.max(0.0) as u64;
                }
            });
            p.each(self.shared, |name, v| {
                if let Some(&a) = parse_instance(name).and_then(|i| index.get(&i.luid)) {
                    mem[a].1 += v.max(0.0) as u64;
                }
            });
        }
        let busiest = |l: &HashMap<u32, (Arc<str>, f64)>| l.values().map(|e| e.1).fold(0.0, f64::max);
        let load = self.adapters.iter().zip(&engines).filter(|(a, _)| a.nvidia()).map(|(_, l)| busiest(l)).fold(0.0, f64::max);
        let awake = self.rest.awake(load, Instant::now());
        if !awake {
            self.nvml = None;
        } else if self.nvml.is_none() && !self.no_nvml {
            self.connect();
        }
        for (i, a) in self.adapters.iter().enumerate() {
            let mut list: Vec<(u32, Engine)> = engines[i]
                .drain()
                .map(|(n, (name, load))| (n, Engine { name, load: load.min(100.0) }))
                .collect();
            list.sort_by_key(|e| e.0);
            let mut g = GpuSample {
                info: a.info.clone(),
                load: list.iter().map(|e| e.1.load).fold(0.0, f64::max),
                engines: merge_engines(list.into_iter().map(|e| e.1)),
                dedicated: mem[i].0,
                shared: mem[i].1,
                asleep: !awake && a.nvidia(),
                ..Default::default()
            };
            perf_data(a.kmt, &mut g);
            if let Some(dev) = a.nvml.and_then(|n| self.nvml.as_ref()?.device_by_index(n).ok()) {
                g.temp_c = dev.temperature(TemperatureSensor::Gpu).ok().map(|v| v as f64).or(g.temp_c);
                g.power_w = dev.power_usage().ok().map(|v| v as f64 / 1000.0);
                g.power_limit_w = dev.enforced_power_limit().ok().map(|v| v as f64 / 1000.0);
                g.fan_percent = dev.fan_speed(0).ok().map(|v| v as f64);
                g.core_mhz = dev.clock_info(Clock::Graphics).ok().map(|v| v as f64);
                g.mem_mhz = dev.clock_info(Clock::Memory).ok().map(|v| v as f64);
            }
            frame.gpus.push(g);
        }
        frame
    }
}

/// Engines of the same type are shown once, at the load of the busiest one.
fn merge_engines(list: impl Iterator<Item = Engine>) -> Vec<Engine> {
    let mut out: Vec<Engine> = Vec::new();
    for e in list {
        match out.iter_mut().find(|o| o.name == e.name) {
            Some(o) => o.load = o.load.max(e.load),
            None => out.push(e),
        }
    }
    let rank = |n: &str| match n {
        "3D" => 0,
        "Copy" => 1,
        "Video Encode" => 2,
        "Video Decode" => 3,
        _ => 4,
    };
    out.sort_by_key(|e| rank(&e.name));
    out
}

fn kmt_query<T: Default>(handle: u32, ty: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
    let mut data = T::default();
    let mut q = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle,
        Type: ty,
        pPrivateDriverData: (&mut data as *mut T).cast(),
        PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
    };
    unsafe { D3DKMTQueryAdapterInfo(&mut q) }.is_ok().then_some(data)
}

fn perf_data(kmt: u32, g: &mut GpuSample) {
    if kmt == 0 {
        return;
    }
    if let Some(p) = kmt_query::<D3DKMT_ADAPTER_PERFDATA>(kmt, KMTQAITYPE_ADAPTERPERFDATA) {
        // Temperature is in tenths of a degree.
        if p.Temperature > 0 {
            g.temp_c = Some(p.Temperature as f64 / 10.0);
        }
        if p.FanRPM > 0 {
            g.fan_rpm = Some(p.FanRPM as f64);
        }
    }
}

fn adapters() -> Vec<Adapter> {
    let mut out: Vec<Adapter> = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            // Flag 2 = software adapter (Microsoft Basic Render Driver).
            let luid = luid_i64(d.AdapterLuid);
            if d.Flags & 2 != 0 || out.iter().any(|o| o.info.luid == luid) {
                continue;
            }
            let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: d.AdapterLuid, ..Default::default() };
            let kmt = if D3DKMTOpenAdapterFromLuid(&mut open).is_ok() { open.hAdapter } else { 0 };
            let addr = (kmt != 0).then(|| kmt_query::<D3DKMT_ADAPTERADDRESS>(kmt, KMTQAITYPE_ADAPTERADDRESS)).flatten();
            let name = crate::util::from_wide(&d.Description);
            let (driver_version, driver_date) = driver_facts(DISPLAY_CLASS, &name);
            let bus = addr.map(|a| a.BusNumber).unwrap_or(u32::MAX);
            out.push(Adapter {
                kmt,
                nvml: None,
                info: Arc::new(GpuInfo {
                    luid,
                    npu: false,
                    dedicated_total: d.DedicatedVideoMemory as u64,
                    shared_total: d.SharedSystemMemory as u64,
                    driver_version,
                    driver_date,
                    directx: directx_level(&a),
                    location: addr
                        .map(|a| format!("PCI bus {}, device {}, function {}", a.BusNumber, a.DeviceNumber, a.FunctionNumber))
                        .unwrap_or_default(),
                    bus,
                    name,
                }),
            });
        }
    }
    // Virtual displays, such as Parsec's, show up under the name of the card that draws for them.
    let cards: Vec<(String, u32)> = out.iter().map(|a| (a.info.name.clone(), a.info.bus)).collect();
    let mut i = 0;
    out.retain(|a| {
        let keep = !borrowed(&cards, i);
        i += 1;
        if !keep && a.kmt != 0 {
            unsafe {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.kmt });
            }
        }
        keep
    });
    out
}

/// Chips for AI work. They have no graphics, so DXGI does not list them.
fn npus(known: &[Adapter]) -> Vec<Adapter> {
    /// `ComputeOnly` in D3DKMT_ADAPTERTYPE.
    const COMPUTE_ONLY: u32 = 1 << 11;
    let mut list = vec![D3DKMT_ADAPTERINFO::default(); 32];
    let mut e = D3DKMT_ENUMADAPTERS3 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr(), ..Default::default() };
    // Without this wish Windows leaves such chips out.
    e.Filter.Value = 1;
    // Looked up while running, so that a Windows without this function still starts the program.
    let f = unsafe { LoadLibraryW(w!("gdi32.dll")).ok().and_then(|m| GetProcAddress(m, s!("D3DKMTEnumAdapters3"))) };
    let Some(f) = f else { return Vec::new() };
    let enumerate: unsafe extern "system" fn(*mut D3DKMT_ENUMADAPTERS3) -> NTSTATUS = unsafe { std::mem::transmute(f) };
    if !unsafe { enumerate(&mut e) }.is_ok() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for a in list.iter().take(e.NumAdapters as usize) {
        let kind: u32 = kmt_query(a.hAdapter, KMTQAITYPE_ADAPTERTYPE).unwrap_or(0);
        let luid = luid_i64(a.AdapterLuid);
        if kind & COMPUTE_ONLY == 0 || known.iter().any(|k| k.info.luid == luid) {
            unsafe {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter });
            }
            continue;
        }
        let name = kmt_query::<D3DKMT_ADAPTERREGISTRYINFO>(a.hAdapter, KMTQAITYPE_ADAPTERREGISTRYINFO).map(|r| crate::util::from_wide(&r.AdapterString)).unwrap_or_default();
        // These chips often leave the name to their driver's entry.
        let name = if name.is_empty() { first_device(COMPUTE_CLASS).unwrap_or_else(|| "Neural processor".into()) } else { name };
        let size = kmt_query::<D3DKMT_SEGMENTSIZEINFO>(a.hAdapter, KMTQAITYPE_GETSEGMENTSIZE).unwrap_or_default();
        let place = kmt_query::<D3DKMT_ADAPTERADDRESS>(a.hAdapter, KMTQAITYPE_ADAPTERADDRESS);
        let (driver_version, driver_date) = driver_facts(COMPUTE_CLASS, &name);
        out.push(Adapter {
            kmt: a.hAdapter,
            nvml: None,
            info: Arc::new(GpuInfo {
                name,
                luid,
                npu: true,
                dedicated_total: size.DedicatedVideoMemorySize,
                shared_total: size.SharedSystemMemorySize,
                driver_version,
                driver_date,
                location: place.map(|a| format!("PCI bus {}, device {}, function {}", a.BusNumber, a.DeviceNumber, a.FunctionNumber)).unwrap_or_default(),
                // Never matched with an NVIDIA card.
                bus: u32::MAX,
                ..Default::default()
            }),
        });
    }
    out
}

/// Whether entry `i` has no place on the PCI bus while a real card of the same name does.
fn borrowed(cards: &[(String, u32)], i: usize) -> bool {
    let (name, bus) = &cards[i];
    *bus == u32::MAX && cards.iter().any(|(n, b)| n == name && *b != u32::MAX)
}

impl Drop for GpuMonitor {
    fn drop(&mut self) {
        for a in &self.adapters {
            if a.kmt != 0 {
                unsafe {
                    let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.kmt });
                }
            }
        }
    }
}

const DISPLAY_CLASS: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";
const COMPUTE_CLASS: &str = "{f01a9d53-3ff6-48d2-9f97-c8a7004be10c}";

/// Name of the first device in a driver class.
fn first_device(class: &str) -> Option<String> {
    let class = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{class}");
    let k = RegKey::open(HKEY_LOCAL_MACHINE, &class, Default::default())?;
    k.subkeys().iter().find_map(|s| reg_string(HKEY_LOCAL_MACHINE, &format!("{class}\\{s}"), "DriverDesc"))
}

fn driver_facts(class: &str, name: &str) -> (String, String) {
    let class = &format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{class}");
    let Some(k) = RegKey::open(HKEY_LOCAL_MACHINE, class, Default::default()) else { return Default::default() };
    for sub in k.subkeys() {
        let path = format!("{class}\\{sub}");
        if reg_string(HKEY_LOCAL_MACHINE, &path, "DriverDesc").as_deref() == Some(name) {
            return (
                reg_string(HKEY_LOCAL_MACHINE, &path, "DriverVersion").unwrap_or_default(),
                reg_string(HKEY_LOCAL_MACHINE, &path, "DriverDate").unwrap_or_default(),
            );
        }
    }
    Default::default()
}

/// "12 (FL 12.2)", tested without creating a device.
fn directx_level(adapter: &IDXGIAdapter1) -> String {
    type Create = unsafe extern "system" fn(*mut std::ffi::c_void, i32, *const windows::core::GUID, *mut *mut std::ffi::c_void) -> i32;
    unsafe {
        let Ok(lib) = LoadLibraryW(windows::core::w!("d3d12.dll")) else { return String::new() };
        let Some(f) = GetProcAddress(lib, PCSTR(c"D3D12CreateDevice".as_ptr().cast())) else { return String::new() };
        let create: Create = std::mem::transmute(f);
        // IID_ID3D12Device
        let iid = windows::core::GUID::from_u128(0x189819f1_1db6_4b57_be54_1821339b85f7);
        for (level, text) in [(0xc200, "12.2"), (0xc100, "12.1"), (0xc000, "12.0"), (0xb100, "11.1"), (0xb000, "11.0")] {
            if create(adapter.as_raw(), level, &iid, std::ptr::null_mut()) >= 0 {
                return format!("12 (FL {text})");
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_displays_do_not_repeat_their_card() {
        let c = |n: &str, b| (n.to_string(), b);
        // As listed on a laptop with Parsec.
        let cards = [c("RTX 5050", u32::MAX), c("Radeon 760M", 101), c("RTX 5050", 1)];
        assert_eq!([0, 1, 2].map(|i| borrowed(&cards, i)), [true, false, false]);
        // Two equal cards are both real, and a virtual machine's only card stays.
        let cards = [c("RTX 5050", 1), c("RTX 5050", 2), c("Hyper-V", u32::MAX)];
        assert_eq!([0, 1, 2].map(|i| borrowed(&cards, i)), [false; 3]);
    }

    #[test]
    fn an_unused_second_chip_is_left_alone() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let mut r = Rest { may_sleep: true, busy_at: None };
        assert!(!r.awake(0.0, at(0)));
        assert!(r.awake(12.0, at(1)));
        assert!(r.awake(0.0, at(10)));
        assert!(!r.awake(0.0, at(17)));
        // A desktop's card never sleeps.
        assert!(Rest { may_sleep: false, busy_at: None }.awake(0.0, t));
    }

    #[test]
    fn counter_instances_are_parsed() {
        let i = parse_instance("pid_9216_luid_0x00000000_0x0000D3A5_phys_0_eng_3_engtype_VideoDecode").unwrap();
        assert_eq!(i, Instance { pid: Some(9216), luid: 0xD3A5, engine: Some(3), kind: "VideoDecode" });
        let i = parse_instance("luid_0x00000001_0x0000D3A5_phys_0").unwrap();
        assert_eq!((i.pid, i.luid, i.engine), (None, 0x1_0000_D3A5, None));
        let i = parse_instance("pid_4_luid_0x00000000_0x00000001_phys_0_eng_12_engtype_").unwrap();
        assert_eq!((i.engine, i.kind), (Some(12), ""));
        assert_eq!(parse_instance("_Total"), None);
    }

    #[test]
    fn engine_names_read_well() {
        assert_eq!(pretty_engine("VideoDecode"), "Video Decode");
        assert_eq!(pretty_engine("3D"), "3D");
        assert_eq!(pretty_engine("Compute_0"), "Compute 0");
        assert_eq!(pretty_engine("High Priority 3D"), "High Priority 3D");
    }

    #[test]
    fn engines_of_one_type_merge_to_the_busiest() {
        let e = |n: &str, l| Engine { name: arc(n), load: l };
        let m = merge_engines([e("Copy", 5.0), e("3D", 10.0), e("Copy", 9.0)].into_iter());
        assert_eq!(m.iter().map(|e| (&*e.name, e.load)).collect::<Vec<_>>(), [("3D", 10.0), ("Copy", 9.0)]);
    }
}
