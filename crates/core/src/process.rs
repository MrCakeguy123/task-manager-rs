//! Every process with its CPU, memory, disk, network and GPU use.
//!
//! One `NtQuerySystemInformation(SystemProcessInformation)` call covers all processes, including
//! protected ones, without opening any of them. Since Windows 11 24H2 each record is followed by an
//! extension with storage-only disk counters and network bytes, which is what makes separate
//! read and write columns possible without administrator rights.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use windows::core::PWSTR;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::{HANDLE, STATUS_INFO_LENGTH_MISMATCH, STATUS_SUCCESS};
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, TokenElevation, PSID, SID_NAME_USE, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::Storage::Packaging::Appx::{GetApplicationUserModelId, GetPackageFullName};
use windows::Win32::System::RemoteDesktop::{WTSEnumerateProcessesExW, WTSFreeMemoryExW, WTSTypeProcessInfoLevel1, WTS_PROCESS_INFO_EXW};
use windows::Win32::System::SystemInformation::IMAGE_FILE_MACHINE;
use windows::Win32::System::Threading::{
    GetGuiResources, GetPriorityClass, GetProcessInformation, IsWow64Process2, OpenProcess, OpenProcessToken,
    ProcessPowerThrottling, QueryFullProcessImageNameW, GR_GDIOBJECTS, GR_USEROBJECTS, PROCESS_NAME_WIN32,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::util::{arc, from_wide, Owned};

/// Identifies one run of a process: a reused PID has a different creation time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcKey {
    pub pid: u32,
    pub created: i64,
}

/// Facts that do not change while a process runs.
#[derive(Clone, Debug, Default)]
pub struct ProcMeta {
    pub path: Option<Arc<str>>,
    pub command_line: Arc<str>,
    pub aumid: Option<Arc<str>>,
    pub package: Option<Arc<str>>,
    pub user: Arc<str>,
    pub arch: &'static str,
    pub elevated: Option<bool>,
    pub critical: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub suspended: bool,
    pub hung: bool,
    /// Efficiency mode: low priority plus power throttling.
    pub eco: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub key: ProcKey,
    pub ppid: u32,
    pub session: u32,
    pub name: Arc<str>,
    /// Friendly name from the file's description.
    pub title: Arc<str>,
    pub publisher: Arc<str>,
    pub meta: Arc<ProcMeta>,
    pub status: Status,
    pub threads: u32,
    pub handles: u32,
    pub base_priority: i32,
    pub priority_class: u32,
    pub cpu: f64,
    pub cpu_time: i64,
    pub working_set: u64,
    pub private_ws: u64,
    pub peak_ws: u64,
    pub commit: u64,
    pub paged_pool: u64,
    pub nonpaged_pool: u64,
    pub page_faults: u32,
    pub page_faults_delta: u32,
    pub read_bps: f64,
    pub write_bps: f64,
    pub read_total: u64,
    pub write_total: u64,
    /// Sent plus received, bytes per second.
    pub net_bps: f64,
    pub net_total: u64,
    /// Split rates, only while the elevated helper runs.
    pub net_send: Option<f64>,
    pub net_recv: Option<f64>,
    pub gpu: f64,
    pub gpu_index: u8,
    pub gpu_engine: Arc<str>,
    pub gpu_dedicated: u64,
    pub gpu_shared: u64,
    pub gdi: u32,
    pub user_objects: u32,
}

impl Proc {
    pub fn disk_bps(&self) -> f64 {
        self.read_bps + self.write_bps
    }
    pub fn is_idle(&self) -> bool {
        self.key.pid == 0
    }
}

#[derive(Clone, Copy)]
struct Counters {
    cpu: i64,
    read: u64,
    write: u64,
    net: u64,
    faults: u32,
}

pub struct ProcMonitor {
    last: HashMap<ProcKey, Counters>,
    last_at: Option<Instant>,
    metas: HashMap<ProcKey, Arc<ProcMeta>>,
    users: UserNames,
    volumes: Vec<(String, String)>,
    logical: usize,
    buf: Vec<u64>,
    /// Counting GDI and USER objects means opening every process, so it is opt-in.
    pub want_gui_objects: bool,
}

const SPI: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(5);
const HEADER: usize = 256;
const THREAD: usize = 80;
const EXTENSION: usize = 368;
/// Offset of `NetworkTxRxBytes` inside the extension.
const EXT_NET: usize = 152;
/// Offset of `ReadTransferCount` in the header; the written bytes follow it.
const READ_BYTES: usize = 0xE8;

impl ProcMonitor {
    pub fn new(logical: usize) -> Self {
        Self {
            last: HashMap::new(),
            last_at: None,
            metas: HashMap::new(),
            users: UserNames::default(),
            volumes: volumes(),
            logical: logical.max(1),
            buf: vec![0; 128 * 1024],
            want_gui_objects: false,
        }
    }

    /// Takes over user names that only administrators can read.
    pub fn learn(&mut self, owners: &HashMap<u32, Arc<str>>) {
        for (key, m) in self.metas.iter_mut() {
            if let Some(n) = owners.get(&key.pid).filter(|n| **n != m.user) {
                Arc::make_mut(m).user = n.clone();
            }
        }
    }

    pub fn sample(&mut self) -> Result<Vec<Proc>> {
        self.query()?;
        let now = Instant::now();
        let dt = self.last_at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.last_at = Some(now);
        let mut procs = parse(&self.buf);

        let mut next = HashMap::with_capacity(procs.len());
        let fresh = procs.iter().any(|p| !self.metas.contains_key(&p.key));
        if fresh {
            self.users.refresh();
        }
        let mut metas = HashMap::with_capacity(procs.len());
        for p in procs.iter_mut() {
            let c = Counters { cpu: p.cpu_time, read: p.read_total, write: p.write_total, net: p.net_total, faults: p.page_faults };
            // A process first seen between two readings started inside that interval, so all of its use belongs to it.
            let old = self.last.get(&p.key).copied().or_else(|| {
                (dt > 0.0 && !self.last.is_empty()).then_some(Counters { cpu: 0, read: 0, write: 0, net: 0, faults: 0 })
            });
            if let (Some(o), true) = (old, dt > 0.0) {
                p.cpu = ((c.cpu - o.cpu).max(0) as f64 / (dt * 1e7 * self.logical as f64) * 100.0).min(100.0);
                p.read_bps = c.read.saturating_sub(o.read) as f64 / dt;
                p.write_bps = c.write.saturating_sub(o.write) as f64 / dt;
                p.net_bps = c.net.saturating_sub(o.net) as f64 / dt;
                p.page_faults_delta = c.faults.wrapping_sub(o.faults);
            }
            next.insert(p.key, c);
            let handle = open(p.key.pid);
            p.meta = match self.metas.get(&p.key) {
                Some(m) => m.clone(),
                None => Arc::new(meta(p, handle.as_ref().map(|h| h.0), &self.users, &self.volumes)),
            };
            if let Some(h) = &handle {
                let (eco, class) = priority(h.0);
                p.status.eco = eco;
                p.priority_class = class;
                if self.want_gui_objects {
                    unsafe {
                        p.gdi = GetGuiResources(h.0, GR_GDIOBJECTS);
                        p.user_objects = GetGuiResources(h.0, GR_USEROBJECTS);
                    }
                }
            }
            metas.insert(p.key, p.meta.clone());
        }
        self.last = next;
        self.metas = metas;
        Ok(procs)
    }

    fn query(&mut self) -> Result<()> {
        for _ in 0..6 {
            let bytes = (self.buf.len() * 8) as u32;
            let mut need = 0u32;
            let st = unsafe { NtQuerySystemInformation(SPI, self.buf.as_mut_ptr().cast(), bytes, &mut need) };
            if st == STATUS_SUCCESS {
                return Ok(());
            }
            if st != STATUS_INFO_LENGTH_MISMATCH {
                anyhow::bail!("process list unavailable: 0x{:08X}", st.0);
            }
            self.buf.resize((need as usize + 128 * 1024) / 8, 0);
        }
        anyhow::bail!("process list kept growing")
    }
}

/// Reads the records in `buf`. All offsets are checked against the buffer.
fn parse(buf: &[u64]) -> Vec<Proc> {
    let b: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), std::mem::size_of_val(buf)) };
    let base = b.as_ptr() as usize;
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut out: Vec<Proc> = Vec::with_capacity(512);
    let mut transfers = Vec::with_capacity(512);
    let mut off = 0usize;
    while off + HEADER <= b.len() {
        let next = u32_at(off) as usize;
        let threads = u32_at(off + 4) as usize;
        let pid = u64_at(off + 0x50) as u32;
        let name_len = u16::from_le_bytes([b[off + 0x38], b[off + 0x39]]) as usize;
        let name_ptr = u64_at(off + 0x40) as usize;
        let name = if pid == 0 {
            "System Idle Process".to_string()
        } else if name_ptr >= base && name_ptr + name_len <= base + b.len() {
            let w: Vec<u16> = b[name_ptr - base..name_ptr - base + name_len]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&w)
        } else {
            String::new()
        };
        let mut p = Proc {
            key: ProcKey { pid, created: u64_at(off + 0x20) as i64 },
            ppid: u64_at(off + 0x58) as u32,
            name: arc(&name),
            threads: threads as u32,
            handles: u32_at(off + 0x60),
            session: u32_at(off + 0x64),
            base_priority: u32_at(off + 0x48) as i32,
            cpu_time: u64_at(off + 0x28).wrapping_add(u64_at(off + 0x30)) as i64,
            private_ws: u64_at(off + 0x08),
            page_faults: u32_at(off + 0x80),
            peak_ws: u64_at(off + 0x88),
            working_set: u64_at(off + 0x90),
            paged_pool: u64_at(off + 0xA0),
            nonpaged_pool: u64_at(off + 0xB0),
            commit: u64_at(off + 0xC8),
            ..Default::default()
        };
        let ext = off + HEADER + threads * THREAD;
        let end = if next == 0 { b.len() } else { (off + next).min(b.len()) };
        if threads > 0 && ext <= b.len() {
            // A process is suspended when every thread waits with reason "Suspended".
            p.status.suspended = (0..threads).all(|t| {
                let t = off + HEADER + t * THREAD;
                u32_at(t + 0x44) == 5 && u32_at(t + 0x48) == 5
            });
        }
        // Windows before 24H2 puts the name right after the threads and has no extension.
        let named = name_len > 0 && name_ptr >= base;
        if ext + EXTENSION <= end && (!named || name_ptr - base >= ext + EXTENSION) {
            p.read_total = u64_at(ext);
            p.write_total = u64_at(ext + 8);
            p.net_total = u64_at(ext + EXT_NET);
        }
        transfers.push((u64_at(off + READ_BYTES), u64_at(off + READ_BYTES + 8)));
        out.push(p);
        if next == 0 {
            break;
        }
        off += next;
    }
    // Older versions, and Windows Server unless told otherwise, do not count disk use per process. What
    // each process moved to and from files stands in for it then.
    if out.iter().all(|p| p.read_total == 0 && p.write_total == 0) {
        for (p, (read, write)) in out.iter_mut().zip(transfers) {
            (p.read_total, p.write_total) = (read, write);
        }
    }
    out
}

pub fn open(pid: u32) -> Option<Owned> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok().map(Owned) }
}

fn priority(h: HANDLE) -> (bool, u32) {
    unsafe {
        let class = GetPriorityClass(h);
        let mut s = PROCESS_POWER_THROTTLING_STATE { Version: 1, ..Default::default() };
        let ok = GetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&mut s as *mut PROCESS_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of_val(&s) as u32,
        )
        .is_ok();
        // 0x40 = IDLE_PRIORITY_CLASS. Task Manager shows the leaf for the pair, not for throttling alone.
        (ok && s.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED != 0 && class == 0x40, class)
    }
}

fn meta(p: &Proc, h: Option<HANDLE>, users: &UserNames, volumes: &[(String, String)]) -> ProcMeta {
    let mut m = ProcMeta { arch: "x64", ..Default::default() };
    m.path = h.and_then(image_path).or_else(|| image_path_by_id(p.key.pid, volumes)).map(|s| arc(&s));
    if let Some(h) = h {
        unsafe {
            let (mut pm, mut nm) = (IMAGE_FILE_MACHINE(0), IMAGE_FILE_MACHINE(0));
            if IsWow64Process2(h, &mut pm, Some(&mut nm)).is_ok() {
                m.arch = match (pm.0, nm.0) {
                    (0x014c, _) => "x86",
                    (0x01c4, _) => "ARM",
                    (_, 0xAA64) => "ARM64",
                    _ => "x64",
                };
            }
            let mut len = 260u32;
            let mut buf = [0u16; 260];
            if GetPackageFullName(h, &mut len, Some(PWSTR(buf.as_mut_ptr()))).0 == 0 {
                m.package = Some(arc(&from_wide(&buf)));
                let mut len = 260u32;
                if GetApplicationUserModelId(h, &mut len, Some(PWSTR(buf.as_mut_ptr()))).0 == 0 {
                    m.aumid = Some(arc(&from_wide(&buf)));
                }
            }
            let mut token = HANDLE::default();
            if OpenProcessToken(h, TOKEN_QUERY, &mut token).is_ok() {
                let token = Owned(token);
                let mut e = TOKEN_ELEVATION::default();
                let mut got = 0u32;
                if GetTokenInformation(token.0, TokenElevation, Some((&mut e as *mut TOKEN_ELEVATION).cast()), 4, &mut got).is_ok() {
                    m.elevated = Some(e.TokenIsElevated != 0);
                }
            }
            let mut critical = 0u32;
            let mut got = 0u32;
            // 29 = ProcessBreakOnTermination: ending such a process stops Windows.
            if NtQueryInformationProcess(h, PROCESSINFOCLASS(29), (&mut critical as *mut u32).cast(), 4, &mut got).is_ok() {
                m.critical = critical != 0;
            }
        }
        m.command_line = arc(&command_line(h).unwrap_or_default());
    }
    m.user = users.name(p);
    if m.elevated.is_none() && p.session != 0 && users.is_me(p.key.pid) {
        // Our own process that refuses a token query runs at a higher integrity level.
        m.elevated = Some(true);
    }
    if !m.critical {
        const CRITICAL: [&str; 9] = ["system", "registry", "secure system", "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe", "winlogon.exe"];
        m.critical = CRITICAL.iter().any(|c| p.name.eq_ignore_ascii_case(c));
    }
    m
}

fn image_path(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// Image path by PID. Works for protected processes that cannot be opened.
fn image_path_by_id(pid: u32, volumes: &[(String, String)]) -> Option<String> {
    #[repr(C)]
    struct IdInfo {
        pid: usize,
        len: u16,
        max: u16,
        _pad: u32,
        buffer: *mut u16,
    }
    if pid < 8 {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut i = IdInfo { pid: pid as usize, len: 0, max: 2046, _pad: 0, buffer: buf.as_mut_ptr() };
    let st = unsafe {
        NtQuerySystemInformation(SYSTEM_INFORMATION_CLASS(88), (&mut i as *mut IdInfo).cast(), std::mem::size_of::<IdInfo>() as u32, std::ptr::null_mut())
    };
    if st != STATUS_SUCCESS || i.len == 0 {
        return None;
    }
    Some(dos_path(&String::from_utf16_lossy(&buf[..i.len as usize / 2]), volumes))
}

/// `\Device\HarddiskVolume3\Windows` to `C:\Windows`.
pub fn dos_path(nt: &str, volumes: &[(String, String)]) -> String {
    for (device, letter) in volumes {
        if let Some(rest) = nt.strip_prefix(device.as_str()) {
            if rest.starts_with('\\') {
                return format!("{letter}{rest}");
            }
        }
    }
    nt.to_string()
}

fn volumes() -> Vec<(String, String)> {
    (b'A'..=b'Z')
        .filter_map(|c| {
            let letter = format!("{}:", c as char);
            let mut buf = [0u16; 512];
            let n = unsafe { QueryDosDeviceW(&windows::core::HSTRING::from(letter.as_str()), Some(&mut buf)) };
            (n > 0).then(|| (from_wide(&buf), letter))
        })
        .collect()
}

fn command_line(h: HANDLE) -> Option<String> {
    let mut buf = vec![0u64; 512];
    for _ in 0..3 {
        let mut need = 0u32;
        let bytes = (buf.len() * 8) as u32;
        // 60 = ProcessCommandLineInformation, a UNICODE_STRING followed by its text.
        let st = unsafe { NtQueryInformationProcess(h, PROCESSINFOCLASS(60), buf.as_mut_ptr().cast(), bytes, &mut need) };
        if st == STATUS_SUCCESS {
            let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u16>(), buf.len() * 4) };
            let len = raw[0] as usize / 2;
            return raw.get(8..8 + len).map(String::from_utf16_lossy);
        }
        if need as usize <= buf.len() * 8 {
            return None;
        }
        buf.resize(need as usize / 8 + 8, 0);
    }
    None
}

// -------------------------------------------------------------- user names

/// The owner of every process that Windows is willing to name.
#[derive(Default)]
pub struct Owners(UserNames);

impl Owners {
    pub fn list(&mut self) -> HashMap<u32, Arc<str>> {
        self.0.read();
        self.0.by_pid.iter().filter(|(_, n)| !n.is_empty()).map(|(p, n)| (*p, n.clone())).collect()
    }
}

#[derive(Default)]
struct UserNames {
    by_pid: HashMap<u32, Arc<str>>,
    names: HashMap<Vec<u8>, Arc<str>>,
    service_accounts: HashMap<u32, Arc<str>>,
    me: String,
}

impl UserNames {
    fn refresh(&mut self) {
        if self.me.is_empty() {
            self.me = std::env::var("USERNAME").unwrap_or_default();
        }
        self.service_accounts = crate::services::accounts_by_pid();
        self.read();
    }

    fn read(&mut self) {
        let mut level = 1u32;
        let mut data = PWSTR::null();
        let mut count = 0u32;
        unsafe {
            // 0xFFFFFFFE = WTS_ANY_SESSION
            if WTSEnumerateProcessesExW(None, &mut level, 0xFFFF_FFFE, &mut data, &mut count).is_err() {
                return;
            }
            let list = std::slice::from_raw_parts(data.0 as *const WTS_PROCESS_INFO_EXW, count as usize);
            self.by_pid.clear();
            for p in list {
                if !p.pUserSid.0.is_null() {
                    let name = self.lookup(p.pUserSid);
                    self.by_pid.insert(p.ProcessId, name);
                }
            }
            let _ = WTSFreeMemoryExW(WTSTypeProcessInfoLevel1, data.0.cast(), count);
        }
    }

    fn lookup(&mut self, sid: PSID) -> Arc<str> {
        let bytes = unsafe {
            let p = sid.0 as *const u8;
            std::slice::from_raw_parts(p, 8 + 4 * *p.add(1) as usize).to_vec()
        };
        if let Some(n) = self.names.get(&bytes) {
            return n.clone();
        }
        let (mut name, mut domain) = ([0u16; 257], [0u16; 257]);
        let (mut n, mut d) = (256u32, 256u32);
        let mut ty = SID_NAME_USE(0);
        let ok = unsafe {
            LookupAccountSidW(windows::core::PCWSTR::null(), sid, Some(PWSTR(name.as_mut_ptr())), &mut n, Some(PWSTR(domain.as_mut_ptr())), &mut d, &mut ty)
        };
        let out = if ok.is_ok() { arc(&from_wide(&name)) } else { arc("") };
        self.names.insert(bytes, out.clone());
        out
    }

    /// Without administrator rights Windows hides the owner of system processes, so those come from
    /// the service configuration and from well-known names.
    fn name(&self, p: &Proc) -> Arc<str> {
        if let Some(n) = self.by_pid.get(&p.key.pid).filter(|n| !n.is_empty()) {
            return n.clone();
        }
        if let Some(n) = self.service_accounts.get(&p.key.pid) {
            return n.clone();
        }
        let lower = p.name.to_ascii_lowercase();
        match lower.as_str() {
            "dwm.exe" => arc(&format!("DWM-{}", p.session)),
            "fontdrvhost.exe" => arc(&format!("UMFD-{}", p.session)),
            "system" | "registry" | "secure system" | "memory compression" | "smss.exe" | "csrss.exe" | "wininit.exe" | "services.exe" | "lsass.exe" | "lsaiso.exe" | "winlogon.exe" | "system idle process" => arc("SYSTEM"),
            // Better no name than a wrong one: programs of the user can run in the background session too.
            _ => arc(""),
        }
    }

    fn is_me(&self, pid: u32) -> bool {
        self.by_pid.get(&pid).is_some_and(|n| n.eq_ignore_ascii_case(&self.me))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(pid: u64, threads: u32, wait: (u32, u32), disk: (u64, u64), net: u64, last: bool) -> Vec<u8> {
        let size = HEADER + threads as usize * THREAD + EXTENSION;
        let mut r = vec![0u8; size];
        let put32 = |r: &mut Vec<u8>, o: usize, v: u32| r[o..o + 4].copy_from_slice(&v.to_le_bytes());
        let put64 = |r: &mut Vec<u8>, o: usize, v: u64| r[o..o + 8].copy_from_slice(&v.to_le_bytes());
        put32(&mut r, 0, if last { 0 } else { size as u32 });
        put32(&mut r, 4, threads);
        put64(&mut r, 8, 777);
        put64(&mut r, 0x50, pid);
        for t in 0..threads as usize {
            put32(&mut r, HEADER + t * THREAD + 0x44, wait.0);
            put32(&mut r, HEADER + t * THREAD + 0x48, wait.1);
        }
        let e = HEADER + threads as usize * THREAD;
        put64(&mut r, e, disk.0);
        put64(&mut r, e + 8, disk.1);
        put64(&mut r, e + EXT_NET, net);
        r
    }

    #[test]
    fn extension_follows_the_threads() {
        let mut raw = record(100, 3, (5, 5), (11, 22), 33, false);
        raw.extend(record(200, 1, (5, 0), (44, 55), 66, true));
        let words: Vec<u64> = raw.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
        let p = parse(&words);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].read_total, p[0].write_total, p[0].net_total, p[0].private_ws), (11, 22, 33, 777));
        assert!(p[0].status.suspended && !p[1].status.suspended);
        assert_eq!((p[1].key.pid, p[1].read_total, p[1].net_total), (200, 44, 66));
    }

    #[test]
    fn older_windows_without_the_extension_is_understood() {
        // Header, one thread, then the name, and leftovers of an earlier list behind it.
        let name: Vec<u8> = "a.exe".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut raw = vec![0u8; HEADER + THREAD];
        raw[4] = 1;
        raw[0x50] = 77;
        raw[READ_BYTES..READ_BYTES + 8].copy_from_slice(&1234u64.to_le_bytes());
        raw[READ_BYTES + 8..READ_BYTES + 16].copy_from_slice(&5678u64.to_le_bytes());
        raw.extend(&name);
        raw.resize(HEADER + THREAD + 16 + 2 * EXTENSION, 0xAB);
        let mut words: Vec<u64> = raw.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
        words[0x38 / 8] = name.len() as u64;
        words[0x40 / 8] = words.as_ptr() as u64 + (HEADER + THREAD) as u64;
        let p = parse(&words);
        assert_eq!((p.len(), &*p[0].name, p[0].read_total, p[0].write_total, p[0].net_total), (1, "a.exe", 1234, 5678, 0));
    }

    #[test]
    fn transfers_stand_in_when_windows_counts_no_disk_use() {
        let mut raw = record(100, 1, (0, 0), (0, 0), 0, false);
        raw[READ_BYTES..READ_BYTES + 8].copy_from_slice(&10u64.to_le_bytes());
        let first = raw.clone();
        let words = |raw: &[u8]| raw.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect::<Vec<u64>>();
        raw.extend(record(200, 1, (0, 0), (0, 0), 0, true));
        let p = parse(&words(&raw));
        assert_eq!((p[0].read_total, p[1].read_total), (10, 0));
        // One real disk counter is enough to trust them all.
        raw = first;
        raw.extend(record(200, 1, (0, 0), (7, 0), 0, true));
        let p = parse(&words(&raw));
        assert_eq!((p[0].read_total, p[1].read_total), (0, 7));
    }

    #[test]
    fn header_offsets_match_windows_own_counters() {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
        let _ = std::fs::read(std::env::current_exe().unwrap());
        let mut m = ProcMonitor::new(1);
        let api = || {
            let mut c = IO_COUNTERS::default();
            unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut c).unwrap() };
            (c.ReadTransferCount, c.WriteTransferCount)
        };
        let before = api();
        m.query().unwrap();
        let after = api();
        let b: &[u8] = unsafe { std::slice::from_raw_parts(m.buf.as_ptr().cast(), m.buf.len() * 8) };
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let (mut off, me) = (0usize, std::process::id() as u64);
        while u64_at(off + 0x50) != me {
            off += u32::from_le_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        }
        assert!((before.0..=after.0).contains(&u64_at(off + READ_BYTES)) && before.0 > 0);
        assert!((before.1..=after.1).contains(&u64_at(off + READ_BYTES + 8)));
    }

    #[test]
    fn a_truncated_buffer_is_survivable() {
        let raw = record(100, 3, (0, 0), (1, 2), 3, true);
        for cut in [0, 100, HEADER, HEADER + 100, raw.len() - 8] {
            let words: Vec<u64> = raw[..cut / 8 * 8].chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
            parse(&words);
        }
    }

    #[test]
    fn device_paths_become_drive_paths() {
        let v = vec![("\\Device\\HarddiskVolume1".into(), "D:".into()), ("\\Device\\HarddiskVolume12".into(), "C:".into())];
        assert_eq!(dos_path("\\Device\\HarddiskVolume12\\Windows\\a.exe", &v), "C:\\Windows\\a.exe");
        assert_eq!(dos_path("\\Device\\Mup\\x", &v), "\\Device\\Mup\\x");
    }

    #[test]
    fn this_process_is_listed_with_its_facts() {
        let mut m = ProcMonitor::new(8);
        let list = m.sample().unwrap();
        let me = list.iter().find(|p| p.key.pid == std::process::id()).expect("own process");
        assert!(me.private_ws > 0 && me.threads > 0);
        assert!(me.meta.path.as_deref().unwrap().to_lowercase().ends_with(".exe"));
        assert!(!me.meta.user.is_empty() && !me.meta.command_line.is_empty());
        assert!(list.iter().any(|p| p.key.pid == 4 && &*p.name == "System"));
    }

    #[test]
    fn written_bytes_are_counted_as_writes() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("taskmgr-rs-write-{}.bin", std::process::id()));
        let mut m = ProcMonitor::new(8);
        let find = |l: Vec<Proc>| l.into_iter().find(|p| p.key.pid == std::process::id()).unwrap();
        let before = find(m.sample().unwrap());
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&vec![7u8; 16 << 20]).unwrap();
        f.sync_all().unwrap();
        drop(f);
        let after = find(m.sample().unwrap());
        let _ = std::fs::remove_file(&path);
        let wrote = after.write_total - before.write_total;
        assert!((16 << 20..40 << 20).contains(&wrote), "counted {wrote} bytes for a 16 MB write");
        assert!(after.write_bps > 0.0);
    }
}
