//! CPU sampling: per-core load, real clock speed and static facts.
//!
//! Clock speed comes from `nominal MHz x % Processor Performance`, computed per core. The
//! `Processor Frequency` counter, which Task Manager shows, stays at the nominal clock on
//! current Windows 11 builds, so it is never used as a speed reading here.

use std::collections::HashMap;

use anyhow::Result;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessorPerformanceInformation};
use windows::Win32::Foundation::STATUS_SUCCESS;
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation, PROCESSOR_POWER_INFORMATION};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, RelationAll, RelationCache, RelationProcessorCore, RelationProcessorPackage,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{IsProcessorFeaturePresent, PROCESSOR_FEATURE_ID};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION;

use crate::util::{reg_dword, reg_string, Pdh};

#[derive(Clone, Debug, Default)]
pub struct CpuInfo {
    pub name: String,
    pub base_mhz: u32,
    pub sockets: u32,
    pub cores: u32,
    pub logical: usize,
    /// Physical performance / efficiency cores. `e_cores` is 0 on non-hybrid CPUs.
    pub p_cores: u32,
    pub e_cores: u32,
    pub l1_bytes: u64,
    pub l2_bytes: u64,
    pub l3_bytes: u64,
    pub virtualization: bool,
    pub hypervisor: bool,
    /// Nominal clock per logical processor.
    pub nominal_mhz: Vec<u32>,
    /// True for logical processors that sit on an efficiency core.
    pub is_ecore: Vec<bool>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Times {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
}

#[derive(Clone, Debug, Default)]
pub struct CpuSample {
    /// Busy time across every logical processor, 0..100.
    pub load: f64,
    pub kernel: f64,
    /// Interrupt and DPC time, the "System interrupts" row.
    pub interrupts: f64,
    pub cores: Vec<f64>,
    pub core_kernel: Vec<f64>,
    /// Real clock per logical processor.
    pub core_mhz: Vec<f64>,
    /// Load-weighted real clock.
    pub mhz: f64,
    pub p_mhz: Option<f64>,
    pub e_mhz: Option<f64>,
}

pub struct CpuMonitor {
    pub info: CpuInfo,
    last: Vec<Times>,
    pdh: Option<Pdh>,
    perf: Option<PDH_HCOUNTER>,
}

unsafe impl Send for CpuMonitor {}

impl CpuMonitor {
    pub fn new() -> Self {
        let info = cpu_info();
        let pdh = Pdh::new();
        let perf = pdh.as_ref().and_then(|p| p.add("\\Processor Information(*)\\% Processor Performance"));
        if let Some(p) = &pdh {
            p.collect();
        }
        let last = read_times(info.logical).unwrap_or_default();
        Self { info, last, pdh, perf }
    }

    pub fn sample(&mut self) -> Result<CpuSample> {
        let cur = read_times(self.info.logical)?;
        let mut s = CpuSample::default();
        let (mut busy_sum, mut kern_sum, mut int_sum, mut total_sum) = (0.0, 0.0, 0.0, 0.0);
        for (i, c) in cur.iter().enumerate() {
            let p = self.last.get(i).copied().unwrap_or(*c);
            // Kernel time includes idle time.
            let idle = (c.idle - p.idle).max(0) as f64;
            let kernel = ((c.kernel - p.kernel).max(0) as f64 - idle).max(0.0);
            let user = (c.user - p.user).max(0) as f64;
            let int = ((c.dpc - p.dpc) + (c.interrupt - p.interrupt)).max(0) as f64;
            let total = idle + kernel + user;
            let pct = |v: f64| if total > 0.0 { (v / total * 100.0).clamp(0.0, 100.0) } else { 0.0 };
            s.cores.push(pct(kernel + user));
            s.core_kernel.push(pct(kernel));
            busy_sum += kernel + user;
            kern_sum += kernel;
            int_sum += int;
            total_sum += total;
        }
        if total_sum > 0.0 {
            s.load = busy_sum / total_sum * 100.0;
            s.kernel = kern_sum / total_sum * 100.0;
            s.interrupts = int_sum / total_sum * 100.0;
        }
        self.last = cur;
        self.clocks(&mut s);
        Ok(s)
    }

    fn clocks(&mut self, s: &mut CpuSample) {
        let n = self.info.logical;
        let mut perf: HashMap<usize, f64> = HashMap::with_capacity(n);
        let mut group_sizes: Vec<usize> = Vec::new();
        if let Some(p) = self.pdh.as_mut() {
            p.collect();
            let mut raw: Vec<(usize, usize, f64)> = Vec::with_capacity(n);
            p.each(self.perf, |name, v| {
                // Instances look like "group,index"; "_Total" rows do not parse.
                let mut it = name.split(',');
                if let (Some(Ok(g)), Some(Ok(i))) = (it.next().map(str::parse::<usize>), it.next().map(str::parse::<usize>)) {
                    raw.push((g, i, v));
                }
            });
            for (g, i, _) in &raw {
                if group_sizes.len() <= *g {
                    group_sizes.resize(*g + 1, 0);
                }
                group_sizes[*g] = group_sizes[*g].max(*i + 1);
            }
            for (g, i, v) in raw {
                let base: usize = group_sizes[..g].iter().sum();
                perf.insert(base + i, v);
            }
        }
        s.core_mhz = (0..n)
            .map(|i| {
                let nominal = self.info.nominal_mhz.get(i).copied().unwrap_or(self.info.base_mhz) as f64;
                nominal * perf.get(&i).copied().filter(|v| *v > 0.0).unwrap_or(100.0) / 100.0
            })
            .collect();
        // Weight by load so the figure describes the cores that are doing the work.
        let weighted = |keep: &dyn Fn(usize) -> bool| -> Option<f64> {
            let (mut num, mut den) = (0.0, 0.0);
            for i in (0..n).filter(|i| keep(*i)) {
                let w = s.cores.get(i).copied().unwrap_or(0.0) + 0.5;
                num += w * s.core_mhz[i];
                den += w;
            }
            (den > 0.0).then_some(num / den)
        };
        let ecore = |i: usize| self.info.is_ecore.get(i).copied().unwrap_or(false);
        let mhz = weighted(&|_| true).unwrap_or(self.info.base_mhz as f64);
        let (p, e) = if self.info.e_cores > 0 {
            (weighted(&|i| !ecore(i)), weighted(&|i| ecore(i)))
        } else {
            (None, None)
        };
        (s.mhz, s.p_mhz, s.e_mhz) = (mhz, p, e);
    }
}

fn read_times(count: usize) -> Result<Vec<Times>> {
    let mut buf = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); count.max(1)];
    let mut need = 0u32;
    let st = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf[..]) as u32,
            &mut need,
        )
    };
    if st != STATUS_SUCCESS {
        anyhow::bail!("processor times unavailable: 0x{:08X}", st.0);
    }
    Ok(buf
        .iter()
        .map(|x| Times {
            idle: x.IdleTime,
            kernel: x.KernelTime,
            user: x.UserTime,
            // Reserved1 is { DpcTime, InterruptTime }.
            dpc: x.Reserved1[0],
            interrupt: x.Reserved1[1],
        })
        .collect())
}

fn cpu_info() -> CpuInfo {
    let key = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";
    let mut i = CpuInfo {
        name: reg_string(HKEY_LOCAL_MACHINE, key, "ProcessorNameString").unwrap_or_else(|| "CPU".into()).trim().to_string(),
        base_mhz: reg_dword(HKEY_LOCAL_MACHINE, key, "~MHz").unwrap_or(0),
        ..Default::default()
    };
    unsafe {
        let mut len = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut len);
        let mut buf = vec![0u64; len as usize / 8 + 1];
        if GetLogicalProcessorInformationEx(RelationAll, Some(buf.as_mut_ptr().cast()), &mut len).is_ok() {
            let base = buf.as_ptr() as *const u8;
            let mut off = 0usize;
            let mut cores: Vec<(u8, u16, usize)> = Vec::new();
            while off < len as usize {
                let r = &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
                if r.Size == 0 {
                    break;
                }
                if r.Relationship == RelationProcessorCore {
                    let p = &r.Anonymous.Processor;
                    let g = p.GroupMask[0];
                    cores.push((p.EfficiencyClass, g.Group, g.Mask));
                } else if r.Relationship == RelationProcessorPackage {
                    i.sockets += 1;
                } else if r.Relationship == RelationCache {
                    let c = &r.Anonymous.Cache;
                    match c.Level {
                        1 => i.l1_bytes += c.CacheSize as u64,
                        2 => i.l2_bytes += c.CacheSize as u64,
                        3 => i.l3_bytes += c.CacheSize as u64,
                        _ => {}
                    }
                }
                off += r.Size as usize;
            }
            i.cores = cores.len() as u32;
            i.logical = cores.iter().map(|c| c.2.count_ones() as usize).sum();
            let top = cores.iter().map(|c| c.0).max().unwrap_or(0);
            let low = cores.iter().map(|c| c.0).min().unwrap_or(0);
            i.is_ecore = vec![false; i.logical];
            if top != low {
                for (class, group, mask) in &cores {
                    if *class == top {
                        i.p_cores += 1;
                        continue;
                    }
                    i.e_cores += 1;
                    for bit in 0..64usize {
                        if mask & (1usize << bit) != 0 {
                            if let Some(slot) = i.is_ecore.get_mut(*group as usize * 64 + bit) {
                                *slot = true;
                            }
                        }
                    }
                }
            } else {
                i.p_cores = i.cores;
            }
        }
        if i.logical == 0 {
            i.logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        }
        let mut ppi = vec![PROCESSOR_POWER_INFORMATION::default(); i.logical];
        let bytes = std::mem::size_of_val(&ppi[..]) as u32;
        let st = CallNtPowerInformation(ProcessorInformation, None, 0, Some(ppi.as_mut_ptr().cast()), bytes);
        i.nominal_mhz = if st == STATUS_SUCCESS {
            ppi.iter().map(|p| if p.MaxMhz > 0 { p.MaxMhz } else { i.base_mhz }).collect()
        } else {
            vec![i.base_mhz; i.logical]
        };
        // PF_VIRT_FIRMWARE_ENABLED reads false while a hypervisor already owns the feature.
        i.virtualization = IsProcessorFeaturePresent(PROCESSOR_FEATURE_ID(21)).as_bool();
    }
    #[cfg(target_arch = "x86_64")]
    {
        let leaf1 = std::arch::x86_64::__cpuid(1);
        i.hypervisor = leaf1.ecx & (1 << 31) != 0;
        if i.hypervisor {
            i.virtualization = true;
        }
    }
    i
}
