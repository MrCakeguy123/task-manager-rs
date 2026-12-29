//! Motherboard temperatures, fans and voltages from the Super I/O chip. This only reads.

use std::time::Duration;

use pawnio::{NamedHardwareMutex, PawnIoError, PawnIoLpcBus, SuperIoBus, SuperIoFanController, MUTEX_ACCESS_ISABUS};
use taskmgr_core::helper::{BoardKind, BoardReading};
use taskmgr_core::util::{is_laptop, reg_string};
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

const LPC: &[u8] = include_bytes!("../../../assets/pawnio/LpcIO.bin");

pub struct Board {
    /// The board's product name, for the list.
    product: String,
    chip: Chip<PawnIoLpcBus>,
}

enum Chip<B: SuperIoBus> {
    Ite(Ite<B>),
    /// Nuvoton chips, through the driver crate's own reader.
    Other(SuperIoFanController<Bus<B>>),
}

type Res<T> = Result<T, PawnIoError>;

/// ITE chips that share the register layout used below.
const ITE_IDS: [u16; 14] = [0x8620, 0x8625, 0x8628, 0x8655, 0x8665, 0x8686, 0x8688, 0x8689, 0x8696, 0x8698, 0x8728, 0x8771, 0x8772, 0x8733];
const TACH_LOW: [u8; 6] = [0x0D, 0x0E, 0x0F, 0x80, 0x82, 0x4C];
const TACH_HIGH: [u8; 6] = [0x18, 0x19, 0x1A, 0x81, 0x83, 0x4D];

/// Fan speed from a 16-bit count. `None` means nothing turns or nothing is connected.
fn rpm(low: u8, high: u8) -> Option<f64> {
    let v = u16::from_le_bytes([low, high]);
    // All ones means the fan does not turn; tiny counts are noise from an empty header.
    (v > 0x3F && v < 0xFFFF).then(|| 1.35e6 / (v as f64 * 2.0)).filter(|r| *r < 20_000.0)
}

fn degrees(raw: u8) -> Option<f64> {
    let v = raw as i8;
    (v > 0 && v < 127).then_some(v as f64)
}

/// Waits its turn: other monitoring programs use the same chip and hold this lock while they read.
fn lock(tries: usize) -> Res<NamedHardwareMutex> {
    let mut r = NamedHardwareMutex::acquire(MUTEX_ACCESS_ISABUS);
    for _ in 1..tries {
        if r.is_ok() {
            break;
        }
        r = NamedHardwareMutex::acquire(MUTEX_ACCESS_ISABUS);
    }
    r
}

/// The driver looks for the chip's addresses with the first address that is read, and that search
/// leaves another part of the chip selected. This selects the wanted part again afterwards.
struct Bus<B> {
    inner: B,
    part: u8,
    searched: bool,
}

impl<B> Bus<B> {
    fn new(inner: B) -> Self {
        Self { inner, part: 0, searched: false }
    }
}

impl<B: SuperIoBus> SuperIoBus for Bus<B> {
    fn enter_config(&mut self, slot: u8) -> bool {
        self.searched = false;
        self.inner.enter_config(slot)
    }
    fn exit_config(&mut self, slot: u8) {
        self.inner.exit_config(slot)
    }
    fn read_chip_id(&mut self) -> Res<u16> {
        self.inner.read_chip_id()
    }
    fn select_ldn(&mut self, ldn: u8) -> Res<()> {
        self.part = ldn;
        self.inner.select_ldn(ldn)
    }
    fn read_bar_word(&mut self, reg: u8) -> Res<u16> {
        if !self.searched {
            self.inner.read_bar_word(reg)?;
            self.searched = true;
            self.inner.select_ldn(self.part)?;
        }
        self.inner.read_bar_word(reg)
    }
    fn inb(&mut self, port: u16) -> Res<u8> {
        self.inner.inb(port)
    }
    fn outb(&mut self, port: u16, val: u8) -> Res<()> {
        self.inner.outb(port, val)
    }
    fn lock_hardware(&self) -> Res<Option<NamedHardwareMutex>> {
        self.inner.lock_hardware()
    }
}

impl Board {
    /// The error is empty when there is simply nothing to read.
    pub fn open() -> Result<Self, String> {
        if is_laptop() {
            return Err(String::new());
        }
        let fail = |e: PawnIoError| format!("Motherboard sensors: {e}");
        let bios = |v: &str| reg_string(HKEY_LOCAL_MACHINE, "HARDWARE\\DESCRIPTION\\System\\BIOS", v).unwrap_or_default();
        let gigabyte = bios("BaseBoardManufacturer").to_ascii_lowercase().contains("gigabyte");
        let product = bios("BaseBoardProduct");
        let mut bus = Bus::new(PawnIoLpcBus::from_bytes(LPC).map_err(fail)?);
        let mut seen = Vec::new();
        let found = {
            let _lock = lock(30).map_err(fail)?;
            find_ite(&mut bus, &mut seen).map_err(fail)?
        };
        if let Some((base, id)) = found {
            return Ok(Self { product, chip: Chip::Ite(Ite { bus, base, id, named: gigabyte && id == 0x8689, turned: [false; 6] }) });
        }
        match SuperIoFanController::probe(bus).map_err(fail)? {
            Some(c) => Ok(Self { product, chip: Chip::Other(c) }),
            None if seen.iter().all(|s| s.ends_with("FFFF") || s.ends_with("0000")) => Err(String::new()),
            None => Err(format!("Motherboard sensors: the monitoring chip on this board is not supported ({})", seen.join("; "))),
        }
    }

    pub fn chip(&self) -> String {
        let chip = match &self.chip {
            Chip::Ite(i) => format!("ITE IT{:X}E", i.id),
            Chip::Other(c) => c.chip().display_name().to_string(),
        };
        if self.product.is_empty() { chip } else { format!("{} ({chip})", self.product) }
    }

    /// `None` when another program kept the chip busy this time.
    pub fn read(&mut self) -> Option<Vec<BoardReading>> {
        match &mut self.chip {
            Chip::Ite(i) => {
                let _lock = lock(4).ok()?;
                i.read().ok()
            }
            Chip::Other(c) => {
                let s = c.read_snapshot().ok()?;
                let t = s.temperatures.into_iter().map(|t| BoardReading { kind: BoardKind::Temperature, name: t.label, value: t.temperature_c });
                let f = s.fans.into_iter().filter_map(|f| f.rpm.map(|r| BoardReading { kind: BoardKind::Fan, name: format!("Fan {}", f.index + 1), value: r }));
                Some(t.chain(f).collect())
            }
        }
    }
}

/// Looks for an ITE chip at both standard addresses. `seen` collects what answered, for the message
/// that is shown when nothing usable was found.
fn find_ite<B: SuperIoBus>(bus: &mut Bus<B>, seen: &mut Vec<String>) -> Res<Option<(u16, u16)>> {
    for slot in [0u8, 1] {
        let port = if slot == 0 { 0x2E } else { 0x4E };
        // Selecting the slot also sends the other vendors' entry sequence, which ITE chips ignore.
        if !bus.enter_config(slot) {
            continue;
        }
        let mut id = bus.read_chip_id()?;
        if !ITE_IDS.contains(&id) {
            if id != 0 && id != 0xFFFF {
                bus.exit_config(slot);
            }
            // The firmware leaves a second chip open, and sending its sequence again would confuse it.
            if slot == 0 || id == 0xFFFF {
                for key in [0x87, 0x01, 0x55, if slot == 1 { 0xAA } else { 0x55 }] {
                    bus.outb(port, key)?;
                }
                id = bus.read_chip_id()?;
            }
        }
        if !ITE_IDS.contains(&id) {
            seen.push(format!("{port:X}: {id:04X}"));
            continue;
        }
        bus.select_ldn(0x04)?;
        let base = bus.read_bar_word(0x60)?;
        std::thread::sleep(Duration::from_millis(1));
        let again = bus.read_bar_word(0x60)?;
        bus.exit_config(slot);
        if base != again || base < 0x100 || base & 0xF007 != 0 {
            seen.push(format!("{port:X}: {id:04X} at {base:04X}/{again:04X}"));
            continue;
        }
        let (vendor, config) = (reg(bus, base, 0x58)?, reg(bus, base, 0x00)?);
        if matches!(vendor, 0x90 | 0x7F) && (config & 0x10 != 0 || matches!(id, 0x8655 | 0x8665)) {
            return Ok(Some((base, id)));
        }
        seen.push(format!("{port:X}: {id:04X} at {base:04X}, maker {vendor:02X}, state {config:02X}"));
    }
    Ok(None)
}

fn reg<B: SuperIoBus>(bus: &mut Bus<B>, base: u16, r: u8) -> Res<u8> {
    bus.outb(base + 5, r)?;
    bus.inb(base + 6)
}

struct Ite<B: SuperIoBus> {
    bus: Bus<B>,
    base: u16,
    id: u16,
    /// Gigabyte connects this chip the same way on its boards, so the readings can be named.
    named: bool,
    /// Fans that have turned; when one stops, that is worth showing.
    turned: [bool; 6],
}

impl<B: SuperIoBus> Ite<B> {
    fn reg(&mut self, r: u8) -> Res<u8> {
        reg(&mut self.bus, self.base, r)
    }

    fn read(&mut self) -> Res<Vec<BoardReading>> {
        // These chips show different registers by page. Other programs may have left another one open,
        // and waking from sleep resets it.
        if matches!(self.id, 0x8655 | 0x8665 | 0x8689 | 0x8696 | 0x8698) {
            let page = self.reg(0x06)?;
            if page & 0x60 != 0 {
                self.bus.outb(self.base + 5, 0x06)?;
                self.bus.outb(self.base + 6, page & 0x9F)?;
            }
        }
        let mut out = Vec::new();
        const TEMPS: [&str; 6] = ["System 1", "Chipset", "CPU socket", "PCIe x16 slot", "Voltage regulator", "System 2"];
        for (i, name) in TEMPS.iter().enumerate() {
            if let Some(value) = degrees(self.reg(0x29 + i as u8)?) {
                out.push(BoardReading { kind: BoardKind::Temperature, name: if self.named { name.to_string() } else { format!("Temperature {}", i + 1) }, value });
            }
        }
        const FANS: [&str; 6] = ["CPU fan", "System fan 1", "System fan 2", "System fan 3 / pump", "CPU optional fan", "System fan 4"];
        // Headers 4 to 6 count only while they are switched on.
        let modes = self.reg(0x0C)?;
        for (i, name) in FANS.iter().enumerate() {
            if matches!(i, 3 if modes & 0x10 == 0) || matches!(i, 4 if modes & 0x20 == 0) || matches!(i, 5 if modes & 0x04 == 0) {
                continue;
            }
            let value = rpm(self.reg(TACH_LOW[i])?, self.reg(TACH_HIGH[i])?);
            self.turned[i] |= value.is_some();
            if self.turned[i] {
                out.push(BoardReading { kind: BoardKind::Fan, name: if self.named { name.to_string() } else { format!("Fan {}", i + 1) }, value: value.unwrap_or(0.0) });
            }
        }
        if self.named {
            // Register, name, factor of the divider in front of the chip, and the range that makes sense.
            const RAILS: [(u8, &str, f64, f64, f64); 7] = [
                (0x20, "CPU core", 1.0, 0.2, 2.0),
                (0x25, "CPU input auxiliary", 1.0, 0.8, 2.4),
                (0x26, "Memory", 1.0, 0.8, 1.9),
                (0x22, "+12 V", 6.0, 10.0, 14.0),
                (0x23, "+5 V", 2.5, 4.2, 5.8),
                (0x21, "+3.3 V", 1.649, 2.8, 3.8),
                (0x28, "CMOS battery", 2.0, 1.5, 3.8),
            ];
            for (r, name, factor, min, max) in RAILS {
                let v = self.reg(r)? as f64 * 0.012 * factor;
                if (min..max).contains(&v) {
                    out.push(BoardReading { kind: BoardKind::Voltage, name: name.into(), value: v });
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Behaves like an IT8689E at 2E behind the driver's port access.
    struct FakeChip {
        open: bool,
        keys: Vec<u8>,
        part: u8,
        searched: bool,
        index: u8,
        monitor: [u8; 256],
        page: u8,
        slot: u8,
        writes: Vec<(u16, u8)>,
    }

    impl FakeChip {
        fn new() -> Self {
            let mut m = [0u8; 256];
            m[0x58] = 0x90;
            m[0x00] = 0x13;
            m[0x0C] = 0x30;
            m[0x29..0x2F].copy_from_slice(&[31, 48, 35, 0, 44, 0x80]);
            // 1000 RPM on the first header, a stopped fan on the second.
            (m[0x0D], m[0x18]) = (0xA3, 0x02);
            (m[0x0E], m[0x19]) = (0xFF, 0xFF);
            (m[0x20], m[0x22], m[0x26]) = (108, 168, 113);
            Self { open: false, keys: vec![], part: 0, searched: false, index: 0, monitor: m, page: 2, slot: 0, writes: vec![] }
        }
    }

    impl SuperIoBus for FakeChip {
        fn enter_config(&mut self, slot: u8) -> bool {
            self.slot = slot;
            self.searched = false;
            self.keys.clear();
            true
        }
        fn exit_config(&mut self, _: u8) {
            self.open = false;
        }
        fn read_chip_id(&mut self) -> Res<u16> {
            Ok(if self.open && self.slot == 0 { 0x8689 } else { 0xFFFF })
        }
        fn select_ldn(&mut self, ldn: u8) -> Res<()> {
            self.part = ldn;
            Ok(())
        }
        fn read_bar_word(&mut self, _: u8) -> Res<u16> {
            if !self.searched {
                // The driver's search walks through every part and stops at the last one.
                self.searched = true;
                self.part = 0xFE;
            }
            Ok(if self.part == 4 { 0x0A40 } else { 0 })
        }
        fn inb(&mut self, port: u16) -> Res<u8> {
            assert!(self.searched, "the driver only allows ports it has found");
            Ok(match (port, self.index) {
                (0x0A46, 0x06) => self.page << 5,
                // Another page shows other values.
                (0x0A46, i @ 0x10..=0xAF) if self.page != 0 && i != 0x58 => 0x55,
                (0x0A46, i) => self.monitor[i as usize],
                _ => 0xFF,
            })
        }
        fn outb(&mut self, port: u16, val: u8) -> Res<()> {
            match port {
                0x2E => {
                    self.keys.push(val);
                    self.open |= self.keys.ends_with(&[0x87, 0x01, 0x55, 0x55]);
                }
                0x0A45 => self.index = val,
                0x0A46 => {
                    self.writes.push((self.index as u16, val));
                    if self.index == 0x06 {
                        self.page = (val >> 5) & 3;
                    }
                }
                _ => {}
            }
            Ok(())
        }
    }

    #[test]
    fn the_chip_is_found_after_the_drivers_search() {
        let mut bus = Bus::new(FakeChip::new());
        let mut seen = Vec::new();
        assert_eq!(find_ite(&mut bus, &mut seen).unwrap(), Some((0x0A40, 0x8689)), "{seen:?}");
        assert!(!bus.inner.open, "configuration mode must be left again");
    }

    #[test]
    fn readings_are_named_and_only_the_page_is_written() {
        let mut ite = Ite { bus: Bus::new(FakeChip::new()), base: 0x0A40, id: 0x8689, named: true, turned: [false; 6] };
        ite.bus.inner.searched = true;
        let r = ite.read().unwrap();
        let get = |n: &str| r.iter().find(|b| b.name == n).map(|b| (b.value * 1000.0).round() / 1000.0);
        assert_eq!((get("System 1"), get("Chipset"), get("Voltage regulator")), (Some(31.0), Some(48.0), Some(44.0)));
        assert_eq!((get("PCIe x16 slot"), get("System 2")), (None, None));
        assert_eq!((get("CPU fan").map(f64::round), get("System fan 1")), (Some(1000.0), None));
        assert_eq!((get("CPU core"), get("+12 V"), get("Memory")), (Some(1.296), Some(12.096), Some(1.356)));
        // The only thing ever changed is which page is shown.
        assert_eq!(ite.bus.inner.writes, [(0x06, 0x00)]);
        // A fan that stops stays in the list.
        (ite.bus.inner.monitor[0x0D], ite.bus.inner.monitor[0x18]) = (0xFF, 0xFF);
        assert!(ite.read().unwrap().iter().any(|b| b.name == "CPU fan" && b.value == 0.0));
    }

    #[test]
    fn an_unknown_board_says_what_it_found() {
        let mut chip = FakeChip::new();
        chip.monitor[0x58] = 0x12;
        let mut seen = Vec::new();
        assert_eq!(find_ite(&mut Bus::new(chip), &mut seen).unwrap(), None);
        assert_eq!(seen, ["2E: 8689 at 0A40, maker 12, state 13", "4E: FFFF"]);
    }

    #[test]
    fn fan_counts_become_rpm() {
        assert_eq!(rpm(0xA3, 0x02).map(f64::round), Some(1000.0));
        assert_eq!(rpm(0xFF, 0xFF), None);
        assert_eq!(rpm(0x10, 0x00), None);
    }

    #[test]
    fn unconnected_probes_are_left_out() {
        assert_eq!((degrees(38), degrees(0), degrees(0x80), degrees(127)), (Some(38.0), None, None, None));
    }
}
