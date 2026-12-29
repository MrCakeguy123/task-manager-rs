//! Decides when a reading deserves a notification.

use std::collections::HashMap;

use taskmgr_core::sensors::{collect, Unit};
use taskmgr_core::system::Snapshot;

use crate::fmt;
use crate::live::sensor_key;
use crate::settings::Settings;

/// A short peak is normal, so a value has to stay high for this long.
const HOLD_MS: i64 = 10_000;
/// The same device is not reported again before this time has passed.
const QUIET_MS: i64 = 30 * 60_000;
/// Many boards stop fans on purpose while the CPU is cool.
const WARM_C: f64 = 60.0;

#[derive(Clone, Copy, Debug, Default)]
struct Watch {
    since: Option<i64>,
    told: Option<i64>,
}

impl Watch {
    /// True once, when `bad` has lasted long enough.
    fn step(&mut self, bad: bool, now: i64) -> bool {
        if !bad {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if now - since < HOLD_MS || self.told.is_some_and(|t| now - t < QUIET_MS) {
            return false;
        }
        self.told = Some(now);
        true
    }
}

#[derive(Default)]
pub struct Alerts {
    watch: HashMap<String, Watch>,
    /// Fans that have turned since the app started. An empty connector never does.
    turned: HashMap<String, bool>,
}

impl Alerts {
    /// Title and text of everything that has to be reported now.
    pub fn check(&mut self, s: &Snapshot, set: &Settings) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let now = s.unix_ms;
        let f = set.fahrenheit;
        let mut hot = |key: String, name: &str, model: &str, temp: Option<f64>, limit: Option<u32>| {
            let over = matches!((temp, limit), (Some(t), Some(l)) if t >= l as f64);
            if self.watch.entry(key).or_default().step(over, now) {
                out.push((format!("{name} at {}", fmt::temp(temp.unwrap_or_default(), f)), format!("{model} has been at {} or more for 10 seconds.", fmt::temp(limit.unwrap_or_default() as f64, f))));
            }
        };
        hot("cpu".into(), "CPU", &s.cpu_info.name, s.cpu_temp(), set.alerts.cpu);
        for (i, g) in s.gpus.iter().enumerate() {
            hot(format!("gpu{}", g.info.luid), &format!("GPU {i}"), &g.info.name, g.temp_c, set.alerts.gpu);
        }
        for d in &s.disks {
            hot(format!("disk{}", d.index), &format!("Disk {}", d.index), &d.info.model, d.temp_c, set.alerts.drive);
        }
        let warm = s.cpu_temp().is_some_and(|t| t >= WARM_C);
        for x in collect(s).iter().filter(|x| x.unit == Unit::Rpm && x.source == "PawnIO") {
            let key = sensor_key(x);
            if x.value > 0.0 {
                self.turned.insert(key.clone(), true);
            }
            let stopped = set.alerts.fans && warm && x.value <= 0.0 && self.turned.contains_key(&key) && !set.hidden_sensors.contains(&key);
            if self.watch.entry(key.clone()).or_default().step(stopped, now) {
                let name = set.sensor_names.get(&key).map(String::as_str).unwrap_or(&x.name);
                out.push((format!("{name} has stopped"), format!("It was turning before, and the CPU is at {}.", fmt::temp(s.cpu_temp().unwrap_or_default(), f))));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use taskmgr_core::helper::{BoardKind, BoardReading, Frame};

    fn at(second: i64, cpu: f64, fan: f64) -> Snapshot {
        let mut s = Snapshot { unix_ms: second * 1000, ..Default::default() };
        s.cpu_sensors.package_c = Some(cpu);
        s.helper = Some(Arc::new(Frame { board: vec![BoardReading { kind: BoardKind::Fan, name: "CPU fan".into(), value: fan }], ..Default::default() }));
        s
    }

    fn run(a: &mut Alerts, seconds: std::ops::Range<i64>, cpu: f64, fan: f64, set: &Settings) -> Vec<String> {
        seconds.flat_map(|t| a.check(&at(t, cpu, fan), set)).map(|n| n.0).collect()
    }

    #[test]
    fn heat_is_reported_once_and_only_when_it_lasts() {
        let set = Settings::default();
        let mut a = Alerts::default();
        assert!(run(&mut a, 0..8, 97.0, 900.0, &set).is_empty());
        // One cooler reading starts the time again.
        assert!(run(&mut a, 8..9, 60.0, 900.0, &set).is_empty());
        assert!(run(&mut a, 9..18, 97.0, 900.0, &set).is_empty());
        assert_eq!(run(&mut a, 18..600, 97.0, 900.0, &set), ["CPU at 97 °C"]);
        // Half an hour later it may speak again.
        assert_eq!(run(&mut a, 1900..1950, 97.0, 900.0, &set).len(), 1);
        let mut off = Settings::default();
        off.alerts.cpu = None;
        assert!(run(&mut Alerts::default(), 0..60, 99.0, 900.0, &off).is_empty());
    }

    #[test]
    fn only_a_fan_that_turned_can_stop() {
        let set = Settings::default();
        // An empty connector.
        assert!(run(&mut Alerts::default(), 0..60, 70.0, 0.0, &set).is_empty());
        let mut a = Alerts::default();
        run(&mut a, 0..5, 45.0, 800.0, &set);
        // Stopped on purpose while the CPU is cool.
        assert!(run(&mut a, 5..60, 45.0, 0.0, &set).is_empty());
        assert_eq!(run(&mut a, 60..90, 70.0, 0.0, &set), ["CPU fan has stopped"]);
    }
}
