//! One flat list of every hardware reading, for the Sensors page.

use std::sync::Arc;

use crate::helper::BoardKind;
use crate::system::Snapshot;
use crate::util::arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    Celsius,
    Watt,
    Volt,
    Rpm,
    Percent,
    MHz,
}

impl Unit {
    pub fn title(self) -> &'static str {
        match self {
            Unit::Celsius => "Temperature",
            Unit::Watt => "Power",
            Unit::Volt => "Voltage",
            Unit::Rpm => "Fan",
            Unit::Percent => "Load",
            Unit::MHz => "Clock",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Sensor {
    pub device: Arc<str>,
    pub name: Arc<str>,
    pub unit: Unit,
    pub value: f64,
    pub source: &'static str,
}

pub fn collect(s: &Snapshot) -> Vec<Sensor> {
    let mut out = Vec::new();
    let cpu = arc(&s.cpu_info.name);
    let mut push = |device: &Arc<str>, name: &str, unit, value: Option<f64>, source| {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            out.push(Sensor { device: device.clone(), name: arc(name), unit, value, source });
        }
    };
    let c = &s.cpu_sensors;
    push(&cpu, "Package", Unit::Celsius, c.package_c, "PawnIO");
    push(&cpu, "Hottest core", Unit::Celsius, c.max_core_c, "PawnIO");
    let p = s.cpu_info.p_cores as usize;
    for (i, t) in c.cores_c.iter().enumerate() {
        let name = match i {
            _ if s.cpu_info.e_cores == 0 => format!("Core {i}"),
            i if i < p => format!("P-core {i}"),
            i => format!("E-core {}", i - p),
        };
        push(&cpu, &name, Unit::Celsius, Some(*t), "PawnIO");
    }
    push(&cpu, "Package", Unit::Watt, c.package_w, "PawnIO");
    push(&cpu, "Cores", Unit::Watt, c.core_w, "PawnIO");
    push(&cpu, "Core voltage", Unit::Volt, c.core_v, "PawnIO");
    push(&cpu, "Clock", Unit::MHz, Some(s.cpu.mhz), "Windows");
    push(&cpu, "P-cores", Unit::MHz, s.cpu.p_mhz, "Windows");
    push(&cpu, "E-cores", Unit::MHz, s.cpu.e_mhz, "Windows");
    push(&cpu, "Total", Unit::Percent, Some(s.cpu.load), "Windows");
    if let Some(h) = &s.helper {
        let d = arc(if h.board_chip.is_empty() { "Motherboard" } else { &h.board_chip });
        for b in &h.board {
            let unit = match b.kind {
                BoardKind::Temperature => Unit::Celsius,
                BoardKind::Fan => Unit::Rpm,
                BoardKind::Voltage => Unit::Volt,
            };
            push(&d, &b.name, unit, Some(b.value), "PawnIO");
        }
    }
    for g in &s.gpus {
        let d = arc(&g.info.name);
        let from = if g.power_w.is_some() { "NVML" } else { "Windows" };
        push(&d, "Core", Unit::Celsius, g.temp_c, from);
        push(&d, "Board", Unit::Watt, g.power_w, from);
        push(&d, "Fan", Unit::Percent, g.fan_percent, from);
        push(&d, "Fan", Unit::Rpm, g.fan_rpm, "Windows");
        push(&d, "Core", Unit::MHz, g.core_mhz, from);
        push(&d, "Memory", Unit::MHz, g.mem_mhz, from);
        push(&d, "Busiest engine", Unit::Percent, Some(g.load), "Windows");
    }
    for g in &s.npus {
        let d = arc(&g.info.name);
        push(&d, "Core", Unit::Celsius, g.temp_c, "Windows");
        push(&d, "Busiest engine", Unit::Percent, Some(g.load), "Windows");
    }
    for b in &s.batteries {
        let d = arc(if b.info.ups { "Backup battery" } else { "Battery" });
        push(&d, "Charge", Unit::Percent, Some(b.percent), "Windows");
        push(&d, "Power", Unit::Watt, b.rate_w.map(f64::abs), "Windows");
        push(&d, "Battery voltage", Unit::Volt, b.voltage_v, "Windows");
        push(&d, "Battery", Unit::Celsius, b.temp_c, "Windows");
        push(&d, "Health", Unit::Percent, b.info.health(), "Windows");
    }
    for k in &s.disks {
        let letters = k.info.letters.join(" ");
        let model = if k.info.model.is_empty() { format!("Disk {}", k.index) } else { k.info.model.clone() };
        let d = arc(&if letters.is_empty() { model } else { format!("{model} ({letters})") });
        push(&d, "Drive", Unit::Celsius, k.temp_c, "Drive");
        push(&d, "Active time", Unit::Percent, Some(k.active), "Windows");
        if let Some(h) = &k.health {
            push(&d, "Life used", Unit::Percent, h.wear_percent.map(|v| v as f64), "NVMe health log");
        }
    }
    out
}
