//! Talks to the elevated helper program and reports what is installed.

use std::path::PathBuf;

use taskmgr_core::actions::run_elevated;
use taskmgr_core::elevated::{self, command_line, HELPER_EXE};
pub use taskmgr_core::elevated::Op;
use taskmgr_core::util::Owned;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject, INFINITE};

use crate::app::Page;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub sensors: bool,
    pub driver: bool,
    /// Whether Ctrl+Shift+Esc opens this app.
    pub replaced: bool,
    /// Another program that took over Task Manager.
    pub other: Option<String>,
    /// The installed copy comes from another build than this one.
    pub outdated: bool,
    /// Starts in the notification area at sign-in.
    pub autostart: bool,
    /// Setup put this copy in place, so an update can install itself.
    pub set_up: bool,
}

pub fn status() -> Status {
    let r = elevated::replacement();
    Status {
        sensors: elevated::sensors_installed(),
        driver: driver_present(),
        replaced: r.as_deref().is_some_and(elevated::is_ours),
        other: r.filter(|r| !elevated::is_ours(r)),
        outdated: elevated::outdated(),
        autostart: autostart(),
        set_up: elevated::runs_installed(),
    }
}

const RUN_NAME: &str = "TaskManagerRS";

fn autostart_command() -> Option<String> {
    Some(format!("\"{}\" --tray", std::env::current_exe().ok()?.display()))
}

fn autostart() -> bool {
    let c = taskmgr_core::startup::run_command(RUN_NAME);
    c.is_some() && c == autostart_command()
}

pub fn set_autostart(on: bool) -> bool {
    let c = autostart_command();
    taskmgr_core::startup::set_run(RUN_NAME, c.as_deref().filter(|_| on)).is_ok()
}

/// Runs a downloaded setup, which asks for administrator rights itself, closes this app and opens it
/// again. Returns only when that did not happen.
pub fn run_setup(setup: &std::path::Path) -> Result<(), String> {
    let s = std::process::Command::new(setup).args(["/SP-", "/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/reopen=1"]).status().map_err(|e| e.to_string())?;
    if s.success() { Ok(()) } else { Err("The update was not installed.".into()) }
}

fn driver_present() -> bool {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    taskmgr_core::util::RegKey::open(HKEY_LOCAL_MACHINE, "SYSTEM\\CurrentControlSet\\Services\\PawnIO", Default::default()).is_some()
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut t = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t).is_err() {
            return false;
        }
        let t = Owned(t);
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        GetTokenInformation(t.0, TokenElevation, Some((&mut e as *mut TOKEN_ELEVATION).cast()), 4, &mut n).is_ok() && e.TokenIsElevated != 0
    }
}

fn helper() -> Option<PathBuf> {
    let own = std::env::current_exe().ok()?.parent()?.join(HELPER_EXE);
    let installed = elevated::install_dir().join(HELPER_EXE);
    // What setup installed is not replaced by files from another folder.
    (if elevated::set_up() { [installed, own] } else { [own, installed] }).into_iter().find(|p| p.exists())
}

/// Runs one operation elevated and waits for it. Windows shows its own prompt first.
pub fn run(owner: HWND, op: &Op) -> Result<(), String> {
    let exe = helper().ok_or("The helper program (taskmgr-helper.exe) is missing next to the app.")?;
    let p = run_elevated(owner, &exe.to_string_lossy(), &command_line(&op.to_args())).map_err(|e| {
        // 1223 = the user answered No.
        if e.code().0 as u32 & 0xFFFF == 1223 { "Cancelled. Nothing was changed.".to_string() } else { format!("The helper could not be started: {}", e.message()) }
    })?;
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(p.0, INFINITE);
        let _ = GetExitCodeProcess(p.0, &mut code);
    }
    if code == 0 {
        return Ok(());
    }
    if code == elevated::OTHER_USER {
        return Err("The sensors need a user account with administrator rights of its own.".into());
    }
    let hr = if code & 0x8000_0000 != 0 { code } else { 0x8007_0000 | code };
    Err(format!("Windows refused, even with administrator rights: {}", windows::core::HRESULT(hr as i32).message().trim()))
}

pub fn restart_elevated(owner: HWND, page: Page) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = [format!("--page={page:?}"), "--take-over".into()];
    run_elevated(owner, &me.to_string_lossy(), &command_line(&args)).map(|_| ()).map_err(|e| e.message())
}

/// Starts the installed sensor helper. Its scheduled task needs no prompt.
pub fn start_sensors() {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    if elevated::sensors_installed() {
        let _ = std::process::Command::new(format!("{}\\schtasks.exe", taskmgr_core::util::system_dir()))
            .args(["/Run", "/TN", elevated::TASK_NAME])
            .creation_flags(NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

const PASS: windows::core::PCWSTR = windows::core::w!("Local\\TaskManagerRS-OpenOriginal");

/// The original starts itself again with administrator rights, and Windows redirects that start here.
/// While a pass is open, the copy that gets it hands over to the original.
fn open_pass() {
    use windows::Win32::System::Threading::CreateEventW;
    if let Ok(e) = unsafe { CreateEventW(None, true, false, PASS) } {
        let e = Owned(e);
        std::thread::spawn(move || unsafe {
            WaitForSingleObject(e.0, 15_000);
            drop(e);
        });
    }
}

/// Uses up the pass. True when this copy was started in place of the original on purpose.
pub fn take_pass() -> bool {
    use windows::Win32::System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE};
    let Ok(e) = (unsafe { OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE, false, PASS) }) else { return false };
    let e = Owned(e);
    unsafe { WaitForSingleObject(e.0, 0).0 != 0 && SetEvent(e.0).is_ok() }
}

/// Opens the original Task Manager even while this app replaces it: a process created for debugging
/// skips the redirection.
pub fn open_windows_task_manager() -> bool {
    // A second copy could not wake one that already runs with administrator rights.
    if let Ok(h) = unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(windows::core::w!("TaskManagerWindow"), windows::core::PCWSTR::null()) } {
        taskmgr_core::actions::switch_to(h.0 as isize);
        return true;
    }
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Diagnostics::Debug::{DebugActiveProcessStop, DebugSetProcessKillOnExit};
    use windows::Win32::System::Threading::{CreateProcessW, DEBUG_ONLY_THIS_PROCESS, PROCESS_INFORMATION, STARTUPINFOW};
    let path = format!("{}\\Taskmgr.exe", taskmgr_core::util::system_dir());
    if !elevated::replacement().is_some_and(|r| elevated::is_ours(&r)) {
        taskmgr_core::actions::open(&path, "");
        return true;
    }
    if !is_elevated() {
        open_pass();
    }
    unsafe {
        // Without this, an unelevated start fails because the program asks for elevation.
        std::env::set_var("__COMPAT_LAYER", "RunAsInvoker");
        let mut cmd = taskmgr_core::util::wide(&format!("\"{path}\""));
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let ok = CreateProcessW(PCWSTR::null(), Some(PWSTR(cmd.as_mut_ptr())), None, None, false, DEBUG_ONLY_THIS_PROCESS, None, PCWSTR::null(), &si, &mut pi).is_ok();
        std::env::remove_var("__COMPAT_LAYER");
        if ok {
            let _ = DebugSetProcessKillOnExit(false);
            let _ = DebugActiveProcessStop(pi.dwProcessId);
            drop((Owned(pi.hProcess), Owned(pi.hThread)));
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_works_once() {
        assert!(!take_pass());
        open_pass();
        assert!(take_pass());
        assert!(!take_pass());
    }
}
