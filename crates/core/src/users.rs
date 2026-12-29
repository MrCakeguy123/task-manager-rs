//! Signed-in users and their sessions.

use std::sync::Arc;

use windows::core::PWSTR;
use windows::Win32::System::RemoteDesktop::{
    WTSActive, WTSClientName, WTSConnected, WTSDisconnectSession, WTSDisconnected, WTSEnumerateSessionsExW,
    WTSFreeMemory, WTSFreeMemoryExW, WTSLogoffSession, WTSQuerySessionInformationW, WTSTypeSessionInfoLevel1,
    WTS_SESSION_INFO_1W,
};

use crate::util::arc;

#[derive(Clone, Debug)]
pub struct Session {
    pub id: u32,
    pub user: Arc<str>,
    pub domain: Arc<str>,
    pub active: bool,
    pub status: &'static str,
    /// Session name, e.g. "Console" or "RDP-Tcp#3".
    pub kind: Arc<str>,
    pub client: Arc<str>,
}

pub fn sessions() -> Vec<Session> {
    let mut out = Vec::new();
    let mut level = 1u32;
    let mut list: *mut WTS_SESSION_INFO_1W = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe {
        if WTSEnumerateSessionsExW(None, &mut level, 0, &mut list, &mut count).is_err() {
            return out;
        }
        for s in std::slice::from_raw_parts(list, count as usize) {
            let text = |p: PWSTR| if p.0.is_null() { arc("") } else { arc(&p.to_string().unwrap_or_default()) };
            let user = text(s.pUserName);
            if user.is_empty() {
                continue;
            }
            out.push(Session {
                id: s.SessionId,
                user,
                domain: text(s.pDomainName),
                active: s.State == WTSActive,
                status: if s.State == WTSActive || s.State == WTSConnected {
                    ""
                } else if s.State == WTSDisconnected {
                    "Disconnected"
                } else {
                    "Idle"
                },
                kind: text(s.pSessionName),
                client: client_name(s.SessionId),
            });
        }
        let _ = WTSFreeMemoryExW(WTSTypeSessionInfoLevel1, list.cast(), count);
    }
    out
}

fn client_name(id: u32) -> Arc<str> {
    let mut p = PWSTR::null();
    let mut n = 0u32;
    unsafe {
        if WTSQuerySessionInformationW(None, id, WTSClientName, &mut p, &mut n).is_err() || p.0.is_null() {
            return arc("");
        }
        let s = arc(&p.to_string().unwrap_or_default());
        WTSFreeMemory(p.0.cast());
        s
    }
}

pub fn disconnect(id: u32) -> windows::core::Result<()> {
    unsafe { WTSDisconnectSession(None, id, false) }
}

pub fn sign_out(id: u32) -> windows::core::Result<()> {
    unsafe { WTSLogoffSession(None, id, false) }
}
