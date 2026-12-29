//! Temperatures of SATA drives. Windows gives these to administrators only.

use std::collections::HashMap;

use taskmgr_core::util::Owned;
use windows::core::HSTRING;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Power::GetDevicePowerState;
use windows::Win32::System::IO::DeviceIoControl;

const SMART_RCV_DRIVE_DATA: u32 = 0x0007_C088;

pub fn temperatures() -> HashMap<u32, f64> {
    (0..16).filter_map(|n| read(n).map(|t| (n, t))).collect()
}

fn read(n: u32) -> Option<f64> {
    unsafe {
        let h = Owned(
            CreateFileW(
                &HSTRING::from(format!("\\\\.\\PhysicalDrive{n}")),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .ok()?,
        );
        // A sleeping hard disk stays asleep.
        let mut awake = windows::core::BOOL(0);
        if !GetDevicePowerState(h.0, &mut awake).as_bool() || !awake.as_bool() {
            return None;
        }
        // SENDCMDINPARAMS asking for the SMART attributes.
        let mut input = [0u8; 33];
        input[0..4].copy_from_slice(&512u32.to_le_bytes());
        input[4..12].copy_from_slice(&[0xD0, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0, 0]);
        let mut out = [0u8; 16 + 512];
        let mut got = 0u32;
        DeviceIoControl(h.0, SMART_RCV_DRIVE_DATA, Some(input.as_ptr().cast()), input.len() as u32, Some(out.as_mut_ptr().cast()), out.len() as u32, Some(&mut got), None).ok()?;
        parse(&out[16..])
    }
}

/// Finds attribute 194 (temperature), or 190 (airflow temperature).
fn parse(data: &[u8]) -> Option<f64> {
    let find = |id: u8| data.get(2..362)?.chunks_exact(12).find(|a| a[0] == id).map(|a| a[5] as f64).filter(|t| (1.0..=110.0).contains(t));
    find(194).or_else(|| find(190))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_attributes_are_found() {
        let mut d = [0u8; 512];
        d[2] = 9;
        d[2 + 12] = 190;
        d[2 + 12 + 5] = 41;
        assert_eq!(parse(&d), Some(41.0));
        d[2 + 24] = 194;
        d[2 + 24 + 5] = 33;
        assert_eq!(parse(&d), Some(33.0));
        assert_eq!(parse(&[0u8; 512]), None);
        assert_eq!(parse(&[]), None);
    }
}
