//! Data from the elevated helper: CPU sensors, board fans and split network rates.
//!
//! The helper only sends. It accepts no commands, so a program that connects to it gains nothing
//! beyond these readings.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::startup::Impact;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct CpuSensors {
    pub package_c: Option<f64>,
    pub max_core_c: Option<f64>,
    pub tjmax_c: Option<f64>,
    /// One value per physical core.
    #[serde(default)]
    pub cores_c: Vec<f64>,
    pub package_w: Option<f64>,
    pub core_w: Option<f64>,
    pub core_v: Option<f64>,
    #[serde(default)]
    pub throttling: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum BoardKind {
    Temperature,
    Fan,
    Voltage,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BoardReading {
    pub kind: BoardKind,
    pub name: String,
    pub value: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    pub cpu: CpuSensors,
    #[serde(default)]
    pub board_chip: String,
    #[serde(default)]
    pub board: Vec<BoardReading>,
    /// Temperatures of SATA drives by disk number; only administrators may read them.
    #[serde(default)]
    pub disk_c: HashMap<u32, f64>,
    /// PID to bytes per second (sent, received).
    #[serde(default)]
    pub net: HashMap<u32, (f64, f64)>,
    #[serde(default)]
    pub net_ok: bool,
    /// Lowercase program paths and what they cost at the last sign-ins.
    #[serde(default)]
    pub startup: Arc<HashMap<String, Impact>>,
    /// User names by PID; Windows tells them only to administrators.
    #[serde(default)]
    pub owners: HashMap<u32, Arc<str>>,
    /// Why a source has no data, in plain words.
    #[serde(default)]
    pub notes: Vec<String>,
}

const MAX_FRAME: usize = 4 << 20;

pub fn pipe_name() -> String {
    let mut session = 0u32;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut session);
    }
    format!("\\\\.\\pipe\\taskmgr-rs-helper-{session}")
}

pub fn write_frame(w: &mut impl Write, f: &Frame) -> std::io::Result<()> {
    let body = serde_json::to_vec(f)?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> std::io::Result<Frame> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

#[derive(Default)]
struct State {
    frame: Mutex<Option<(Instant, Arc<Frame>)>>,
    stop: AtomicBool,
}

/// Keeps a connection to the helper whenever one is running.
pub struct HelperLink(Arc<State>);

impl HelperLink {
    pub fn start() -> Self {
        let state = Arc::new(State::default());
        let s = state.clone();
        let _ = std::thread::Builder::new().name("helper-link".into()).spawn(move || {
            let name = pipe_name();
            while !s.stop.load(Ordering::Relaxed) {
                if let Ok(mut pipe) = std::fs::OpenOptions::new().read(true).open(&name) {
                    while let Ok(f) = read_frame(&mut pipe) {
                        if let Ok(mut g) = s.frame.lock() {
                            *g = Some((Instant::now(), Arc::new(f)));
                        }
                        if s.stop.load(Ordering::Relaxed) {
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        });
        Self(state)
    }

    /// The newest frame, or `None` when the helper is not running.
    pub fn latest(&self) -> Option<Arc<Frame>> {
        let g = self.0.frame.lock().ok()?;
        g.as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(4)).map(|(_, f)| f.clone())
    }
}

impl Drop for HelperLink {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_survive_the_pipe_format() {
        let mut f = Frame { net_ok: true, ..Default::default() };
        f.cpu.package_c = Some(51.0);
        f.net.insert(42, (1.5, 2.5));
        f.board.push(BoardReading { kind: BoardKind::Fan, name: "CPU fan".into(), value: 1200.0 });
        let mut b = Vec::new();
        write_frame(&mut b, &f).unwrap();
        write_frame(&mut b, &Frame::default()).unwrap();
        let mut r = &b[..];
        assert_eq!(read_frame(&mut r).unwrap(), f);
        assert_eq!(read_frame(&mut r).unwrap(), Frame::default());
        assert!(read_frame(&mut r).is_err());
    }

    #[test]
    fn oversized_and_broken_frames_are_errors() {
        assert!(read_frame(&mut &[0xFF, 0xFF, 0xFF, 0xFF, 0][..]).is_err());
        assert!(read_frame(&mut &[2, 0, 0, 0, b'{', b'x'][..]).is_err());
    }
}
