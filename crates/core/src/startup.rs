//! Programs that start at sign-in: registry, startup folders and Store apps.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Management::Deployment::PackageManager;
use windows::Win32::Storage::Packaging::Appx::{ClosePackageInfo, GetPackageApplicationIds, GetPackagesByPackageFamily, OpenPackageInfoByFullName};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE,
    KEY_WOW64_64KEY, REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::Interface;

use crate::util::{arc, expand_env, file_name, from_wide, parent_dir, reg_binary, reg_dword, reg_sz_data, RegKey};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    UserRun,
    MachineRun,
    MachineRun32,
    UserFolder,
    CommonFolder,
    Store,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::UserRun => "Registry (you)",
            Source::MachineRun => "Registry (all users)",
            Source::MachineRun32 => "Registry (all users, 32-bit)",
            Source::UserFolder => "Startup folder (you)",
            Source::CommonFolder => "Startup folder (all users)",
            Source::Store => "Store app",
        }
    }
    /// Entries for all users are switched in HKEY_LOCAL_MACHINE, which needs administrator rights.
    pub fn needs_admin(self) -> bool {
        matches!(self, Source::MachineRun | Source::MachineRun32 | Source::CommonFolder)
    }
    fn approval(self) -> Option<(HKEY, &'static str)> {
        let run = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
        let run32 = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run32";
        let folder = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\StartupFolder";
        match self {
            Source::UserRun => Some((HKEY_CURRENT_USER, run)),
            Source::MachineRun => Some((HKEY_LOCAL_MACHINE, run)),
            Source::MachineRun32 => Some((HKEY_LOCAL_MACHINE, run32)),
            Source::UserFolder => Some((HKEY_CURRENT_USER, folder)),
            Source::CommonFolder => Some((HKEY_LOCAL_MACHINE, folder)),
            Source::Store => None,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Source::UserRun => "user-run",
            Source::MachineRun => "machine-run",
            Source::MachineRun32 => "machine-run32",
            Source::UserFolder => "user-folder",
            Source::CommonFolder => "common-folder",
            Source::Store => "store",
        }
    }
    pub fn from_id(s: &str) -> Option<Self> {
        [Source::UserRun, Source::MachineRun, Source::MachineRun32, Source::UserFolder, Source::CommonFolder, Source::Store]
            .into_iter()
            .find(|x| x.id() == s)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Impact {
    #[default]
    NotMeasured,
    None,
    Low,
    Medium,
    High,
}

impl Impact {
    pub fn label(self) -> &'static str {
        match self {
            Impact::NotMeasured => "Not measured",
            Impact::None => "None",
            Impact::Low => "Low",
            Impact::Medium => "Medium",
            Impact::High => "High",
        }
    }
    /// Windows' own limits: High above 1 s of CPU or 3 MB of disk, Low below 300 ms and 300 KB.
    fn from_use(cpu_us: u64, disk: u64) -> Self {
        if cpu_us > 1_000_000 || disk > 3 << 20 {
            Impact::High
        } else if cpu_us >= 300_000 || disk >= 300 << 10 {
            Impact::Medium
        } else {
            Impact::Low
        }
    }
}

#[derive(Clone, Debug)]
pub struct StartupItem {
    /// Registry value name, shortcut file name or Store task ID.
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub publisher: Arc<str>,
    pub command: Arc<str>,
    pub path: Option<Arc<str>>,
    pub source: Source,
    /// Store apps only.
    pub family: Option<Arc<str>>,
    pub app_id: Option<Arc<str>>,
    pub enabled: bool,
    pub impact: Impact,
}

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN32: &str = "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_DATA: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\SystemAppData";

pub fn list() -> Vec<StartupItem> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut out = Vec::new();
    for (src, root, key) in [
        (Source::UserRun, HKEY_CURRENT_USER, RUN),
        (Source::MachineRun, HKEY_LOCAL_MACHINE, RUN),
        (Source::MachineRun32, HKEY_LOCAL_MACHINE, RUN32),
    ] {
        let Some(k) = RegKey::open(root, key, KEY_WOW64_64KEY) else { continue };
        for (name, ty, data) in k.values() {
            // REG_SZ and REG_EXPAND_SZ
            if !matches!(ty, 1 | 2) || name.is_empty() {
                continue;
            }
            let command = expand_env(&reg_sz_data(&data));
            if !command.is_empty() {
                out.push(item(src, &name, &command));
            }
        }
    }
    for (src, var, rest) in [
        (Source::UserFolder, "APPDATA", "Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
        (Source::CommonFolder, "ProgramData", "Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
    ] {
        let Ok(base) = std::env::var(var) else { continue };
        let Ok(dir) = std::fs::read_dir(format!("{base}\\{rest}")) else { continue };
        for e in dir.flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if file.eq_ignore_ascii_case("desktop.ini") || e.path().is_dir() {
                continue;
            }
            let full = e.path().to_string_lossy().to_string();
            let target = if file.to_ascii_lowercase().ends_with(".lnk") { shortcut_target(&full).unwrap_or(full) } else { full };
            let mut it = item(src, &file, &format!("\"{target}\""));
            if it.name == it.id || &*it.name == file_name(&target) {
                it.name = arc(file.rsplit_once('.').map(|x| x.0).unwrap_or(&file));
            }
            out.push(it);
        }
    }
    store_apps(&mut out);
    // Works here only with administrator rights; otherwise the sensor helper supplies the measurements.
    rate(&mut out, &measured(None));
    out.sort_by(|a, b| crate::apps::cmp_names(&a.name, &b.name));
    out
}

fn item(source: Source, id: &str, command: &str) -> StartupItem {
    let path = program_of(command).map(|p| launched_program(&p, command).unwrap_or(p));
    let facts = path.as_deref().map(crate::names::file_facts).unwrap_or_default();
    // Script hosts all share one description; the entry's own name says more.
    const HOSTS: [&str; 9] = ["wscript.exe", "cscript.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "rundll32.exe", "msiexec.exe", "node.exe", "python.exe"];
    let host = path.as_deref().is_some_and(|p| HOSTS.iter().any(|h| file_name(p).eq_ignore_ascii_case(h)));
    let generic = facts.description.is_empty() || host;
    let name = if generic { arc(id) } else { facts.description.clone() };
    let enabled = source
        .approval()
        .and_then(|(root, key)| reg_binary(root, key, id))
        .and_then(|b| b.first().copied())
        .map(|b| b & 1 == 0)
        .unwrap_or(true);
    StartupItem {
        id: arc(id),
        name,
        publisher: facts.company,
        command: arc(command),
        path: path.map(|p| arc(&p)),
        source,
        family: None,
        app_id: None,
        enabled,
        impact: if enabled { Impact::NotMeasured } else { Impact::None },
    }
}

/// The program a command line starts, with or without quotes around it.
pub fn program_of(command: &str) -> Option<String> {
    let c = command.trim();
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().map(str::to_string).filter(|s| !s.is_empty());
    }
    // An unquoted path may contain spaces: take the shortest prefix that is a file.
    let lower = c.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(".exe") {
        let end = from + i + 4;
        if lower[end..].chars().next().is_none_or(char::is_whitespace) {
            return Some(c[..end].to_string());
        }
        from = end;
    }
    c.split_whitespace().next().map(str::to_string)
}

fn shortcut_target(lnk: &str) -> Option<String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(lnk), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        Some(from_wide(&buf)).filter(|s| !s.is_empty())
    }
}

fn store_apps(out: &mut Vec<StartupItem>) {
    let Some(root) = RegKey::open(HKEY_CURRENT_USER, APP_DATA, Default::default()) else { return };
    for family in root.subkeys() {
        let base = format!("{APP_DATA}\\{family}");
        let Some(k) = RegKey::open(HKEY_CURRENT_USER, &base, Default::default()) else { continue };
        for task in k.subkeys() {
            // Only startup tasks carry a State value: 2 and 4 are on, 0, 1 and 3 are off.
            let Some(state) = reg_dword(HKEY_CURRENT_USER, &format!("{base}\\{task}"), "State") else { continue };
            let Some(full) = package_full_name(&family) else { continue };
            let (name, publisher) = package_names(&full);
            let enabled = matches!(state, 2 | 4);
            out.push(StartupItem {
                id: arc(&task),
                name: arc(&name),
                publisher: arc(&publisher),
                command: arc(&full),
                path: None,
                source: Source::Store,
                family: Some(arc(&family)),
                app_id: application_id(&full).map(|i| arc(&i)),
                enabled,
                impact: if enabled { Impact::NotMeasured } else { Impact::None },
            });
        }
    }
}

fn package_full_name(family: &str) -> Option<String> {
    let family = HSTRING::from(family);
    let (mut count, mut len) = (0u32, 0u32);
    unsafe {
        let _ = GetPackagesByPackageFamily(&family, &mut count, None, &mut len, None);
        if count == 0 {
            return None;
        }
        let mut names = vec![PWSTR::null(); count as usize];
        let mut buf = vec![0u16; len as usize];
        let st = GetPackagesByPackageFamily(&family, &mut count, Some(names.as_mut_ptr()), &mut len, Some(PWSTR(buf.as_mut_ptr())));
        (st == ERROR_SUCCESS).then(|| from_wide(&buf))
    }
}

/// First application ID of a package, which leads to its icon.
fn application_id(full: &str) -> Option<String> {
    unsafe {
        let mut info = std::ptr::null_mut();
        if OpenPackageInfoByFullName(&HSTRING::from(full), None, &mut info) != ERROR_SUCCESS {
            return None;
        }
        let (mut len, mut count) = (0u32, 0u32);
        let _ = GetPackageApplicationIds(info, &mut len, None, Some(&mut count));
        let mut buf = vec![0u64; len as usize / 8 + 1];
        let st = GetPackageApplicationIds(info, &mut len, Some(buf.as_mut_ptr().cast()), Some(&mut count));
        let _ = ClosePackageInfo(info);
        if st != ERROR_SUCCESS || count == 0 {
            return None;
        }
        // The buffer starts with an array of pointers to the names.
        (*(buf.as_ptr() as *const PWSTR)).to_string().ok()
    }
}

/// Display name and publisher of an installed package.
fn package_names(full: &str) -> (String, String) {
    let read = || -> windows::core::Result<(String, String)> {
        // An empty user ID stands for the current user, which needs no elevation.
        let p = PackageManager::new()?.FindPackageByUserSecurityIdPackageFullName(&HSTRING::new(), &HSTRING::from(full))?;
        Ok((p.DisplayName()?.to_string_lossy(), p.PublisherDisplayName()?.to_string_lossy()))
    };
    let (name, publisher) = read().unwrap_or_default();
    if name.is_empty() {
        return (full.split('_').next().unwrap_or(full).rsplit('.').next().unwrap_or(full).to_string(), publisher);
    }
    (name, publisher)
}

/// Squirrel launchers ("Update.exe --processStart App.exe") stand in front of the real program.
fn launched_program(path: &str, command: &str) -> Option<String> {
    let app = command.split("--processStart").nth(1)?.trim().trim_matches('"').split([' ', '"']).next()?.to_string();
    let dir = std::path::Path::new(path).parent()?;
    let mut versions: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("app-")).map(|e| e.path().join(&app)).filter(|p| p.exists()).collect();
    versions.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    versions.pop().map(|p| p.to_string_lossy().into_owned())
}

/// Fills in what Windows measured, for every entry that is on.
pub fn rate(items: &mut [StartupItem], found: &HashMap<String, Impact>) {
    if found.is_empty() {
        return;
    }
    for i in items.iter_mut().filter(|i| i.enabled) {
        let hit = match (&i.path, &i.family) {
            (Some(p), _) => {
                let p = p.to_lowercase();
                // Programs that keep each version in its own folder may have been updated since.
                found.get(&p).copied().or_else(|| {
                    let (file, base) = (file_name(&p), parent_dir(parent_dir(&p)));
                    let versioned = file_name(parent_dir(&p)).contains(|c: char| c.is_ascii_digit());
                    let same = |k: &&String| file_name(k) == file && parent_dir(parent_dir(k)) == base;
                    versioned.then(|| found.iter().filter(|(k, _)| same(k)).map(|(_, v)| *v).max()).flatten()
                })
            }
            (None, Some(f)) => {
                // "Name_publisher" is installed as "Name_version_architecture__publisher".
                let f = f.to_lowercase();
                let Some((name, publisher)) = f.rsplit_once('_') else { continue };
                let (name, publisher) = (format!("\\windowsapps\\{name}_"), format!("__{publisher}\\"));
                found.iter().filter(|(k, _)| k.contains(&name) && k.contains(&publisher)).map(|(_, v)| *v).max()
            }
            _ => None,
        };
        if let Some(v) = hit {
            i.impact = v;
        }
    }
}

/// CPU and disk use that Windows measured at the last sign-ins, for one user or for all.
/// The files are readable by administrators only.
pub fn measured(user: Option<&str>) -> HashMap<String, Impact> {
    let mut out = HashMap::new();
    let dir = format!("{}\\WDI\\LogFiles\\StartupInfo", crate::util::system_dir());
    let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    if let Some(sid) = user {
        files.retain(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("{sid}_"))));
    }
    files.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    for f in files {
        if let Ok(raw) = std::fs::read(&f) {
            parse_startup_xml(&decode_xml(&raw), &mut out);
        }
    }
    out
}

fn decode_xml(raw: &[u8]) -> String {
    if raw.starts_with(&[0xFF, 0xFE]) {
        let w: Vec<u16> = raw[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&w);
    }
    String::from_utf8_lossy(raw).into_owned()
}

/// A program that ran several times counts with all it used; a later sign-in replaces an earlier one.
fn parse_startup_xml(xml: &str, out: &mut HashMap<String, Impact>) {
    let mut sums: HashMap<String, (u64, u64)> = HashMap::new();
    for part in xml.split("<Process ").skip(1) {
        let Some(name) = part.split("Name=\"").nth(1).and_then(|s| s.split('"').next()) else { continue };
        let num = |tag: &str| -> u64 {
            part.split(&format!("<{tag}")).nth(1).and_then(|s| s.split('>').nth(1)).and_then(|s| s.split('<').next()).and_then(|s| s.trim().parse().ok()).unwrap_or(0)
        };
        let s = sums.entry(name.to_lowercase()).or_default();
        *s = (s.0 + num("CpuUsage"), s.1 + num("DiskUsage"));
    }
    out.extend(sums.into_iter().map(|(k, (cpu, disk))| (k, Impact::from_use(cpu, disk))));
}

fn set_value(root: HKEY, key: &str, name: &str, ty: REG_VALUE_TYPE, data: &[u8]) -> windows::core::Result<()> {
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyExW(root, &HSTRING::from(key), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_WOW64_64KEY, None, &mut k, None).ok()?;
        let r = RegSetValueExW(k, &HSTRING::from(name), None, ty, Some(data)).ok();
        let _ = RegCloseKey(k);
        r
    }
}

/// Adds a program to the user's own list, or takes it out.
pub fn set_run(name: &str, command: Option<&str>) -> windows::core::Result<()> {
    match command {
        Some(c) => {
            let data: Vec<u8> = crate::util::wide(c).iter().flat_map(|w| w.to_le_bytes()).collect();
            set_value(HKEY_CURRENT_USER, RUN, name, REG_SZ, &data)?;
            set_enabled(Source::UserRun, name, None, true)
        }
        None => unsafe {
            let mut k = HKEY::default();
            RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN), None, KEY_SET_VALUE, &mut k).ok()?;
            let r = RegDeleteValueW(k, &HSTRING::from(name));
            let _ = RegCloseKey(k);
            if r.0 == 2 { Ok(()) } else { r.ok() }
        },
    }
}

/// The command of an entry in the user's own list, unless it is switched off.
pub fn run_command(name: &str) -> Option<String> {
    let (root, key) = Source::UserRun.approval()?;
    let on = reg_binary(root, key, name).and_then(|b| b.first().copied()).is_none_or(|b| b & 1 == 0);
    crate::util::reg_string(HKEY_CURRENT_USER, RUN, name).filter(|_| on)
}

/// Turns an entry on or off. Machine-wide entries fail with "access denied" without elevation.
pub fn set_enabled(source: Source, id: &str, family: Option<&str>, on: bool) -> windows::core::Result<()> {
    if source == Source::Store {
        let key = format!("{APP_DATA}\\{}\\{id}", family.unwrap_or_default());
        return set_value(HKEY_CURRENT_USER, &key, "State", REG_DWORD, &(if on { 2u32 } else { 1 }).to_le_bytes());
    }
    let Some((root, key)) = source.approval() else { return Ok(()) };
    set_value(root, key, id, REG_BINARY, &approval_bytes(on, now_filetime()))
}

/// 12 bytes: an even first byte means enabled; a disabled entry records when it was switched off.
fn approval_bytes(on: bool, now: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = if on { 2 } else { 3 };
    if !on {
        b[4..].copy_from_slice(&now.to_le_bytes());
    }
    b
}

fn now_filetime() -> u64 {
    (crate::util::unix_ms() as u64 + 11_644_473_600_000) * 10_000
}

/// Time the firmware needed at the last start, in seconds.
pub fn bios_seconds() -> Option<f64> {
    let ms = reg_dword(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power", "FwPOSTTime")?;
    (ms > 0).then_some(ms as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_in_command_lines() {
        let f = |s: &str| program_of(s).unwrap();
        assert_eq!(f("\"C:\\Program Files\\A\\a.exe\" --min"), "C:\\Program Files\\A\\a.exe");
        assert_eq!(f("C:\\Program Files\\A\\a.exe -silent"), "C:\\Program Files\\A\\a.exe");
        assert_eq!(f("C:\\x.exec\\b.exe"), "C:\\x.exec\\b.exe");
        assert_eq!(f("rundll32 foo,bar"), "rundll32");
        assert_eq!(program_of("   "), None);
    }

    #[test]
    fn approval_values_round_trip() {
        assert_eq!(approval_bytes(true, 5)[0] & 1, 0);
        let off = approval_bytes(false, 0x0102);
        assert_eq!((off[0], off[4], off[5]), (3, 2, 1));
    }

    #[test]
    fn impact_follows_windows_limits() {
        let mut m = HashMap::new();
        parse_startup_xml(
            "<StartupData><Process Name=\"C:\\A.exe\" PID=\"1\"><DiskUsage Units=\"bytes\">4194304</DiskUsage><CpuUsage Units=\"us\">10</CpuUsage></Process>\
             <Process Name=\"C:\\B.exe\"><DiskUsage Units=\"bytes\">10</DiskUsage><CpuUsage Units=\"us\">400000</CpuUsage></Process>\
             <Process Name=\"C:\\C.exe\"><DiskUsage Units=\"bytes\">10</DiskUsage><CpuUsage Units=\"us\">4</CpuUsage></Process></StartupData>",
            &mut m,
        );
        assert_eq!((m["c:\\a.exe"], m["c:\\b.exe"], m["c:\\c.exe"]), (Impact::High, Impact::Medium, Impact::Low));
    }

    #[test]
    fn measurements_find_their_entries() {
        let entry = |path: Option<&str>, family: Option<&str>, enabled| StartupItem {
            id: arc("x"),
            name: arc("x"),
            publisher: arc(""),
            command: arc(""),
            path: path.map(arc),
            source: Source::UserRun,
            family: family.map(arc),
            app_id: None,
            enabled,
            impact: if enabled { Impact::NotMeasured } else { Impact::None },
        };
        let mut l = vec![
            entry(Some("C:\\P\\A.exe"), None, true),
            entry(Some("C:\\U\\Chat\\app-1.0.9\\Chat.exe"), None, true),
            entry(None, Some("Maker.App_abc123"), true),
            entry(Some("C:\\P\\A.exe"), None, false),
            entry(Some("C:\\Other\\bin\\Chat.exe"), None, true),
        ];
        let found = [
            ("c:\\p\\a.exe", Impact::Low),
            ("c:\\u\\chat\\app-1.0.8\\chat.exe", Impact::High),
            ("c:\\program files\\windowsapps\\maker.app_1.2_x64__abc123\\app.exe", Impact::Medium),
        ];
        rate(&mut l, &found.iter().map(|(k, v)| (k.to_string(), *v)).collect());
        assert_eq!(l.iter().map(|i| i.impact).collect::<Vec<_>>(), [Impact::Low, Impact::High, Impact::Medium, Impact::None, Impact::NotMeasured]);
    }

    #[test]
    fn repeated_starts_add_up() {
        let one = "<Process Name=\"C:\\R.exe\"><DiskUsage Units=\"bytes\">0</DiskUsage><CpuUsage Units=\"us\">200000</CpuUsage></Process>";
        let mut m = HashMap::new();
        parse_startup_xml(&one.repeat(2), &mut m);
        assert_eq!(m["c:\\r.exe"], Impact::Medium);
        parse_startup_xml(one, &mut m);
        assert_eq!(m["c:\\r.exe"], Impact::Low);
    }

    #[test]
    fn own_entries_come_and_go() {
        let name = format!("taskmgr-rs-test-{}", std::process::id());
        assert_eq!(run_command(&name), None);
        set_run(&name, Some("\"C:\\x.exe\" --tray")).unwrap();
        assert_eq!(run_command(&name).as_deref(), Some("\"C:\\x.exe\" --tray"));
        // Switched off on the Startup apps page.
        set_enabled(Source::UserRun, &name, None, false).unwrap();
        assert_eq!(run_command(&name), None);
        set_run(&name, None).unwrap();
        set_run(&name, None).unwrap();
        assert_eq!(crate::util::reg_string(HKEY_CURRENT_USER, RUN, &name), None);
        let (root, key) = Source::UserRun.approval().unwrap();
        unsafe {
            let mut k = HKEY::default();
            RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_SET_VALUE, &mut k).ok().unwrap();
            let _ = RegDeleteValueW(k, &HSTRING::from(name.as_str()));
            let _ = RegCloseKey(k);
        }
    }

    #[test]
    fn listing_does_not_fail() {
        for i in list() {
            assert!(!i.name.is_empty(), "{i:?}");
        }
    }
}
