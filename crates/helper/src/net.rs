//! Bytes sent and received per process, from the kernel's network events.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::core::{w, GUID, PCWSTR, PWSTR};
use windows::Win32::System::Diagnostics::Etw::*;

const PROVIDER: GUID = GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);
const SESSION: PCWSTR = w!("TaskManagerRS-Network");

type Counts = Mutex<HashMap<u32, (u64, u64)>>;

pub struct Network {
    counts: Arc<Counts>,
    last: Instant,
    handle: CONTROLTRACE_HANDLE,
}

/// PID, bytes and direction (true = sent) of one event.
fn decode(id: u16, data: &[u8]) -> Option<(u32, u32, bool)> {
    let sent = match id {
        10 | 26 | 42 | 58 => true,
        11 | 27 | 43 | 59 => false,
        _ => return None,
    };
    let word = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let (pid, size) = (word(0)?, word(4)?);
    // Traffic of a program with itself or another local one never reaches the network.
    let v6 = matches!(id, 26 | 27 | 58 | 59);
    let local = if v6 { data.get(8..24).is_some_and(|a| a[..15].iter().all(|b| *b == 0) && a[15] == 1) } else { data.get(8) == Some(&127) };
    (!local).then_some((pid, size, sent))
}

unsafe extern "system" fn on_event(e: *mut EVENT_RECORD) {
    let e = &*e;
    if e.EventHeader.ProviderId != PROVIDER || e.UserData.is_null() || e.UserContext.is_null() {
        return;
    }
    let data = std::slice::from_raw_parts(e.UserData as *const u8, e.UserDataLength as usize);
    if let Some((pid, size, sent)) = decode(e.EventHeader.EventDescriptor.Id, data) {
        let counts = &*(e.UserContext as *const Counts);
        if let Ok(mut m) = counts.lock() {
            let c = m.entry(pid).or_default();
            if sent {
                c.0 += size as u64;
            } else {
                c.1 += size as u64;
            }
        }
    }
}

/// Session properties followed by room for the session's name.
fn properties() -> Vec<u64> {
    let size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + 256;
    let mut buf = vec![0u64; size / 8 + 1];
    let p = unsafe { &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
    p.Wnode.BufferSize = size as u32;
    p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    p.Wnode.ClientContext = 1;
    p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    p.FlushTimer = 1;
    p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    buf
}

fn stop(handle: CONTROLTRACE_HANDLE) {
    let mut p = properties();
    unsafe {
        let _ = ControlTraceW(handle, SESSION, p.as_mut_ptr().cast(), EVENT_TRACE_CONTROL_STOP);
    }
}

impl Network {
    pub fn start() -> Result<Self, String> {
        // A helper that was ended by force leaves its session behind.
        stop(CONTROLTRACE_HANDLE::default());
        let counts: Arc<Counts> = Arc::default();
        unsafe {
            let mut p = properties();
            let mut handle = CONTROLTRACE_HANDLE::default();
            let e = StartTraceW(&mut handle, SESSION, p.as_mut_ptr().cast());
            if e.0 != 0 {
                return Err(format!("Send and receive rates: Windows refused the event session ({})", e.0));
            }
            // Keywords 0x10 and 0x20 are IPv4 and IPv6.
            let e = EnableTraceEx2(handle, &PROVIDER, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, 0x30, 0, 0, None);
            if e.0 != 0 {
                stop(handle);
                return Err(format!("Send and receive rates: network events are unavailable ({})", e.0));
            }
            let for_thread = counts.clone();
            std::thread::spawn(move || {
                let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(SESSION.0 as *mut u16), ..Default::default() };
                log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
                log.Anonymous2.EventRecordCallback = Some(on_event);
                log.Context = Arc::as_ptr(&for_thread) as *mut _;
                let t = OpenTraceW(&mut log);
                if t.Value != u64::MAX {
                    // Returns when the session is stopped. `for_thread` lives until then.
                    let _ = ProcessTrace(&[t], None, None);
                    let _ = CloseTrace(t);
                }
                drop(for_thread);
            });
            Ok(Self { counts, last: Instant::now(), handle })
        }
    }

    /// Bytes per second since the previous call.
    pub fn rates(&mut self) -> HashMap<u32, (f64, f64)> {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f64().max(0.001);
        self.last = now;
        let taken = self.counts.lock().map(|mut m| std::mem::take(&mut *m)).unwrap_or_default();
        taken.into_iter().map(|(p, (s, r))| (p, (s as f64 / dt, r as f64 / dt))).collect()
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        stop(self.handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_decoded() {
        let mut d = Vec::new();
        d.extend(4321u32.to_le_bytes());
        d.extend(1500u32.to_le_bytes());
        d.extend([93, 184, 216, 34, 192, 168, 4, 60]);
        assert_eq!(decode(10, &d), Some((4321, 1500, true)));
        assert_eq!(decode(11, &d), Some((4321, 1500, false)));
        assert_eq!(decode(12, &d), None);
        d[8] = 127;
        assert_eq!(decode(10, &d), None);
        assert_eq!(decode(10, &d[..6]), None);
        let mut six = d[..8].to_vec();
        six.extend([0u8; 15]);
        six.push(1);
        assert_eq!(decode(26, &six), None);
    }
}
