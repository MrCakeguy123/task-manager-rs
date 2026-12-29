//! Windows services: list, state, hosting process and control.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QueryServiceConfig2W,
    QueryServiceConfigW, QueryServiceStatusEx, StartServiceW, ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW,
    SC_ENUM_PROCESS_INFO, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SC_STATUS_PROCESS_INFO,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS,
    SERVICE_START, SERVICE_STATE_ALL, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_WIN32,
};

use crate::util::arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    #[default]
    Stopped,
    Starting,
    Stopping,
    Running,
    Continuing,
    Pausing,
    Paused,
}

impl State {
    fn from(v: u32) -> Self {
        match v {
            2 => State::Starting,
            3 => State::Stopping,
            4 => State::Running,
            5 => State::Continuing,
            6 => State::Pausing,
            7 => State::Paused,
            _ => State::Stopped,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            State::Stopped => "Stopped",
            State::Starting => "Starting",
            State::Stopping => "Stopping",
            State::Running => "Running",
            State::Continuing => "Continuing",
            State::Pausing => "Pausing",
            State::Paused => "Paused",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Service {
    pub name: Arc<str>,
    pub display: Arc<str>,
    pub description: Arc<str>,
    pub group: Arc<str>,
    pub account: Arc<str>,
    pub start: &'static str,
    pub pid: u32,
    pub state: State,
    pub can_stop: bool,
}

#[derive(Clone, Debug, Default)]
struct Config {
    description: Arc<str>,
    group: Arc<str>,
    account: Arc<str>,
    start: &'static str,
}

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn manager(access: u32) -> Result<Sc> {
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(Sc).context("open the service manager")
}

/// Configuration changes rarely, so it is read once per service.
fn cache() -> &'static Mutex<HashMap<Arc<str>, Config>> {
    static C: OnceLock<Mutex<HashMap<Arc<str>, Config>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

pub fn list() -> Result<Vec<Service>> {
    let scm = manager(SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)?;
    let (mut need, mut count, mut resume) = (0u32, 0u32, 0u32);
    // The service manager accepts at most 256 KB per call; longer lists continue through `resume`.
    let mut buf: Vec<u64> = vec![0; 32_000];
    let mut out = Vec::with_capacity(400);
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), buf.len() * 8) };
        let r = unsafe {
            EnumServicesStatusExW(scm.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, Some(bytes), &mut need, &mut count, Some(&mut resume), PCWSTR::null())
        };
        let more = match &r {
            Ok(()) => false,
            // ERROR_MORE_DATA
            Err(e) if e.code().0 as u32 & 0xFFFF == 234 => true,
            Err(e) => anyhow::bail!("list services: {e}"),
        };
        let rows = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<ENUM_SERVICE_STATUS_PROCESSW>(), count as usize) };
        for r in rows {
            let name = arc(&unsafe { r.lpServiceName.to_string() }.unwrap_or_default());
            let display = arc(&unsafe { r.lpDisplayName.to_string() }.unwrap_or_default());
            let c = cache.entry(name.clone()).or_insert_with(|| config(&scm, &name)).clone();
            let s = &r.ServiceStatusProcess;
            out.push(Service {
                name,
                display,
                description: c.description,
                group: c.group,
                account: c.account,
                start: c.start,
                pid: s.dwProcessId,
                state: State::from(s.dwCurrentState.0),
                can_stop: s.dwControlsAccepted & 1 != 0,
            });
        }
        if !more || count == 0 {
            break;
        }
    }
    Ok(out)
}

fn config(scm: &Sc, name: &str) -> Config {
    let mut c = Config::default();
    unsafe {
        let Ok(s) = OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_QUERY_CONFIG).map(Sc) else { return c };
        let mut buf = vec![0u64; 1024];
        let mut need = 0u32;
        let q = buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        if QueryServiceConfigW(s.0, Some(q), 8192, &mut need).is_ok() {
            let path = (*q).lpBinaryPathName.to_string().unwrap_or_default();
            c.group = arc(&svchost_group(&path).unwrap_or_default());
            c.account = arc(&account_name(&(*q).lpServiceStartName.to_string().unwrap_or_default()));
            c.start = match (*q).dwStartType.0 {
                2 => "Automatic",
                3 => "Manual",
                4 => "Disabled",
                _ => "",
            };
        }
        let bytes = std::slice::from_raw_parts_mut(buf.as_mut_ptr().cast::<u8>(), 8192);
        if QueryServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, Some(bytes), &mut need).is_ok() {
            let d = &*(buf.as_ptr().cast::<SERVICE_DESCRIPTIONW>());
            if !d.lpDescription.0.is_null() {
                c.description = arc(&d.lpDescription.to_string().unwrap_or_default());
            }
        }
    }
    c
}

/// "...\svchost.exe -k netsvcs -p -s Themes" belongs to group "netsvcs".
fn svchost_group(command: &str) -> Option<String> {
    let mut words = command.split_whitespace();
    while let Some(w) = words.next() {
        if w.eq_ignore_ascii_case("-k") {
            return words.next().map(str::to_string);
        }
    }
    None
}

fn account_name(start_name: &str) -> String {
    match start_name.to_ascii_lowercase().as_str() {
        "" | "localsystem" | ".\\localsystem" => "SYSTEM".into(),
        "nt authority\\localservice" => "LOCAL SERVICE".into(),
        "nt authority\\networkservice" => "NETWORK SERVICE".into(),
        _ => start_name.rsplit('\\').next().unwrap_or(start_name).into(),
    }
}

/// Account of each process that hosts a service.
pub fn accounts_by_pid() -> HashMap<u32, Arc<str>> {
    list().unwrap_or_default().into_iter().filter(|s| s.pid != 0 && !s.account.is_empty()).map(|s| (s.pid, s.account)).collect()
}

/// Services hosted by each process.
pub fn by_pid(list: &[Service]) -> HashMap<u32, Vec<Service>> {
    let mut m: HashMap<u32, Vec<Service>> = HashMap::new();
    for s in list.iter().filter(|s| s.pid != 0) {
        m.entry(s.pid).or_default().push(s.clone());
    }
    m
}

pub fn start(name: &str) -> windows::core::Result<()> {
    unsafe {
        let scm = Sc(OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)?);
        let s = Sc(OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_START)?);
        StartServiceW(s.0, None)
    }
}

pub fn stop(name: &str) -> windows::core::Result<()> {
    unsafe {
        let scm = Sc(OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)?);
        let s = Sc(OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_STOP)?);
        let mut st = SERVICE_STATUS::default();
        ControlService(s.0, SERVICE_CONTROL_STOP, &mut st)
    }
}

pub fn state(name: &str) -> Option<State> {
    unsafe {
        let scm = Sc(OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?);
        let s = Sc(OpenServiceW(scm.0, &HSTRING::from(name), SERVICE_QUERY_STATUS).ok()?);
        let mut st = SERVICE_STATUS_PROCESS::default();
        let mut need = 0u32;
        let b = std::slice::from_raw_parts_mut((&mut st as *mut SERVICE_STATUS_PROCESS).cast::<u8>(), std::mem::size_of_val(&st));
        QueryServiceStatusEx(s.0, SC_STATUS_PROCESS_INFO, Some(b), &mut need).ok()?;
        Some(State::from(st.dwCurrentState.0))
    }
}

/// Stops the service, waits for it, then starts it again.
pub fn restart(name: &str) -> Result<()> {
    if state(name) != Some(State::Stopped) {
        stop(name)?;
        for _ in 0..150 {
            if state(name) == Some(State::Stopped) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    start(name)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_come_from_the_command_line() {
        assert_eq!(svchost_group("C:\\WINDOWS\\system32\\svchost.exe -k netsvcs -p -s Themes").as_deref(), Some("netsvcs"));
        assert_eq!(svchost_group("\"C:\\Program Files\\x\\y.exe\""), None);
    }

    #[test]
    fn accounts_have_short_names() {
        assert_eq!(account_name("NT AUTHORITY\\LocalService"), "LOCAL SERVICE");
        assert_eq!(account_name("LocalSystem"), "SYSTEM");
        assert_eq!(account_name(".\\bob"), "bob");
    }

    #[test]
    fn this_pc_has_running_services() {
        let l = list().unwrap();
        assert!(l.len() > 50);
        let rpc = l.iter().find(|s| s.name.eq_ignore_ascii_case("RpcSs")).unwrap();
        assert!(rpc.state == State::Running && rpc.pid != 0 && &*rpc.group == "rpcss" && !rpc.description.is_empty());
    }
}
