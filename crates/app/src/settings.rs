//! Preferences, saved as JSON next to the recorded history.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::app::Page;
use crate::table::TableCfg;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Look {
    #[default]
    System,
    Light,
    Dark,
}

impl Look {
    pub const ALL: [Look; 3] = [Look::System, Look::Light, Look::Dark];
    pub fn label(self) -> &'static str {
        match self {
            Look::System => "Use system setting",
            Look::Light => "Light",
            Look::Dark => "Dark",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speed {
    High,
    #[default]
    Normal,
    Low,
    Paused,
}

impl Speed {
    pub const ALL: [Speed; 4] = [Speed::High, Speed::Normal, Speed::Low, Speed::Paused];
    pub fn label(self) -> &'static str {
        match self {
            Speed::High => "High",
            Speed::Normal => "Normal",
            Speed::Low => "Low",
            Speed::Paused => "Paused",
        }
    }
    pub fn interval(self) -> Option<Duration> {
        match self {
            Speed::High => Some(Duration::from_millis(500)),
            Speed::Normal => Some(Duration::from_secs(1)),
            Speed::Low => Some(Duration::from_secs(4)),
            Speed::Paused => None,
        }
    }
    /// Length of a full graph.
    pub fn span(self) -> &'static str {
        match self {
            Speed::High => "30 seconds",
            Speed::Low => "4 minutes",
            _ => "60 seconds",
        }
    }
    pub fn step_s(self) -> f64 {
        self.interval().map(|d| d.as_secs_f64()).unwrap_or(1.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CpuGraph {
    #[default]
    Overall,
    Logical,
}

/// Limits in degrees Celsius; `None` turns an alert off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertLimits {
    pub cpu: Option<u32>,
    pub gpu: Option<u32>,
    pub drive: Option<u32>,
    pub fans: bool,
}

impl Default for AlertLimits {
    fn default() -> Self {
        Self { cpu: Some(95), gpu: Some(90), drive: Some(70), fans: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MiniRow {
    Cpu,
    Gpu,
    Memory,
    Disk,
    Network,
    Battery,
}

impl MiniRow {
    pub const ALL: [MiniRow; 6] = [MiniRow::Cpu, MiniRow::Gpu, MiniRow::Memory, MiniRow::Disk, MiniRow::Network, MiniRow::Battery];
    pub fn label(self) -> &'static str {
        match self {
            MiniRow::Cpu => "CPU",
            MiniRow::Gpu => "GPU",
            MiniRow::Memory => "Memory",
            MiniRow::Disk => "Disk",
            MiniRow::Network => "Network",
            MiniRow::Battery => "Battery",
        }
    }
}

/// The small view above other windows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniView {
    pub on: bool,
    /// Left and top in real pixels.
    pub place: Option<[i32; 2]>,
    /// Of the background, in percent.
    pub opacity: u32,
    /// Clicks go to the window below.
    pub through: bool,
    pub rows: Vec<MiniRow>,
}

impl MiniView {
    pub const OPACITIES: [u32; 5] = [100, 85, 70, 40, 0];
}

impl Default for MiniView {
    fn default() -> Self {
        Self { on: false, place: None, opacity: 85, through: false, rows: vec![MiniRow::Cpu, MiniRow::Gpu, MiniRow::Memory] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub look: Look,
    /// `None` reopens the page used last.
    pub start_page: Option<Page>,
    pub last_page: Page,
    pub speed: Speed,
    pub on_top: bool,
    pub minimize_on_use: bool,
    pub hide_minimized: bool,
    /// Closing the window keeps the app in the notification area, so history keeps recording.
    pub keep_running: bool,
    pub ask_efficiency: bool,
    pub fahrenheit: bool,
    pub net_bytes: bool,
    pub group_by_type: bool,
    pub nav_open: bool,
    pub cpu_graph: CpuGraph,
    pub show_kernel: bool,
    pub alerts: AlertLimits,
    pub mini: MiniView,
    /// Names the user gave to sensors.
    pub sensor_names: BTreeMap<String, String>,
    pub hidden_sensors: BTreeSet<String>,
    pub check_updates: bool,
    /// When GitHub was last asked, in seconds since 1970.
    pub checked_at: i64,
    pub tables: BTreeMap<String, TableCfg>,
    /// Left, top, width, height in real pixels.
    pub window: Option<[i32; 4]>,
    pub maximized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            look: Look::System,
            start_page: Some(Page::Processes),
            last_page: Page::Processes,
            speed: Speed::Normal,
            on_top: false,
            minimize_on_use: false,
            hide_minimized: false,
            keep_running: false,
            ask_efficiency: true,
            fahrenheit: false,
            net_bytes: false,
            group_by_type: true,
            nav_open: false,
            cpu_graph: CpuGraph::Overall,
            show_kernel: false,
            alerts: AlertLimits::default(),
            mini: MiniView::default(),
            sensor_names: BTreeMap::new(),
            hidden_sensors: BTreeSet::new(),
            check_updates: true,
            checked_at: 0,
            tables: BTreeMap::new(),
            window: None,
            maximized: false,
        }
    }
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("taskmgr-rs")
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        std::fs::read(dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) {
        let _ = std::fs::create_dir_all(dir);
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            // Written beside the old file first, so a crash cannot leave half a file.
            let tmp = dir.join("settings.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(tmp, dir.join("settings.json"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_bad_files() {
        let d = std::env::temp_dir().join(format!("taskmgr-rs-settings-{}", std::process::id()));
        let mut s = Settings { speed: Speed::Low, fahrenheit: true, window: Some([1, 2, 3, 4]), ..Default::default() };
        s.tables.insert("processes".into(), TableCfg { sort: Some(("cpu".into(), true)), ..Default::default() });
        s.save(&d);
        assert_eq!(Settings::load(&d), s);
        std::fs::write(d.join("settings.json"), "{\"speed\":\"High\",\"unknown\":1}").unwrap();
        assert_eq!(Settings::load(&d).speed, Speed::High);
        std::fs::write(d.join("settings.json"), "not json").unwrap();
        assert_eq!(Settings::load(&d), Settings::default());
        std::fs::remove_dir_all(d).unwrap();
    }
}
