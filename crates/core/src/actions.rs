//! Things the user can do to a process. Every call checks the creation time first, so a PID that
//! was reused since the list was drawn is never touched.

use std::path::Path;

use windows::core::{w, HRESULT, HSTRING, PCSTR, PCWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_FOUND, FILETIME, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::{CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_MODE};
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpWithFullMemory, MiniDumpWithFullMemoryInfo, MiniDumpWithHandleData, MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules,
    MiniDumpWriteDump, MINIDUMP_TYPE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{
    GetProcessAffinityMask, GetProcessTimes, OpenProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation, TerminateProcess, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE, PROCESS_VM_READ,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, ShellExecuteW, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, PostMessageW, SetForegroundWindow, ShowWindowAsync, SwitchToThisWindow, SHOW_WINDOW_CMD, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
    WM_CLOSE,
};

use crate::process::{Proc, ProcKey};
use crate::util::Owned;

pub type Res<T = ()> = windows::core::Result<T>;

fn open_checked(key: ProcKey, access: PROCESS_ACCESS_RIGHTS) -> Res<Owned> {
    unsafe {
        let h = Owned(OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, false, key.pid)?);
        let mut t = [FILETIME::default(); 4];
        let [c, e, k, u] = &mut t;
        GetProcessTimes(h.0, c, e, k, u)?;
        let created = ((c.dwHighDateTime as i64) << 32) | c.dwLowDateTime as i64;
        // An exited process stays openable while anything still holds a handle to it.
        let exited = e.dwLowDateTime | e.dwHighDateTime != 0;
        if created != key.created || exited {
            return Err(ERROR_NOT_FOUND.to_hresult().into());
        }
        Ok(h)
    }
}

pub fn is_denied(e: &windows::core::Error) -> bool {
    e.code() == ERROR_ACCESS_DENIED.to_hresult()
}

/// The process exited, or its PID now belongs to something else.
pub fn is_gone(e: &windows::core::Error) -> bool {
    // OpenProcess reports a missing PID as "invalid parameter".
    e.code() == ERROR_NOT_FOUND.to_hresult() || e.code() == HRESULT(0x8007_0057u32 as i32)
}

pub fn end(key: ProcKey) -> Res {
    let h = open_checked(key, PROCESS_TERMINATE)?;
    unsafe { TerminateProcess(h.0, 1) }
}

/// `root` and everything it started, deepest first.
pub fn tree(root: ProcKey, procs: &[Proc]) -> Vec<ProcKey> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let up = out[i];
        for p in procs {
            if p.ppid == up.pid && p.key.created >= up.created && p.key.pid != 0 && !out.contains(&p.key) {
                out.push(p.key);
            }
        }
        i += 1;
    }
    out.reverse();
    out
}

fn ntdll(name: PCSTR, h: HANDLE) -> Res {
    type F = unsafe extern "system" fn(HANDLE) -> i32;
    unsafe {
        let m = GetModuleHandleW(w!("ntdll.dll"))?;
        let f = GetProcAddress(m, name).ok_or_else(windows::core::Error::from_thread)?;
        let st = std::mem::transmute::<_, F>(f)(h);
        if st < 0 { Err(windows::Win32::Foundation::NTSTATUS(st).to_hresult().into()) } else { Ok(()) }
    }
}

pub fn suspend(key: ProcKey) -> Res {
    let h = open_checked(key, PROCESS_SUSPEND_RESUME)?;
    ntdll(PCSTR(c"NtSuspendProcess".as_ptr().cast()), h.0)
}

pub fn resume(key: ProcKey) -> Res {
    let h = open_checked(key, PROCESS_SUSPEND_RESUME)?;
    ntdll(PCSTR(c"NtResumeProcess".as_ptr().cast()), h.0)
}

/// Priority classes with their names, highest first.
pub const PRIORITIES: [(u32, &str); 6] =
    [(0x100, "Realtime"), (0x80, "High"), (0x8000, "Above normal"), (0x20, "Normal"), (0x4000, "Below normal"), (0x40, "Low")];

pub fn priority_label(class: u32) -> &'static str {
    PRIORITIES.iter().find(|p| p.0 == class).map(|p| p.1).unwrap_or("N/A")
}

pub fn set_priority(key: ProcKey, class: u32) -> Res {
    let h = open_checked(key, PROCESS_SET_INFORMATION)?;
    unsafe { SetPriorityClass(h.0, PROCESS_CREATION_FLAGS(class)) }
}

/// Efficiency mode, as Task Manager applies it: low priority plus execution-speed throttling.
pub fn set_efficiency(key: ProcKey, on: bool) -> Res {
    let h = open_checked(key, PROCESS_SET_INFORMATION)?;
    let s = PROCESS_POWER_THROTTLING_STATE {
        Version: 1,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        SetProcessInformation(h.0, ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), std::mem::size_of_val(&s) as u32)?;
        SetPriorityClass(h.0, PROCESS_CREATION_FLAGS(if on { 0x40 } else { 0x20 }))
    }
}

/// (allowed processors, processors in the system) as bit masks.
pub fn affinity(key: ProcKey) -> Res<(usize, usize)> {
    let h = open_checked(key, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let (mut p, mut s) = (0usize, 0usize);
    unsafe { GetProcessAffinityMask(h.0, &mut p, &mut s)? };
    Ok((p, s))
}

pub fn set_affinity(key: ProcKey, mask: usize) -> Res {
    let h = open_checked(key, PROCESS_SET_INFORMATION)?;
    unsafe { SetProcessAffinityMask(h.0, mask) }
}

/// Writes a full memory dump.
pub fn dump(key: ProcKey, file: &Path) -> Res {
    let h = open_checked(key, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
    unsafe {
        let f = Owned(CreateFileW(&HSTRING::from(file), FILE_GENERIC_WRITE.0, FILE_SHARE_MODE(0), None, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, None)?);
        let ty = MINIDUMP_TYPE(
            MiniDumpWithFullMemory.0 | MiniDumpWithHandleData.0 | MiniDumpWithUnloadedModules.0 | MiniDumpWithFullMemoryInfo.0 | MiniDumpWithThreadInfo.0,
        );
        MiniDumpWriteDump(h.0, key.pid, f.0, ty, None, None, None)
    }
}

fn shell(verb: &str, file: &str, args: &str) {
    let args = HSTRING::from(args);
    unsafe {
        ShellExecuteW(None, &HSTRING::from(verb), &HSTRING::from(file), &args, PCWSTR::null(), SW_SHOWNORMAL);
    }
}

pub fn open_file_location(path: &str) {
    shell("open", "explorer.exe", &format!("/select,\"{path}\""));
}

pub fn open(target: &str, args: &str) {
    shell("open", target, args);
}

pub fn search_online(words: &str) {
    let mut q = String::new();
    for b in words.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => q.push(b as char),
            b' ' => q.push('+'),
            _ => q.push_str(&format!("%{b:02X}")),
        }
    }
    shell("open", &format!("https://www.google.com/search?q={q}"), "");
}

pub fn properties(owner: HWND, path: &str) -> Res {
    let file = HSTRING::from(path);
    let mut i = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: owner,
        lpVerb: w!("properties"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut i) }
}

/// Starts a program elevated. Windows asks the user first. Returns its process handle.
pub fn run_elevated(owner: HWND, file: &str, args: &str) -> Res<Owned> {
    let (file, args) = (HSTRING::from(file), HSTRING::from(args));
    let mut i = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: owner,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        nShow: 0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut i)? };
    Ok(Owned(i.hProcess))
}

/// Windows' own "Create new task" box, with the same text Task Manager uses.
pub fn run_new_task(owner: HWND) {
    type RunFileDlg = unsafe extern "system" fn(HWND, isize, PCWSTR, PCWSTR, PCWSTR, u32);
    unsafe {
        let Ok(m) = LoadLibraryW(w!("shell32.dll")) else { return };
        if let Some(f) = GetProcAddress(m, PCSTR(61 as *const u8)) {
            let f: RunFileDlg = std::mem::transmute(f);
            f(
                owner,
                0,
                PCWSTR::null(),
                w!("Create new task"),
                w!("Type the name of a program, folder, document, or Internet resource, and Windows will open it for you."),
                0,
            );
        }
    }
}

pub fn restart_explorer(key: ProcKey) -> Res {
    end(key)?;
    std::thread::spawn(|| {
        // Windows usually restarts the shell itself; start it only if that did not happen.
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let tray = unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) };
        if tray.is_err() {
            open(&format!("{}\\explorer.exe", crate::util::windows_dir()), "");
        }
    });
    Ok(())
}

/// Brings a window to the front, also one that belongs to a program with administrator rights.
pub fn switch_to(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        let shown = !IsIconic(h).as_bool() || show(hwnd, SW_RESTORE).is_ok();
        if !shown || !SetForegroundWindow(h).as_bool() {
            // Made for Alt+Tab, and the only call that Windows allows for programs with higher rights.
            SwitchToThisWindow(h, true);
        }
    }
}

/// Does not wait for the window's program, which may hang.
fn show(hwnd: isize, how: SHOW_WINDOW_CMD) -> Res {
    unsafe { ShowWindowAsync(HWND(hwnd as *mut _), how).ok() }
}

pub fn minimize(hwnd: isize) -> Res {
    show(hwnd, SW_MINIMIZE)
}

pub fn maximize(hwnd: isize) -> Res {
    show(hwnd, SW_MAXIMIZE)
}

pub fn close_window(hwnd: isize) -> Res {
    unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, Default::default(), Default::default()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ProcMonitor;
    use std::process::{Child, Command};

    /// A harmless process that waits, started only for the test.
    fn victim() -> (Child, ProcKey) {
        let child = Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let mut m = ProcMonitor::new(1);
        let key = m.sample().unwrap().into_iter().find(|p| p.key.pid == child.id()).unwrap().key;
        (child, key)
    }

    #[test]
    fn windows_that_are_gone_are_reported() {
        assert!(minimize(1).is_err() && maximize(1).is_err() && close_window(1).is_err());
        switch_to(1);
    }

    fn status(key: ProcKey) -> Option<Proc> {
        ProcMonitor::new(1).sample().unwrap().into_iter().find(|p| p.key == key)
    }

    #[test]
    fn priority_efficiency_affinity_and_suspend_take_effect() {
        let (mut child, key) = victim();
        set_priority(key, 0x4000).unwrap();
        assert_eq!(status(key).unwrap().priority_class, 0x4000);
        set_efficiency(key, true).unwrap();
        assert!(status(key).unwrap().status.eco);
        set_efficiency(key, false).unwrap();
        let p = status(key).unwrap();
        assert!(!p.status.eco && p.priority_class == 0x20);
        let (mask, system) = affinity(key).unwrap();
        assert_eq!(mask, system);
        set_affinity(key, 1).unwrap();
        assert_eq!(affinity(key).unwrap().0, 1);
        suspend(key).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(status(key).unwrap().status.suspended);
        resume(key).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!status(key).unwrap().status.suspended);
        end(key).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(1));
    }

    #[test]
    fn a_reused_pid_is_refused() {
        let (mut child, key) = victim();
        let stale = ProcKey { created: key.created - 1, ..key };
        let e = end(stale).unwrap_err();
        assert!(is_gone(&e));
        assert!(child.try_wait().unwrap().is_none(), "the process must still run");
        end(key).unwrap();
        child.wait().unwrap();
        assert!(is_gone(&end(key).unwrap_err()));
    }

    #[test]
    fn protected_processes_report_denied() {
        let csrss = ProcMonitor::new(1).sample().unwrap().into_iter().find(|p| &*p.name == "csrss.exe").unwrap();
        // Asks for a handle only; nothing is ended here.
        assert!(is_denied(&open_checked(csrss.key, PROCESS_TERMINATE).err().unwrap()));
    }

    #[test]
    fn trees_are_ended_from_the_leaves() {
        let p = |pid, ppid, created| Proc { key: ProcKey { pid, created }, ppid, ..Default::default() };
        let list = [p(1, 0, 1), p(2, 1, 2), p(3, 2, 3), p(4, 1, 0), p(5, 9, 9)];
        // PID 4 is older than its supposed parent, so it is not a child.
        assert_eq!(tree(list[0].key, &list).iter().map(|k| k.pid).collect::<Vec<_>>(), [3, 2, 1]);
    }

    #[test]
    fn dumps_are_written() {
        let (mut child, key) = victim();
        let f = std::env::temp_dir().join(format!("taskmgr-rs-test-{}.dmp", key.pid));
        dump(key, &f).unwrap();
        let head = std::fs::read(&f).unwrap();
        let _ = std::fs::remove_file(&f);
        end(key).unwrap();
        child.wait().unwrap();
        assert_eq!(&head[..4], b"MDMP");
    }
}
