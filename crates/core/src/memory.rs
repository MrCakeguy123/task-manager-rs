//! Physical memory: composition, commit, pools and module facts from SMBIOS.

use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{
    GetPhysicallyInstalledSystemMemory, GetSystemFirmwareTable, RSMB,
};

use crate::util::Pdh;

#[derive(Clone, Debug, Default)]
pub struct MemInfo {
    pub installed_bytes: u64,
    pub speed_mts: u32,
    pub slots_used: u32,
    pub slots: u32,
    pub form_factor: String,
    pub kind: String,
    /// One line per fitted module.
    pub modules: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MemSample {
    pub total: u64,
    pub available: u64,
    pub in_use: u64,
    pub modified: u64,
    pub standby: u64,
    pub free: u64,
    pub compressed: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub cached: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub processes: u32,
    pub threads: u32,
    pub handles: u32,
}

impl MemSample {
    pub fn used_percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.in_use as f64 / self.total as f64 * 100.0
        }
    }
}

pub struct MemMonitor {
    pub info: MemInfo,
    pdh: Option<Pdh>,
    counters: [Option<PDH_HCOUNTER>; 5],
}

unsafe impl Send for MemMonitor {}

impl MemMonitor {
    pub fn new() -> Self {
        let pdh = Pdh::new();
        let mut counters = [None; 5];
        if let Some(p) = &pdh {
            for (slot, name) in counters.iter_mut().zip([
                "\\Memory\\Modified Page List Bytes",
                "\\Memory\\Standby Cache Normal Priority Bytes",
                "\\Memory\\Standby Cache Reserve Bytes",
                "\\Memory\\Standby Cache Core Bytes",
                "\\Memory\\Free & Zero Page List Bytes",
            ]) {
                *slot = p.add(name);
            }
        }
        Self { info: smbios_memory(), pdh, counters }
    }

    pub fn sample(&mut self) -> MemSample {
        let mut pi = PERFORMANCE_INFORMATION { cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        unsafe {
            let _ = GetPerformanceInfo(&mut pi, pi.cb);
        }
        let page = pi.PageSize.max(4096) as u64;
        let mut m = MemSample {
            total: pi.PhysicalTotal as u64 * page,
            available: pi.PhysicalAvailable as u64 * page,
            commit: pi.CommitTotal as u64 * page,
            commit_limit: pi.CommitLimit as u64 * page,
            paged_pool: pi.KernelPaged as u64 * page,
            nonpaged_pool: pi.KernelNonpaged as u64 * page,
            processes: pi.ProcessCount,
            threads: pi.ThreadCount,
            handles: pi.HandleCount,
            ..Default::default()
        };
        m.in_use = m.total.saturating_sub(m.available);
        if let Some(p) = &self.pdh {
            p.collect();
            let v = |i: usize| p.value(self.counters[i]).unwrap_or(0.0).max(0.0) as u64;
            m.modified = v(0);
            m.standby = v(1) + v(2) + v(3);
            m.free = v(4);
            // "In use" excludes modified pages, which are shown as their own segment.
            m.in_use = m.in_use.saturating_sub(m.modified);
            m.cached = m.standby + m.modified;
        }
        m
    }
}

fn smbios_memory() -> MemInfo {
    let mut info = MemInfo::default();
    unsafe {
        let mut kb = 0u64;
        if GetPhysicallyInstalledSystemMemory(&mut kb).is_ok() {
            info.installed_bytes = kb * 1024;
        }
        let need = GetSystemFirmwareTable(RSMB, 0, None);
        if need < 8 {
            return info;
        }
        let mut buf = vec![0u8; need as usize];
        let got = GetSystemFirmwareTable(RSMB, 0, Some(&mut buf)) as usize;
        buf.truncate(got.min(need as usize));
        parse_smbios(&buf[8.min(buf.len())..], &mut info);
    }
    info
}

fn parse_smbios(t: &[u8], info: &mut MemInfo) {
    let mut p = 0usize;
    while p + 4 <= t.len() {
        let (ty, len) = (t[p], t[p + 1] as usize);
        if len < 4 || p + len > t.len() {
            break;
        }
        let s = &t[p..p + len];
        // Strings follow the formatted area and end with a double NUL.
        let mut e = p + len;
        let mut strings: Vec<String> = Vec::new();
        while e < t.len() && t[e] != 0 {
            let start = e;
            while e < t.len() && t[e] != 0 {
                e += 1;
            }
            strings.push(String::from_utf8_lossy(&t[start..e]).trim().to_string());
            e += 1;
        }
        if strings.is_empty() {
            e += 1;
        }
        e += 1;
        if ty == 17 && len >= 0x15 {
            let w = |o: usize| if o + 2 <= len { u16::from_le_bytes([s[o], s[o + 1]]) } else { 0 };
            let d = |o: usize| if o + 4 <= len { u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]) } else { 0 };
            let text = |o: usize| (o < len && s[o] > 0).then(|| strings.get(s[o] as usize - 1).cloned()).flatten().unwrap_or_default();
            info.slots += 1;
            let size = w(0x0C);
            let mb = if size == 0x7FFF { d(0x1C) as u64 } else if size & 0x8000 != 0 { (size & 0x7FFF) as u64 / 1024 } else { size as u64 };
            if size != 0 && size != 0xFFFF {
                info.slots_used += 1;
                info.form_factor = match s[0x0E] {
                    0x09 => "DIMM",
                    0x0D => "SODIMM",
                    0x0B => "Row of chips",
                    0x0C => "RIMM",
                    0x0F => "FB-DIMM",
                    0x10 => "Die",
                    _ => "Other",
                }
                .into();
                info.kind = match s[0x12] {
                    0x18 => "DDR3",
                    0x1A => "DDR4",
                    0x1B => "LPDDR",
                    0x1C => "LPDDR2",
                    0x1D => "LPDDR3",
                    0x1E => "LPDDR4",
                    0x22 => "DDR5",
                    0x23 => "LPDDR5",
                    _ => "",
                }
                .into();
                let configured = if w(0x20) > 0 { w(0x20) } else { w(0x15) } as u32;
                info.speed_mts = info.speed_mts.max(configured);
                let parts = [text(0x10), format!("{} GB", mb / 1024), format!("{configured} MT/s"), text(0x17), text(0x1A)];
                info.modules.push(parts.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("  "));
            }
        }
        if ty == 127 {
            break;
        }
        p = e;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smbios_module_is_decoded() {
        let mut t = vec![0u8; 0x28];
        t[0] = 17;
        t[1] = 0x28;
        t[0x0C..0x0E].copy_from_slice(&16384u16.to_le_bytes());
        t[0x0E] = 0x09;
        t[0x10] = 1;
        t[0x12] = 0x1A;
        t[0x15..0x17].copy_from_slice(&3200u16.to_le_bytes());
        t[0x20..0x22].copy_from_slice(&3600u16.to_le_bytes());
        t.extend_from_slice(b"DIMM_A1\0\0");
        let mut i = MemInfo::default();
        parse_smbios(&t, &mut i);
        assert_eq!((i.slots, i.slots_used, i.speed_mts), (1, 1, 3600));
        assert_eq!((i.kind.as_str(), i.form_factor.as_str()), ("DDR4", "DIMM"));
        assert!(i.modules[0].starts_with("DIMM_A1  16 GB"));
    }
}
