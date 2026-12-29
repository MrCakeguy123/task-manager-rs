//! Puts the elevated parts where only administrators can change them, and registers them.
//!
//! The sensor helper later starts without a prompt, so its program file must not be writable by
//! ordinary programs. That is why it is copied to Program Files first.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};
use taskmgr_core::elevated::{install_dir, is_ours, mark_sensors, replacement, same_file, sensors_installed, set_replacement, set_up, APP_EXE, HELPER_EXE, OTHER_USER, QUIT_MESSAGE, TASK_NAME, WINDOW_CLASS};
use taskmgr_core::util::system_dir;
use taskmgr_core::process::{Proc, ProcMonitor};
use windows::Win32::Foundation::{ERROR_BUSY, ERROR_FILE_NOT_FOUND, ERROR_INSTALL_FAILURE, WIN32_ERROR};

type Res = windows::core::Result<()>;

const NO_WINDOW: u32 = 0x0800_0000;
const DRIVER_SETUP: &str = "PawnIO_setup.exe";

fn io(e: std::io::Error) -> windows::core::Error {
    WIN32_ERROR(e.raw_os_error().unwrap_or(ERROR_INSTALL_FAILURE.0 as i32) as u32).to_hresult().into()
}

fn own_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// Copies a program into the install folder, also while the old copy is running.
fn put(name: &str) -> Res {
    let from = own_dir().map(|d| d.join(name)).filter(|p| p.exists()).ok_or_else(|| windows::core::Error::from(ERROR_FILE_NOT_FOUND.to_hresult()))?;
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(io)?;
    let to = dir.join(name);
    if same_file(&from, &to) {
        return Ok(());
    }
    // Only setup changes what setup has installed.
    if set_up() && to.exists() {
        return Ok(());
    }
    swap(&from, &to)
}

/// The old file stays in its place until the new one is complete: Ctrl+Shift+Esc may point to it.
fn swap(from: &Path, to: &Path) -> Res {
    let beside = |end: &str| PathBuf::from(format!("{}.{end}", to.display()));
    let (new, old) = (beside("new"), beside("old"));
    if let Err(e) = std::fs::copy(from, &new) {
        let _ = std::fs::remove_file(&new);
        return Err(io(e));
    }
    let _ = std::fs::remove_file(&old);
    // A running program cannot be deleted, but it can be renamed.
    let moved = to.exists() && std::fs::rename(to, &old).is_ok();
    let r = std::fs::rename(&new, to).map_err(io);
    if r.is_err() {
        let _ = std::fs::remove_file(&new);
        if moved {
            let _ = std::fs::rename(&old, to);
        }
    } else {
        let _ = std::fs::remove_file(&old);
    }
    r
}

/// Whether the administrator rights belong to another account than the one that is signed in here.
fn other_user() -> bool {
    use windows::core::PWSTR;
    use windows::Win32::System::RemoteDesktop::{WTSFreeMemory, WTSQuerySessionInformationW, WTSUserName, WTS_CURRENT_SESSION};
    let mut p = PWSTR::null();
    let mut n = 0;
    let here = unsafe {
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSUserName, &mut p, &mut n).is_err() {
            return false;
        }
        let s = p.to_string().unwrap_or_default();
        WTSFreeMemory(p.0.cast());
        s
    };
    let me = std::env::var("USERNAME").unwrap_or_default();
    !here.is_empty() && !me.is_empty() && !here.eq_ignore_ascii_case(&me)
}

fn schtasks(args: &[&str]) -> std::io::Result<bool> {
    Command::new(format!("{}\\schtasks.exe", system_dir())).args(args).creation_flags(NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success())
}

/// Runs on request only, for this user, with that user's administrator rights.
fn task_xml(sid: &str, exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Reads hardware sensors for Task Manager RS while that app is open.</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>"{}"</Command><Arguments>serve</Arguments></Exec></Actions>
</Task>"#,
        exe.display()
    )
}

pub fn sensors(on: bool) -> Res {
    if !on {
        let _ = schtasks(&["/End", "/TN", TASK_NAME]);
        let _ = schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]);
        mark_sensors(false)?;
        cleanup();
        return Ok(());
    }
    // The task and its pipe would belong to an account that is not signed in.
    if other_user() {
        return Err(windows::core::HRESULT(OTHER_USER as i32).into());
    }
    ensure_driver()?;
    let _ = schtasks(&["/End", "/TN", TASK_NAME]);
    put(HELPER_EXE)?;
    let xml = install_dir().join("task.xml");
    let text = task_xml(&crate::pipe::user_sid().map_err(|_| windows::core::Error::from(ERROR_INSTALL_FAILURE.to_hresult()))?, &install_dir().join(HELPER_EXE));
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(|u| u.to_le_bytes()));
    std::fs::write(&xml, bytes).map_err(io)?;
    let ok = schtasks(&["/Create", "/TN", TASK_NAME, "/XML", &xml.to_string_lossy(), "/F"]);
    let _ = std::fs::remove_file(&xml);
    if !ok.map_err(io)? {
        return Err(ERROR_INSTALL_FAILURE.to_hresult().into());
    }
    mark_sensors(true)?;
    let _ = schtasks(&["/Run", "/TN", TASK_NAME]);
    Ok(())
}

pub fn replace(on: bool) -> Res {
    if on {
        put(APP_EXE)?;
        put(HELPER_EXE)?;
        return set_replacement(Some(&install_dir().join(APP_EXE)));
    }
    // Leaves another program's setting alone.
    if replacement().is_some_and(|r| is_ours(&r)) {
        set_replacement(None)?;
    }
    cleanup();
    Ok(())
}

/// Brings the installed copies up to this build, for whatever is turned on.
pub fn update() -> Res {
    if sensors_installed() {
        sensors(true)?;
    }
    if replacement().is_some_and(|r| is_ours(&r)) {
        replace(true)?;
    }
    Ok(())
}

/// Programs that run from the install folder, except this one.
fn running() -> Vec<Proc> {
    let dir = format!("{}\\", install_dir().display()).to_lowercase();
    let me = std::process::id();
    let mut l = ProcMonitor::new(1).sample().unwrap_or_default();
    l.retain(|p| p.key.pid != me && p.meta.path.as_deref().is_some_and(|x| x.to_lowercase().starts_with(&dir) && (is(x, APP_EXE) || is(x, HELPER_EXE))));
    l
}

/// Also true for a copy that was renamed to ".old" while it was running.
fn is(path: &str, exe: &str) -> bool {
    taskmgr_core::util::file_name(path).to_lowercase().starts_with(&exe.to_lowercase())
}

/// Ends the installed copies. The app gets the chance to save its history first.
pub fn close() -> Res {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostMessageW};
    let ids: Vec<u32> = running().iter().filter(|p| p.meta.path.as_deref().is_some_and(|x| is(x, APP_EXE))).map(|p| p.key.pid).collect();
    let class = HSTRING::from(WINDOW_CLASS);
    let mut last = None;
    while let Ok(h) = unsafe { FindWindowExW(None, last, &class, None) } {
        last = Some(h);
        // Copies from other folders too: a new one would only bring the running one forward.
        unsafe {
            let _ = PostMessageW(Some(h), QUIT_MESSAGE, WPARAM(0), LPARAM(0));
        }
    }
    let app_runs = || running().iter().any(|p| ids.contains(&p.key.pid));
    for _ in 0..30 {
        if ids.is_empty() || !app_runs() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = schtasks(&["/End", "/TN", TASK_NAME]);
    for _ in 0..15 {
        let left = running();
        if left.is_empty() {
            return Ok(());
        }
        for p in left {
            let _ = taskmgr_core::actions::end(p.key);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Err(ERROR_BUSY.to_hresult().into())
}

/// The first failure is reported, but every step is tried.
pub fn remove() -> Res {
    let replaced = replace(false);
    let closed = close();
    let sensors = if sensors_installed() { sensors(false) } else { Ok(()) };
    remove_old_copies();
    replaced.and(sensors).and(closed)
}

/// Files that were in use during an update.
pub fn remove_old_copies() {
    for f in [APP_EXE, HELPER_EXE] {
        let _ = std::fs::remove_file(install_dir().join(format!("{f}.old")));
    }
}

/// Removes the installed copies once nothing uses them. Those from setup stay until it is uninstalled.
fn cleanup() {
    if set_up() || sensors_installed() || replacement().is_some_and(|r| is_ours(&r)) {
        return;
    }
    let dir = install_dir();
    remove_old_copies();
    for f in [APP_EXE, HELPER_EXE] {
        remove_or_later(&dir.join(f));
        if dir.join(format!("{f}.old")).exists() {
            remove_or_later(&dir.join(format!("{f}.old")));
        }
    }
    // Works only when the folder is empty.
    if std::fs::remove_dir(&dir).is_err() && dir.exists() {
        at_restart(&dir);
    }
}

fn remove_or_later(f: &Path) {
    if std::fs::remove_file(f).is_err() && f.exists() {
        at_restart(f);
    }
}

/// A program that is still running goes away with the next restart of Windows.
fn at_restart(p: &Path) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    unsafe {
        let _ = MoveFileExW(&HSTRING::from(p), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT);
    }
}

/// SHA-256 of the signed PawnIO 2.2.0 installer that ships with the app.
const SETUP_HASH: &str = include_str!("../../../assets/pawnio/PawnIO_setup.sha256");

fn ensure_driver() -> Res {
    if pawnio::is_device_available() {
        return Ok(());
    }
    let setup = own_dir().map(|d| d.join(DRIVER_SETUP)).filter(|p| p.exists()).ok_or_else(|| windows::core::Error::from(ERROR_FILE_NOT_FOUND.to_hresult()))?;
    // Checked and run from the protected folder, so the file cannot be swapped in between.
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(io)?;
    // Another name than the file that setup may have put there.
    let safe = dir.join("driver-setup.exe");
    std::fs::copy(&setup, &safe).map_err(io)?;
    let hash = Sha256::digest(std::fs::read(&safe).map_err(io)?).iter().map(|b| format!("{b:02x}")).collect::<String>();
    let r = if hash == SETUP_HASH.trim() {
        Command::new(&safe).args(["-install", "-silent"]).creation_flags(NO_WINDOW).status().map_err(io).map(|_| ())
    } else {
        Err(ERROR_INSTALL_FAILURE.to_hresult().into())
    };
    let _ = std::fs::remove_file(&safe);
    r?;
    // The driver needs a moment to appear after its setup has finished.
    for _ in 0..40 {
        if pawnio::is_device_available() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(ERROR_INSTALL_FAILURE.to_hresult().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_runs_the_protected_copy_on_request_only() {
        let x = task_xml("S-1-5-21-1", &install_dir().join(HELPER_EXE));
        assert!(x.contains("Program Files") && x.contains("<Arguments>serve</Arguments>") && x.contains("S-1-5-21-1"));
        assert!(!x.contains("<Triggers>"));
    }

    #[test]
    fn a_program_is_replaced_completely_or_not_at_all() {
        let d = std::env::temp_dir().join(format!("taskmgr-rs-swap-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("a.exe"), d.join("b.exe"));
        std::fs::write(&a, "new").unwrap();
        std::fs::write(&b, "old").unwrap();
        assert!(swap(&d.join("missing"), &b).is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"old");
        swap(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        std::fs::remove_dir_all(d).unwrap();
        assert!(is("C:\\X\\TaskManager.exe.old", APP_EXE) && !is("C:\\X\\unins000.exe", APP_EXE));
        assert!(!other_user());
    }

    #[test]
    fn the_bundled_driver_setup_is_the_known_one() {
        let f = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/pawnio/PawnIO_setup.exe");
        let h: String = Sha256::digest(std::fs::read(f).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(h, SETUP_HASH.trim());
    }
}
