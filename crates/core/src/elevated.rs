//! The fixed list of things the elevated helper can do, shared by the app and the helper.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_SET_VALUE, KEY_WOW64_64KEY, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::actions;
use crate::process::ProcKey;
use crate::startup::Source;
use crate::util::{reg_string, wide};

pub const INSTALL_FOLDER: &str = "Task Manager RS";
pub const TASK_NAME: &str = "TaskManagerRS\\Sensors";
pub const APP_EXE: &str = "TaskManager.exe";
pub const HELPER_EXE: &str = "taskmgr-helper.exe";
pub const WINDOW_CLASS: &str = "TaskManagerRsWindow";
/// Asks the window to end the app, also when it would otherwise stay in the notification area.
pub const QUIT_MESSAGE: u32 = 0x8005;
/// Exit code when the rights came from somebody else's account.
pub const OTHER_USER: u32 = 0xE000_0001;
const OWN_KEY: &str = "SOFTWARE\\TaskManagerRS";
const REPLACE_KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    End(Vec<ProcKey>),
    Suspend(Vec<ProcKey>, bool),
    Efficiency(Vec<ProcKey>, bool),
    Priority(Vec<ProcKey>, u32),
    Affinity(ProcKey, usize),
    Dump(ProcKey, PathBuf),
    Service(String, String),
    Startup(Source, String, bool),
    /// Starts reading CPU and board sensors, now and with every later start of the app.
    Sensors(bool),
    /// Opens this app instead of Windows' Task Manager.
    Replace(bool),
    /// Brings the installed copies up to the build that asks for it.
    Update,
    /// Ends the installed copies, so that setup can replace them.
    Close,
    /// Takes back everything the two switches did, before setup removes the files.
    Remove,
}

fn onoff(b: bool) -> String {
    if b { "on" } else { "off" }.into()
}

fn keys_out(k: &[ProcKey]) -> impl Iterator<Item = String> + '_ {
    k.iter().map(|k| format!("{}:{}", k.pid, k.created))
}

fn key_in(s: &str) -> Option<ProcKey> {
    let (p, c) = s.split_once(':')?;
    Some(ProcKey { pid: p.parse().ok()?, created: c.parse().ok()? })
}

impl Op {
    pub fn to_args(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        match self {
            Op::End(k) => {
                v.push("end".into());
                v.extend(keys_out(k));
            }
            Op::Suspend(k, on) => {
                v.extend(["suspend".into(), onoff(*on)]);
                v.extend(keys_out(k));
            }
            Op::Efficiency(k, on) => {
                v.extend(["efficiency".into(), onoff(*on)]);
                v.extend(keys_out(k));
            }
            Op::Priority(k, c) => {
                v.extend(["priority".into(), c.to_string()]);
                v.extend(keys_out(k));
            }
            Op::Affinity(k, m) => v.extend(["affinity".into(), m.to_string(), format!("{}:{}", k.pid, k.created)]),
            Op::Dump(k, p) => v.extend(["dump".into(), format!("{}:{}", k.pid, k.created), p.to_string_lossy().into()]),
            Op::Service(verb, name) => v.extend(["service".into(), verb.clone(), name.clone()]),
            Op::Startup(s, i, on) => v.extend(["startup".into(), onoff(*on), s.id().into(), i.clone()]),
            Op::Sensors(on) => v.extend(["sensors".into(), onoff(*on)]),
            Op::Replace(on) => v.extend(["replace".into(), onoff(*on)]),
            Op::Update => v.push("update".into()),
            Op::Close => v.push("close".into()),
            Op::Remove => v.push("remove".into()),
        }
        v
    }

    pub fn from_args(a: &[String]) -> Option<Op> {
        let on = |i: usize| match a.get(i).map(String::as_str) {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        };
        let keys = |from: usize| -> Option<Vec<ProcKey>> {
            let k: Option<Vec<ProcKey>> = a.get(from..)?.iter().map(|s| key_in(s)).collect();
            k.filter(|k| !k.is_empty())
        };
        Some(match a.first()?.as_str() {
            "end" => Op::End(keys(1)?),
            "suspend" => Op::Suspend(keys(2)?, on(1)?),
            "efficiency" => Op::Efficiency(keys(2)?, on(1)?),
            "priority" => {
                let c: u32 = a.get(1)?.parse().ok()?;
                actions::PRIORITIES.iter().find(|p| p.0 == c)?;
                Op::Priority(keys(2)?, c)
            }
            "affinity" => Op::Affinity(key_in(a.get(2)?)?, a.get(1)?.parse().ok().filter(|m| *m != 0)?),
            "dump" => Op::Dump(key_in(a.get(1)?)?, PathBuf::from(a.get(2)?)),
            "service" => {
                let verb = a.get(1)?.as_str();
                if !["start", "stop", "restart"].contains(&verb) {
                    return None;
                }
                Op::Service(verb.into(), a.get(2)?.clone())
            }
            "startup" => Op::Startup(Source::from_id(a.get(2)?)?, a.get(3)?.clone(), on(1)?),
            "sensors" => Op::Sensors(on(1)?),
            "replace" => Op::Replace(on(1)?),
            "update" => Op::Update,
            "close" => Op::Close,
            "remove" => Op::Remove,
            _ => return None,
        })
    }

    pub fn perform(&self) -> windows::core::Result<()> {
        // Every process is tried; the first real failure is what gets reported.
        let each = |k: &[ProcKey], f: &dyn Fn(ProcKey) -> actions::Res| -> actions::Res {
            let mut first = Ok(());
            for k in k {
                if let Err(e) = f(*k) {
                    if !actions::is_gone(&e) && first.is_ok() {
                        first = Err(e);
                    }
                }
            }
            first
        };
        match self {
            Op::End(k) => each(k, &actions::end),
            Op::Suspend(k, on) => each(k, if *on { &actions::suspend } else { &actions::resume }),
            Op::Efficiency(k, on) => each(k, &|k| actions::set_efficiency(k, *on)),
            Op::Priority(k, c) => each(k, &|k| actions::set_priority(k, *c)),
            Op::Affinity(k, m) => actions::set_affinity(*k, *m),
            Op::Dump(k, p) => actions::dump(*k, p),
            Op::Service(verb, name) => match verb.as_str() {
                "start" => crate::services::start(name),
                "stop" => crate::services::stop(name),
                _ => crate::services::restart(name).map_err(|e| e.downcast().unwrap_or_else(|_| ERROR_INVALID_PARAMETER.to_hresult().into())),
            },
            Op::Startup(s, i, on) => crate::startup::set_enabled(*s, i, None, *on),
            // These install files, which only the helper itself does.
            Op::Sensors(_) | Op::Replace(_) | Op::Update | Op::Close | Op::Remove => Err(ERROR_INVALID_PARAMETER.to_hresult().into()),
        }
    }

    pub fn done_text(&self) -> Option<String> {
        match self {
            Op::Sensors(true) => Some("CPU and motherboard sensors are on".into()),
            Op::Sensors(false) => Some("CPU and motherboard sensors are off".into()),
            Op::Replace(true) => Some("Ctrl+Shift+Esc now opens this app".into()),
            Op::Replace(false) => Some("Ctrl+Shift+Esc opens the Windows Task Manager again".into()),
            Op::Update => Some("The installed copy is up to date".into()),
            _ => None,
        }
    }
}

/// Joins arguments so that CommandLineToArgvW splits them back unchanged.
pub fn command_line(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"', '\n']) {
        return a.into();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                slashes = 0;
                out.push('"');
                continue;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
            }
        }
        if c != '\\' {
            out.push(c);
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// Folder only administrators can write to, where the elevated parts live.
pub fn install_dir() -> PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    // Asked from Windows, because a user can change environment variables.
    let find = || unsafe {
        let Ok(p) = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) else { return "C:\\Program Files".into() };
        let s = p.to_string().unwrap_or_else(|_| "C:\\Program Files".into());
        CoTaskMemFree(Some(p.0.cast()));
        PathBuf::from(s)
    };
    BASE.get_or_init(find).join(INSTALL_FOLDER)
}

/// Whether the installed copy came from setup, which then also updates and removes it.
pub fn set_up() -> bool {
    install_dir().join("unins000.exe").exists()
}

/// Whether this program is that copy.
pub fn runs_installed() -> bool {
    let own = std::env::current_exe().ok().and_then(|e| std::fs::canonicalize(e.parent()?).ok());
    set_up() && own.is_some() && own == std::fs::canonicalize(install_dir()).ok()
}

pub fn sensors_installed() -> bool {
    reg_string(HKEY_LOCAL_MACHINE, OWN_KEY, "Sensors").as_deref() == Some("on") && install_dir().join(HELPER_EXE).exists()
}

pub fn mark_sensors(on: bool) -> windows::core::Result<()> {
    if on {
        set_string(OWN_KEY, "Sensors", "on")
    } else {
        unsafe {
            let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, &HSTRING::from(OWN_KEY));
        }
        Ok(())
    }
}

/// Whether an installed copy that is in use differs from the files next to this program.
pub fn outdated() -> bool {
    let Some(own) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) else { return false };
    if set_up() {
        return false;
    }
    let dir = install_dir();
    let replaced = replacement().is_some_and(|r| is_ours(&r));
    let helper = replaced || sensors_installed();
    // The installed copy itself knows no other build.
    std::fs::canonicalize(&own).ok() != std::fs::canonicalize(&dir).ok()
        && [(APP_EXE, replaced), (HELPER_EXE, helper)].iter().any(|(f, used)| *used && own.join(f).exists() && !same_file(&own.join(f), &dir.join(f)))
}

/// Compares contents, the size first because that is quick.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    size(a).is_some() && size(a) == size(b) && matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
}

/// The program that opens in place of Task Manager, if any.
pub fn replacement() -> Option<String> {
    reg_string(HKEY_LOCAL_MACHINE, REPLACE_KEY, "Debugger").filter(|s| !s.trim().is_empty())
}

pub fn is_ours(debugger: &str) -> bool {
    debugger.to_ascii_lowercase().contains(&APP_EXE.to_ascii_lowercase())
}

pub fn set_replacement(app: Option<&Path>) -> windows::core::Result<()> {
    match app {
        Some(p) => set_string(REPLACE_KEY, "Debugger", &format!("\"{}\" --replaces", p.display())),
        None => unsafe {
            let mut k = HKEY::default();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(REPLACE_KEY), None, KEY_SET_VALUE | KEY_WOW64_64KEY, &mut k) != ERROR_SUCCESS {
                return Ok(());
            }
            let r = RegDeleteValueW(k, &HSTRING::from("Debugger"));
            let _ = RegCloseKey(k);
            if r == ERROR_SUCCESS || r.0 == 2 { Ok(()) } else { Err(r.to_hresult().into()) }
        },
    }
}

fn set_string(key: &str, name: &str, value: &str) -> windows::core::Result<()> {
    unsafe {
        let mut k = HKEY::default();
        RegCreateKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(key), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_WOW64_64KEY, None, &mut k, None).ok()?;
        let data: Vec<u8> = wide(value).iter().flat_map(|w| w.to_le_bytes()).collect();
        let r = RegSetValueExW(k, &HSTRING::from(name), None, REG_SZ, Some(&data)).ok();
        let _ = RegCloseKey(k);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(line: &str) -> Vec<String> {
        use windows::Win32::UI::Shell::CommandLineToArgvW;
        unsafe {
            let mut n = 0;
            // The first argument is parsed by different rules, so a program name goes in front.
            let p = CommandLineToArgvW(&HSTRING::from(format!("x.exe {line}")), &mut n);
            std::slice::from_raw_parts(p, n as usize)[1..].iter().map(|s| s.to_string().unwrap()).collect()
        }
    }

    #[test]
    fn operations_survive_the_command_line() {
        let k = ProcKey { pid: 12, created: 133_000_000_000 };
        for op in [
            Op::End(vec![k, ProcKey { pid: 7, created: 9 }]),
            Op::Suspend(vec![k], true),
            Op::Efficiency(vec![k], false),
            Op::Priority(vec![k], 0x80),
            Op::Affinity(k, 0xFF),
            Op::Dump(k, "C:\\Users\\a b\\x (1).DMP".into()),
            Op::Service("restart".into(), "My \"odd\" service\\".into()),
            Op::Startup(Source::MachineRun, "Some App".into(), false),
            Op::Sensors(true),
            Op::Replace(false),
            Op::Update,
            Op::Close,
            Op::Remove,
        ] {
            let args = split(&command_line(&op.to_args()));
            assert_eq!(Op::from_args(&args), Some(op));
        }
    }

    #[test]
    fn files_are_compared_by_content() {
        let d = std::env::temp_dir().join(format!("taskmgr-rs-same-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let put = |n: &str, c: &str| {
            std::fs::write(d.join(n), c).unwrap();
            d.join(n)
        };
        let (a, b, c) = (put("a", "one"), put("b", "one"), put("c", "two"));
        assert!(same_file(&a, &b) && !same_file(&a, &c) && !same_file(&a, &d.join("missing")) && !same_file(&d.join("missing"), &d.join("gone")));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn malformed_requests_are_refused() {
        let f = |s: &str| Op::from_args(&s.split(' ').map(String::from).collect::<Vec<_>>());
        for bad in ["", "end", "end x", "end 1", "suspend maybe 1:2", "priority 7 1:2", "affinity 0 1:2", "service delete x", "startup on nowhere x", "run cmd.exe", "sensors"] {
            assert_eq!(f(bad), None, "{bad}");
        }
    }
}
