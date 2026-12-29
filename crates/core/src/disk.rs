//! Physical disks: throughput, active time, latency, queue, temperature and wear.

use std::collections::HashMap;

use windows::core::HSTRING;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty, StorageDeviceTemperatureProperty,
    DEVICE_SEEK_PENALTY_DESCRIPTOR, DISK_GEOMETRY_EX, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_ID, STORAGE_PROPERTY_QUERY, STORAGE_TEMPERATURE_DATA_DESCRIPTOR,
    VOLUME_DISK_EXTENTS,
};
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::Win32::System::IO::DeviceIoControl;

use crate::util::{system_dir, Owned, Pdh};

#[derive(Clone, Debug, Default)]
pub struct DiskInfo {
    pub model: String,
    /// "SSD (NVMe)", "HDD", "SSD (SATA)", "Removable"...
    pub kind: String,
    pub removable: bool,
    pub capacity: u64,
    pub formatted: u64,
    pub free: u64,
    pub letters: Vec<String>,
    pub system: bool,
    pub page_file: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DiskHealth {
    pub wear_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub written_bytes: Option<u64>,
    pub read_bytes: Option<u64>,
    pub spare_percent: Option<u8>,
    pub media_errors: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DiskSample {
    pub index: u32,
    pub info: DiskInfo,
    pub health: Option<DiskHealth>,
    pub read_bps: f64,
    pub write_bps: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    pub active: f64,
    pub latency_ms: f64,
    pub queue: f64,
    pub temp_c: Option<f64>,
}

const NAMES: [&str; 7] = [
    "Disk Read Bytes/sec",
    "Disk Write Bytes/sec",
    "Disk Reads/sec",
    "Disk Writes/sec",
    "% Idle Time",
    "Avg. Disk sec/Transfer",
    "Current Disk Queue Length",
];

pub struct DiskMonitor {
    pdh: Option<Pdh>,
    counters: [Option<PDH_HCOUNTER>; 7],
    info: HashMap<u32, DiskInfo>,
    health: HashMap<u32, DiskHealth>,
    temps: HashMap<u32, Option<f64>>,
    tick: u32,
}

unsafe impl Send for DiskMonitor {}

impl DiskMonitor {
    pub fn new() -> Self {
        let pdh = Pdh::new();
        let mut counters = [None; 7];
        if let Some(p) = &pdh {
            for (c, n) in counters.iter_mut().zip(NAMES) {
                *c = p.add(&format!("\\PhysicalDisk(*)\\{n}"));
            }
            p.collect();
        }
        Self { pdh, counters, info: HashMap::new(), health: HashMap::new(), temps: HashMap::new(), tick: 0 }
    }

    pub fn sample(&mut self) -> Vec<DiskSample> {
        let mut rows: HashMap<u32, [f64; 7]> = HashMap::new();
        if let Some(p) = self.pdh.as_mut() {
            p.collect();
            for (k, c) in self.counters.iter().enumerate() {
                p.each(*c, |name, v| {
                    // Instances are "<disk number> <letters>"; "_Total" does not parse.
                    if let Some(Ok(n)) = name.split_whitespace().next().map(str::parse::<u32>) {
                        rows.entry(n).or_default()[k] = v;
                    }
                });
            }
        }
        // Letters, free space and health change rarely.
        if self.tick.is_multiple_of(30) || rows.keys().any(|k| !self.info.contains_key(k)) {
            self.info = disk_infos(rows.keys().copied());
            for n in rows.keys() {
                if let Some(h) = open_disk(*n).and_then(|h| nvme_health(h.0)) {
                    self.health.insert(*n, h);
                }
            }
        }
        if self.tick.is_multiple_of(3) {
            self.temps = rows.keys().map(|n| (*n, open_disk(*n).and_then(|h| temperature(h.0)))).collect();
        }
        self.tick = self.tick.wrapping_add(1);
        let mut out: Vec<DiskSample> = rows
            .into_iter()
            .map(|(n, v)| DiskSample {
                index: n,
                info: self.info.get(&n).cloned().unwrap_or_default(),
                health: self.health.get(&n).cloned(),
                read_bps: v[0].max(0.0),
                write_bps: v[1].max(0.0),
                read_iops: v[2].max(0.0),
                write_iops: v[3].max(0.0),
                active: (100.0 - v[4]).clamp(0.0, 100.0),
                latency_ms: (v[5] * 1000.0).max(0.0),
                queue: v[6].max(0.0),
                temp_c: self.temps.get(&n).copied().flatten(),
            })
            .collect();
        out.sort_by_key(|d| d.index);
        out
    }
}

fn open(path: &str) -> Option<Owned> {
    // Zero access is enough for the property queries and needs no elevation.
    unsafe {
        CreateFileW(
            &HSTRING::from(path),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
        .map(Owned)
    }
}

fn open_disk(n: u32) -> Option<Owned> {
    open(&format!("\\\\.\\PhysicalDrive{n}"))
}

fn ioctl(h: HANDLE, code: u32, input: &[u8], out: &mut [u64]) -> Option<usize> {
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            code,
            (!input.is_empty()).then_some(input.as_ptr().cast()),
            input.len() as u32,
            Some(out.as_mut_ptr().cast()),
            std::mem::size_of_val(out) as u32,
            Some(&mut got),
            None,
        )
        .ok()?;
    }
    Some(got as usize)
}

fn property(h: HANDLE, id: STORAGE_PROPERTY_ID, out: &mut [u64]) -> Option<usize> {
    let q = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
    let bytes = unsafe {
        std::slice::from_raw_parts((&q as *const STORAGE_PROPERTY_QUERY).cast::<u8>(), std::mem::size_of_val(&q))
    };
    ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, bytes, out)
}

fn temperature(h: HANDLE) -> Option<f64> {
    let mut buf = vec![0u64; 128];
    let got = property(h, StorageDeviceTemperatureProperty, &mut buf)?;
    if got < std::mem::size_of::<STORAGE_TEMPERATURE_DATA_DESCRIPTOR>() {
        return None;
    }
    unsafe {
        let d = &*(buf.as_ptr() as *const STORAGE_TEMPERATURE_DATA_DESCRIPTOR);
        let list = std::slice::from_raw_parts(d.TemperatureInfo.as_ptr(), d.InfoCount.clamp(0, 16) as usize);
        // Index 0 is the composite temperature, which is what the drive reports as "its" temperature.
        list.iter().map(|t| t.Temperature as f64).find(|t| (1.0..=120.0).contains(t))
    }
}

/// NVMe SMART / Health log (page 02h) through the protocol-specific property.
fn nvme_health(h: HANDLE) -> Option<DiskHealth> {
    let mut input = Vec::with_capacity(48);
    for v in [50u32, 0, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0] {
        // PropertyId = StorageDeviceProtocolSpecificProperty, then STORAGE_PROTOCOL_SPECIFIC_DATA:
        // ProtocolTypeNvme, NVMeDataTypeLogPage, log 02h, offset 40, length 512.
        input.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = vec![0u64; (8 + 40 + 512) / 8];
    let bytes = out.len() * 8;
    let mut buf = input.clone();
    buf.resize(bytes, 0);
    let got = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &buf, &mut out)?;
    if got < 48 + 200 {
        return None;
    }
    let raw = unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), bytes) };
    let log = &raw[48..];
    let u128_at = |o: usize| u128::from_le_bytes(log[o..o + 16].try_into().unwrap_or([0; 16]));
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    if kelvin == 0 {
        return None;
    }
    // Data units are thousands of 512-byte blocks.
    let units = |o: usize| (u128_at(o).saturating_mul(512_000)).min(u64::MAX as u128) as u64;
    Some(DiskHealth {
        spare_percent: Some(log[3]),
        wear_percent: Some(log[5]),
        read_bytes: Some(units(32)),
        written_bytes: Some(units(48)),
        power_on_hours: Some(u128_at(128) as u64),
        media_errors: Some(u128_at(160) as u64),
    })
}

fn ansi_at(raw: &[u8], off: u32) -> String {
    let off = off as usize;
    if off == 0 || off >= raw.len() {
        return String::new();
    }
    let end = raw[off..].iter().position(|b| *b == 0).map(|i| off + i).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[off..end]).trim().to_string()
}

fn disk_infos(disks: impl Iterator<Item = u32>) -> HashMap<u32, DiskInfo> {
    let mut map: HashMap<u32, DiskInfo> = HashMap::new();
    for n in disks {
        let mut i = DiskInfo::default();
        if let Some(h) = open_disk(n) {
            let mut buf = vec![0u64; 256];
            if let Some(got) = property(h.0, StorageDeviceProperty, &mut buf) {
                let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), got.min(2048)) };
                if got >= std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
                    let d = unsafe { &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
                    let (vendor, product) = (ansi_at(raw, d.VendorIdOffset), ansi_at(raw, d.ProductIdOffset));
                    i.model = if vendor.is_empty() || product.starts_with(&vendor) { product } else { format!("{vendor} {product}") };
                    i.removable = d.RemovableMedia != 0;
                    let bus = match d.BusType.0 {
                        3 | 11 => "SATA",
                        7 => "USB",
                        8 => "RAID",
                        10 => "SAS",
                        12 | 13 => "SD",
                        15 => "Virtual",
                        17 => "NVMe",
                        _ => "",
                    };
                    let mut seek = vec![0u64; 4];
                    let rotational = property(h.0, StorageDeviceSeekPenaltyProperty, &mut seek)
                        .map(|_| unsafe { (*(seek.as_ptr() as *const DEVICE_SEEK_PENALTY_DESCRIPTOR)).IncursSeekPenalty != 0 })
                        .unwrap_or(false);
                    let ty = if i.removable { "Removable" } else if rotational { "HDD" } else { "SSD" };
                    i.kind = if bus.is_empty() { ty.to_string() } else { format!("{ty} ({bus})") };
                }
            }
            let mut geo = vec![0u64; 32];
            if ioctl(h.0, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut geo).is_some() {
                i.capacity = unsafe { (*(geo.as_ptr() as *const DISK_GEOMETRY_EX)).DiskSize } as u64;
            }
        }
        map.insert(n, i);
    }
    let sys = system_dir().chars().next().unwrap_or('C').to_ascii_uppercase();
    let page_files = page_file_letters();
    let mask = unsafe { GetLogicalDrives() };
    for b in 0..26u8 {
        if mask & (1 << b) == 0 {
            continue;
        }
        let letter = (b'A' + b) as char;
        // Fixed and removable drives only: network drives would block, optical drives have no disk number.
        if !matches!(unsafe { GetDriveTypeW(&HSTRING::from(format!("{letter}:\\"))) }, 2 | 3) {
            continue;
        }
        let Some(h) = open(&format!("\\\\.\\{letter}:")) else { continue };
        let mut buf = vec![0u64; 64];
        if ioctl(h.0, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf).is_none() {
            continue;
        }
        let (mut total, mut free) = (0u64, 0u64);
        unsafe {
            let _ = GetDiskFreeSpaceExW(&HSTRING::from(format!("{letter}:\\")), None, Some(&mut total), Some(&mut free));
            let e = &*(buf.as_ptr() as *const VOLUME_DISK_EXTENTS);
            let ext = std::slice::from_raw_parts(e.Extents.as_ptr(), e.NumberOfDiskExtents.min(8) as usize);
            for x in ext {
                if let Some(i) = map.get_mut(&x.DiskNumber) {
                    i.letters.push(format!("{letter}:"));
                    i.formatted += total;
                    i.free += free;
                    i.system |= letter == sys;
                    i.page_file |= page_files.contains(&letter);
                }
            }
        }
    }
    map
}

fn page_file_letters() -> Vec<char> {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let key = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management";
    crate::util::reg_binary(HKEY_LOCAL_MACHINE, key, "ExistingPageFiles")
        .map(|b| {
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            // Entries look like \??\C:\pagefile.sys
            w.split(|c| *c == 0)
                .map(String::from_utf16_lossy)
                .filter_map(|s| s.trim_start_matches("\\??\\").chars().next())
                .map(|c| c.to_ascii_uppercase())
                .collect()
        })
        .unwrap_or_default()
}
