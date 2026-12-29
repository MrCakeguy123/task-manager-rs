//! Batteries: charge, power, wear and time left, read from the battery driver.

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_SUCCESS};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Power::*;
use windows::Win32::System::IO::DeviceIoControl;

use crate::util::{from_wide, Owned};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatteryInfo {
    pub name: String,
    pub maker: String,
    pub chemistry: String,
    /// A power supply that bridges an outage, not a laptop's battery.
    pub ups: bool,
    /// Milliwatt hours; `None` when the battery only reports percentages.
    pub design_mwh: Option<u32>,
    pub full_mwh: Option<u32>,
    pub cycles: Option<u32>,
}

impl BatteryInfo {
    /// How much of its original capacity the battery still holds. New ones may hold a little more.
    pub fn health(&self) -> Option<f64> {
        let (d, f) = (self.design_mwh? as f64, self.full_mwh? as f64);
        Some((f / d * 100.0).min(100.0))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatterySample {
    pub index: u32,
    pub info: Arc<BatteryInfo>,
    pub plugged_in: bool,
    pub charging: bool,
    pub discharging: bool,
    pub percent: f64,
    pub remaining_mwh: Option<u32>,
    /// Power into the battery, negative while it is being used.
    pub rate_w: Option<f64>,
    pub voltage_v: Option<f64>,
    pub temp_c: Option<f64>,
    /// Until empty while in use, until full while charging.
    pub seconds: Option<u64>,
}

impl BatterySample {
    pub fn state(&self) -> &'static str {
        match self {
            b if b.charging => "Charging",
            b if b.discharging => "On battery",
            b if b.percent >= 99.5 => "Fully charged",
            b if b.plugged_in => "Plugged in, not charging",
            _ => "Not in use",
        }
    }
}

struct Device {
    h: Owned,
    tag: u32,
    info: Arc<BatteryInfo>,
    /// Capacity that stands for a full battery, in the driver's own unit.
    full: u32,
    relative: bool,
    /// Smoothed, so the time left does not jump with every reading.
    rate: f64,
}

/// Keeps the batteries open and looks for new ones now and then.
#[derive(Default)]
pub struct BatteryMonitor {
    list: Vec<Device>,
    looked: Option<Instant>,
}

fn control<I, O: Default>(h: &Owned, code: u32, input: &I) -> Option<O> {
    let mut out = O::default();
    let mut got = 0;
    unsafe {
        DeviceIoControl(h.0, code, Some((input as *const I).cast()), std::mem::size_of::<I>() as u32, Some((&mut out as *mut O).cast()), std::mem::size_of::<O>() as u32, Some(&mut got), None).ok()?;
    }
    Some(out)
}

fn query(tag: u32, what: BATTERY_QUERY_INFORMATION_LEVEL) -> BATTERY_QUERY_INFORMATION {
    BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: what, AtRate: 0 }
}

fn text(h: &Owned, tag: u32, what: BATTERY_QUERY_INFORMATION_LEVEL) -> String {
    #[repr(C)]
    struct Buf([u16; 128]);
    impl Default for Buf {
        fn default() -> Self {
            Self([0; 128])
        }
    }
    control::<_, Buf>(h, IOCTL_BATTERY_QUERY_INFORMATION, &query(tag, what)).map(|b| from_wide(&b.0).trim().to_string()).unwrap_or_default()
}

fn tag(h: &Owned) -> Option<u32> {
    // Zero means: do not wait for a battery to be inserted.
    control::<u32, u32>(h, IOCTL_BATTERY_QUERY_TAG, &0).filter(|t| *t != BATTERY_TAG_INVALID)
}

/// Four letters without a fixed spelling; an unknown one is shown as it is.
fn chemistry(c: [u8; 4]) -> String {
    let raw: String = c.iter().take_while(|b| **b != 0).filter(|b| b.is_ascii_graphic()).map(|b| *b as char).collect();
    match raw.to_ascii_uppercase().as_str() {
        "LION" | "LI-I" | "LII" => "Lithium-ion",
        "LIP" | "LIPO" | "LI-P" => "Lithium polymer",
        "NIMH" => "Nickel-metal hydride",
        "NICD" => "Nickel-cadmium",
        "PBAC" => "Lead-acid",
        _ => raw.as_str(),
    }
    .into()
}

fn paths() -> Vec<String> {
    unsafe {
        let mut n = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut n, &GUID_DEVICE_BATTERY, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || n < 2 {
            return Vec::new();
        }
        let mut buf = vec![0u16; n as usize];
        if CM_Get_Device_Interface_ListW(&GUID_DEVICE_BATTERY, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return Vec::new();
        }
        buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

fn open(path: &str) -> Option<Device> {
    let h = unsafe { CreateFileW(&HSTRING::from(path), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) }.map(Owned).ok()?;
    let tag = tag(&h)?;
    let i: BATTERY_INFORMATION = control(&h, IOCTL_BATTERY_QUERY_INFORMATION, &query(tag, BatteryInformation))?;
    if i.Capabilities & BATTERY_SYSTEM_BATTERY == 0 {
        return None;
    }
    let relative = i.Capabilities & BATTERY_CAPACITY_RELATIVE != 0;
    let known = |v: u32| (v != 0 && v != BATTERY_UNKNOWN_CAPACITY).then_some(v);
    let info = BatteryInfo {
        name: text(&h, tag, BatteryDeviceName),
        maker: text(&h, tag, BatteryManufactureName),
        chemistry: chemistry(i.Chemistry),
        ups: i.Capabilities & BATTERY_IS_SHORT_TERM != 0,
        design_mwh: known(i.DesignedCapacity).filter(|_| !relative),
        full_mwh: known(i.FullChargedCapacity).filter(|_| !relative),
        cycles: known(i.CycleCount),
    };
    let full = known(i.FullChargedCapacity).or(known(i.DesignedCapacity)).unwrap_or(100);
    Some(Device { h, tag, info: Arc::new(info), full, relative, rate: 0.0 })
}

/// Seconds until the battery is empty or full, at the present rate in milliwatts.
fn left(remaining: f64, full: f64, rate: f64) -> Option<u64> {
    let hours = if rate < -200.0 { remaining / -rate } else if rate > 200.0 { (full - remaining).max(0.0) / rate } else { return None };
    (hours < 100.0).then_some((hours * 3600.0) as u64)
}

impl Device {
    fn read(&mut self, index: u32) -> Option<BatterySample> {
        let ask = BATTERY_WAIT_STATUS { BatteryTag: self.tag, ..Default::default() };
        let s: BATTERY_STATUS = control(&self.h, IOCTL_BATTERY_QUERY_STATUS, &ask)?;
        let on = |bit: u32| s.PowerState & bit != 0;
        let capacity = (s.Capacity != BATTERY_UNKNOWN_CAPACITY).then_some(s.Capacity);
        // The rate's sign is not the same with every driver, so the state decides.
        let known = s.Rate as u32 != BATTERY_UNKNOWN_RATE && !self.relative;
        let size = s.Rate.unsigned_abs() as f64;
        let rate = known.then_some(if on(BATTERY_DISCHARGING) { -size } else if on(BATTERY_CHARGING) { size } else { 0.0 });
        let r = rate.unwrap_or(0.0);
        self.rate = if self.rate == 0.0 || r == 0.0 || self.rate.signum() != r.signum() { r } else { self.rate * 0.9 + r * 0.1 };
        let kelvin: Option<u32> = control(&self.h, IOCTL_BATTERY_QUERY_INFORMATION, &query(self.tag, BatteryTemperature));
        Some(BatterySample {
            index,
            info: self.info.clone(),
            plugged_in: on(BATTERY_POWER_ON_LINE),
            charging: on(BATTERY_CHARGING),
            discharging: on(BATTERY_DISCHARGING),
            percent: capacity.map(|c| (c as f64 / self.full.max(1) as f64 * 100.0).min(100.0)).unwrap_or(0.0),
            remaining_mwh: capacity.filter(|_| !self.relative),
            rate_w: rate.map(|r| r / 1000.0),
            voltage_v: (s.Voltage != BATTERY_UNKNOWN_VOLTAGE && s.Voltage > 0).then_some(s.Voltage as f64 / 1000.0),
            // Tenths of a kelvin.
            temp_c: kelvin.map(|k| k as f64 / 10.0 - 273.15).filter(|c| (-20.0..=100.0).contains(c)),
            seconds: capacity.filter(|_| known).and_then(|c| left(c as f64, self.full as f64, self.rate)),
        })
    }
}

impl BatteryMonitor {
    pub fn sample(&mut self) -> Vec<BatterySample> {
        // Capacities change slowly and batteries can be swapped, so everything is opened anew at times.
        if self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            self.find();
        }
        let mut out = self.read();
        if out.len() != self.list.len() {
            self.find();
            out = self.read();
        }
        out
    }

    fn find(&mut self) {
        self.looked = Some(Instant::now());
        let rates: Vec<f64> = self.list.iter().map(|d| d.rate).collect();
        self.list = paths().iter().filter_map(|p| open(p)).collect();
        if rates.len() == self.list.len() {
            self.list.iter_mut().zip(rates).for_each(|(d, r)| d.rate = r);
        }
    }

    fn read(&mut self) -> Vec<BatterySample> {
        self.list.iter_mut().enumerate().filter_map(|(i, d)| d.read(i as u32)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_left_follows_the_direction() {
        assert_eq!(left(30_000.0, 60_000.0, -15_000.0), Some(7200));
        assert_eq!(left(30_000.0, 60_000.0, 30_000.0), Some(3600));
        assert_eq!(left(30_000.0, 60_000.0, 0.0), None);
    }

    #[test]
    fn chemistry_is_spelled_in_many_ways() {
        assert_eq!((chemistry(*b"Lion").as_str(), chemistry(*b"LiP\0").as_str(), chemistry(*b"XyZ\0").as_str()), ("Lithium-ion", "Lithium polymer", "XyZ"));
    }

    #[test]
    fn health_compares_with_the_original_capacity() {
        let i = BatteryInfo { design_mwh: Some(50_000), full_mwh: Some(45_000), ..Default::default() };
        assert_eq!(i.health(), Some(90.0));
        assert_eq!(BatteryInfo { full_mwh: Some(55_000), ..i.clone() }.health(), Some(100.0));
        assert_eq!(BatteryInfo { design_mwh: None, ..i }.health(), None);
    }

    #[test]
    fn readings_are_plausible_where_there_is_a_battery() {
        for b in BatteryMonitor::default().sample() {
            assert!((0.0..=100.0).contains(&b.percent) && !b.state().is_empty(), "{b:?}");
        }
    }
}
