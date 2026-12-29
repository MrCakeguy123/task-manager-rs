//! CPU temperature, power and voltage, read through the PawnIO driver.

use std::time::Instant;

use pawnio::{detect_cpu_vendor, AmdSmnReader, CpuVendor, PawnIoModule};
use taskmgr_core::cpu::CpuInfo;
use taskmgr_core::helper::CpuSensors;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};

const INTEL: &[u8] = include_bytes!("../../../assets/pawnio/IntelMSR.bin");
const AMD: &[u8] = include_bytes!("../../../assets/pawnio/AMDFamily17.bin");

const TEMPERATURE_TARGET: u64 = 0x1A2;
const CORE_THERM: u64 = 0x19C;
const PACKAGE_THERM: u64 = 0x1B1;
const POWER_UNIT: u64 = 0x606;
const PACKAGE_ENERGY: u64 = 0x611;
const CORE_ENERGY: u64 = 0x639;
const PERF_STATUS: u64 = 0x198;

pub enum Cpu {
    Intel { module: PawnIoModule, tjmax: f64, unit: f64, package: Energy, cores: Energy, masks: Vec<usize> },
    Amd { reader: AmdSmnReader, name: String },
}

#[derive(Default)]
pub struct Energy(Option<(u64, Instant)>);

impl Energy {
    /// Watts since the previous reading of a 32-bit counter that wraps around.
    fn watts(&mut self, raw: Option<u64>, unit: f64) -> Option<f64> {
        let raw = raw? & 0xFFFF_FFFF;
        let now = Instant::now();
        let old = self.0.replace((raw, now))?;
        let dt = now.duration_since(old.1).as_secs_f64();
        let joules = (raw.wrapping_sub(old.0) & 0xFFFF_FFFF) as f64 * unit;
        (dt > 0.05).then(|| joules / dt).filter(|w| (0.0..2000.0).contains(w))
    }
}

/// Degrees from a thermal status register: a valid bit and the distance to the limit.
fn celsius(tjmax: f64, raw: u64) -> Option<f64> {
    (raw & (1 << 31) != 0).then_some(tjmax - ((raw >> 16) & 0x7F) as f64)
}

fn read(m: &PawnIoModule, msr: u64) -> Option<u64> {
    let mut out = [0u64; 1];
    m.execute("ioctl_read_msr", &[msr], &mut out).ok().filter(|n| *n > 0).map(|_| out[0])
}

/// One logical processor per physical core. Performance cores come in pairs.
fn core_masks(i: &CpuInfo) -> Vec<usize> {
    let mut v = Vec::new();
    let e = i.is_ecore.iter().filter(|e| **e).count();
    let p_logical = i.logical - e;
    let step = if i.p_cores > 0 { (p_logical / i.p_cores as usize).max(1) } else { 1 };
    v.extend((0..p_logical).step_by(step));
    v.extend(p_logical..i.logical);
    v.into_iter().filter(|c| *c < 64).map(|c| 1usize << c).collect()
}

impl Cpu {
    pub fn open(info: &CpuInfo) -> Result<Self, String> {
        let fail = |e: pawnio::PawnIoError| format!("CPU sensors: {e}");
        match detect_cpu_vendor() {
            CpuVendor::Intel => {
                let module = PawnIoModule::load_from_bytes("IntelMSR", INTEL).map_err(fail)?;
                let tjmax = read(&module, TEMPERATURE_TARGET).map(|r| ((r >> 16) & 0xFF) as f64).filter(|t| *t > 50.0).unwrap_or(100.0);
                let unit = read(&module, POWER_UNIT).map(|r| 0.5f64.powi(((r >> 8) & 0x1F) as i32)).unwrap_or(0.0);
                Ok(Cpu::Intel { module, tjmax, unit, package: Energy::default(), cores: Energy::default(), masks: core_masks(info) })
            }
            CpuVendor::Amd => Ok(Cpu::Amd { reader: AmdSmnReader::from_bytes(AMD).map_err(fail)?, name: info.name.clone() }),
            CpuVendor::Other => Err("CPU sensors: this processor is not supported".into()),
        }
    }

    pub fn read(&mut self) -> CpuSensors {
        match self {
            Cpu::Intel { module, tjmax, unit, package, cores, masks } => {
                let mut s = CpuSensors { tjmax_c: Some(*tjmax), ..Default::default() };
                let status = read(module, PACKAGE_THERM);
                s.package_c = status.and_then(|r| celsius(*tjmax, r));
                s.throttling = status.is_some_and(|r| r & 1 != 0);
                // These registers belong to the core that reads them, so the thread visits each one.
                unsafe {
                    let old = SetThreadAffinityMask(GetCurrentThread(), masks.first().copied().unwrap_or(1));
                    for m in masks.iter() {
                        SetThreadAffinityMask(GetCurrentThread(), *m);
                        if let Some(t) = read(module, CORE_THERM).and_then(|r| celsius(*tjmax, r)) {
                            s.cores_c.push(t);
                        }
                    }
                    if old != 0 {
                        SetThreadAffinityMask(GetCurrentThread(), old);
                    }
                }
                s.max_core_c = s.cores_c.iter().copied().reduce(f64::max);
                if *unit > 0.0 {
                    s.package_w = package.watts(read(module, PACKAGE_ENERGY), *unit);
                    s.core_w = cores.watts(read(module, CORE_ENERGY), *unit);
                }
                s.core_v = read(module, PERF_STATUS).map(|r| ((r >> 32) & 0xFFFF) as f64 / 8192.0).filter(|v| (0.2..2.5).contains(v));
                s
            }
            Cpu::Amd { reader, name } => match reader.read(name) {
                Ok(t) => CpuSensors {
                    package_c: t.package_temp_c,
                    max_core_c: t.max_core_temp_c,
                    package_w: t.package_power_w,
                    core_w: t.core_power_w,
                    core_v: t.core_voltage_v,
                    ..Default::default()
                },
                Err(_) => CpuSensors::default(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_status_is_a_distance_to_the_limit() {
        assert_eq!(celsius(100.0, (1 << 31) | (35 << 16)), Some(65.0));
        assert_eq!(celsius(100.0, 35 << 16), None);
    }

    #[test]
    fn hybrid_cpus_are_visited_once_per_core() {
        let mut i = CpuInfo { logical: 24, p_cores: 8, e_cores: 8, is_ecore: vec![false; 16], ..Default::default() };
        i.is_ecore.extend([true; 8]);
        let m = core_masks(&i);
        assert_eq!(m.len(), 16);
        assert_eq!((m[0], m[1], m[7], m[8], m[15]), (1, 1 << 2, 1 << 14, 1 << 16, 1 << 23));
        let plain = CpuInfo { logical: 8, p_cores: 8, is_ecore: vec![false; 8], ..Default::default() };
        assert_eq!(core_masks(&plain).len(), 8);
    }

    #[test]
    fn energy_counters_may_wrap() {
        let mut e = Energy(Some((0xFFFF_FF00, Instant::now() - std::time::Duration::from_secs(1))));
        let w = e.watts(Some(0x100), 0.5).unwrap();
        assert!((w - 256.0).abs() < 2.0, "{w}");
        assert_eq!(Energy::default().watts(Some(1), 1.0), None);
    }
}
