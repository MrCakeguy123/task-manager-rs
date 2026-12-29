//! Sends readings to the app over a pipe that only the signed-in user can read.

use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use taskmgr_core::cpu::CpuMonitor;
use taskmgr_core::helper::{pipe_name, write_frame, Frame};
use taskmgr_core::util::Owned;
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND};
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::{board::Board, cpu::Cpu, disks, net::Network};

#[derive(Default)]
struct Latest {
    frame: Mutex<(u64, Arc<Frame>)>,
    changed: Condvar,
    clients: AtomicUsize,
}

pub fn user_sid() -> anyhow::Result<String> {
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t)?;
        let t = Owned(t);
        let mut buf = [0u64; 64];
        let mut n = 0;
        GetTokenInformation(t.0, TokenUser, Some(buf.as_mut_ptr().cast()), 512, &mut n)?;
        let mut s = PWSTR::null();
        ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s)?;
        let out = s.to_string()?;
        LocalFree(Some(HLOCAL(s.0.cast())));
        Ok(out)
    }
}

/// Full access for the system and administrators, reading for this user, nothing for anyone else.
/// The label at the end lets the app connect although it runs without elevation.
fn security(sid: &str) -> String {
    format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;{sid})S:(ML;;NW;;;ME)")
}

/// Where the app finds the readings, and who may open it.
struct Place {
    name: String,
    sddl: String,
}

pub fn serve() -> anyhow::Result<()> {
    let latest = Arc::new(Latest::default());
    let place = Place { name: pipe_name(), sddl: security(&user_sid()?) };
    // Fails when another helper is already serving, before anything is measured twice.
    let first = place.instance(true)?;

    let l = latest.clone();
    std::thread::spawn(move || measure(&l));

    let l = latest.clone();
    std::thread::spawn(move || {
        let mut idle = Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            if l.clients.load(Ordering::Relaxed) > 0 {
                idle = Instant::now();
            } else if idle.elapsed() > Duration::from_secs(20) {
                // The app has gone. Ending the process also ends the event session's consumer.
                finish();
            }
        }
    });
    accept(&place, first, &latest)
}

/// Gives every program that connects its own thread, which sends each new frame.
fn accept(place: &Place, first: Owned, latest: &Arc<Latest>) -> anyhow::Result<()> {
    let mut pipe = first;
    loop {
        unsafe {
            // Fails with "already connected" when the app was faster, which is fine.
            let _ = ConnectNamedPipe(pipe.0, None);
        }
        let client = std::mem::replace(&mut pipe, place.instance(false)?);
        let l = latest.clone();
        l.clients.fetch_add(1, Ordering::Relaxed);
        std::thread::spawn(move || {
            let mut out = unsafe { std::fs::File::from_raw_handle(client.0 .0) };
            std::mem::forget(client);
            let mut seen = 0;
            loop {
                let frame = {
                    let Ok(g) = l.frame.lock() else { break };
                    let Ok((g, _)) = l.changed.wait_timeout_while(g, Duration::from_secs(5), |f| f.0 == seen) else { break };
                    seen = g.0;
                    g.1.clone()
                };
                if write_frame(&mut out, &frame).is_err() {
                    break;
                }
            }
            l.clients.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

fn finish() -> ! {
    // Leaves no event session running.
    drop(Network::start());
    std::process::exit(0);
}

impl Place {
    /// One more end of the pipe, for the next program that connects.
    fn instance(&self, first: bool) -> anyhow::Result<Owned> {
        unsafe {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(self.sddl.as_str()), SDDL_REVISION_1, &mut sd, None)?;
            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
            let mode = if first { PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_OUTBOUND };
            let h = CreateNamedPipeW(&HSTRING::from(self.name.as_str()), mode, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 8, 1 << 16, 0, 0, Some(&sa));
            // Freeing the descriptor may change the error that is reported.
            let failed = h.is_invalid().then(windows::core::Error::from_thread);
            LocalFree(Some(HLOCAL(sd.0)));
            match failed {
                Some(e) => Err(e.into()),
                None => Ok(Owned(h)),
            }
        }
    }
}

fn measure(latest: &Latest) {
    let info = CpuMonitor::new().info;
    let mut notes = Vec::new();
    let mut keep = |e: String| {
        if !e.is_empty() {
            notes.push(e);
        }
    };
    let mut cpu = Cpu::open(&info).map_err(&mut keep).ok();
    let mut board = Board::open().map_err(&mut keep).ok();
    let mut net = Network::start().map_err(&mut keep).ok();
    let mut disk_c = disks::temperatures();
    let chip = board.as_ref().map(|b| b.chip()).unwrap_or_default();
    let startup = Arc::new(taskmgr_core::startup::measured(user_sid().ok().as_deref()));
    let mut owners = taskmgr_core::process::Owners::default();
    let mut tick = 0u64;
    let mut next = Instant::now();
    let mut last_board = (Vec::new(), Instant::now());
    loop {
        tick += 1;
        if tick.is_multiple_of(20) {
            disk_c = disks::temperatures();
        }
        // Another program may hold the board's chip for a moment; the last values bridge that.
        if let Some(b) = board.as_mut().and_then(|b| b.read()) {
            last_board = (b, Instant::now());
        } else if last_board.1.elapsed() > Duration::from_secs(10) {
            last_board.0.clear();
        }
        let frame = Frame {
            cpu: cpu.as_mut().map(|c| c.read()).unwrap_or_default(),
            board_chip: chip.clone(),
            board: last_board.0.clone(),
            disk_c: disk_c.clone(),
            net_ok: net.is_some(),
            net: net.as_mut().map(|n| n.rates()).unwrap_or_default(),
            startup: startup.clone(),
            owners: owners.list(),
            notes: notes.clone(),
        };
        if let Ok(mut g) = latest.frame.lock() {
            *g = (tick, Arc::new(frame));
            latest.changed.notify_all();
        }
        next += Duration::from_secs(1);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if next < Instant::now() {
            next = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_user_may_read_the_pipe() {
        let sid = user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-21-"));
        let s = security(&sid);
        assert!(s.contains(&format!("(A;;FR;;;{sid})")) && !s.contains(";;;WD)") && !s.contains(";;;AU)"));
        unsafe {
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(s), SDDL_REVISION_1, &mut sd, None).unwrap();
            LocalFree(Some(HLOCAL(sd.0)));
        }
    }

    fn publish(l: &Latest, tick: u64) {
        let mut f = Frame { net_ok: true, ..Default::default() };
        f.cpu.package_c = Some(tick as f64);
        *l.frame.lock().unwrap() = (tick, Arc::new(f));
        l.changed.notify_all();
    }

    #[test]
    fn several_programs_get_every_reading() {
        use taskmgr_core::helper::read_frame;
        // Only administrators may add pipe ends in the real helper, so the test grants itself that.
        let place = Place { name: format!("\\\\.\\pipe\\taskmgr-rs-test-{}", std::process::id()), sddl: format!("D:P(A;;FA;;;{})", user_sid().unwrap()) };
        let latest = Arc::new(Latest::default());
        let first = place.instance(true).unwrap();
        assert!(place.instance(true).is_err(), "a second helper must not start");
        let open = {
            let name = place.name.clone();
            move || {
                (0..200)
                    .find_map(|_| {
                        std::thread::sleep(Duration::from_millis(5));
                        std::fs::OpenOptions::new().read(true).open(&name).ok()
                    })
                    .unwrap()
            }
        };
        publish(&latest, 1);
        let l = latest.clone();
        std::thread::spawn(move || accept(&place, first, &l).unwrap());
        let (mut a, mut b) = (open(), open());
        assert_eq!(read_frame(&mut a).unwrap().cpu.package_c, Some(1.0));
        assert_eq!(read_frame(&mut b).unwrap().cpu.package_c, Some(1.0));
        publish(&latest, 2);
        assert_eq!(read_frame(&mut a).unwrap().cpu.package_c, Some(2.0));
        assert_eq!(read_frame(&mut b).unwrap().cpu.package_c, Some(2.0));
        assert_eq!(latest.clients.load(Ordering::Relaxed), 2);
        // A program that has gone is noticed with the next readings.
        drop(a);
        for tick in 3..200 {
            publish(&latest, tick);
            std::thread::sleep(Duration::from_millis(5));
            if latest.clients.load(Ordering::Relaxed) == 1 {
                break;
            }
        }
        assert_eq!(latest.clients.load(Ordering::Relaxed), 1);
        assert!(read_frame(&mut b).unwrap().cpu.package_c >= Some(3.0));
    }
}
