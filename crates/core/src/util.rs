//! Small Win32 helpers shared by the collectors.

use std::sync::Arc;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT, PDH_FMT_COUNTERVALUE,
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, KEY_READ,
    REG_SAM_FLAGS, RRF_RT_ANY, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};

/// A kernel handle that closes itself.
pub struct Owned(pub HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

unsafe impl Send for Owned {}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn arc(s: &str) -> Arc<str> {
    Arc::from(s)
}

/// The file name at the end of a Windows path.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The folder part of a Windows path.
pub fn parent_dir(path: &str) -> &str {
    path.rfind(['\\', '/']).map(|i| &path[..i]).unwrap_or("")
}

/// Expands `%VAR%` references.
pub fn expand_env(s: &str) -> String {
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    if !s.contains('%') {
        return s.to_string();
    }
    let src = HSTRING::from(s);
    unsafe {
        let need = ExpandEnvironmentStringsW(&src, None);
        if need == 0 {
            return s.to_string();
        }
        let mut buf = vec![0u16; need as usize + 1];
        ExpandEnvironmentStringsW(&src, Some(&mut buf));
        from_wide(&buf)
    }
}

pub fn system_dir() -> String {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 300];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return "C:\\Windows\\System32".into();
    }
    String::from_utf16_lossy(&buf[..n])
}

pub fn windows_dir() -> String {
    parent_dir(&system_dir()).to_string()
}

pub fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// FILETIME ticks (100 ns since 1601) to Unix milliseconds.
pub fn filetime_to_unix_ms(ft: i64) -> i64 {
    ft / 10_000 - 11_644_473_600_000
}

// ---------------------------------------------------------------- registry

pub fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut bytes = 0u32;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    unsafe {
        if RegGetValueW(root, &key, &value, flags, None, None, Some(&mut bytes)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; bytes as usize / 2 + 2];
        let mut bytes = (buf.len() * 2) as u32;
        if RegGetValueW(root, &key, &value, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes))
            != ERROR_SUCCESS
        {
            return None;
        }
        Some(from_wide(&buf))
    }
}

pub fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut out = 0u32;
    let mut bytes = 4u32;
    let st = unsafe {
        RegGetValueW(root, &key, &value, RRF_RT_REG_DWORD, None, Some((&mut out as *mut u32).cast()), Some(&mut bytes))
    };
    (st == ERROR_SUCCESS).then_some(out)
}

pub fn reg_binary(root: HKEY, key: &str, value: &str) -> Option<Vec<u8>> {
    let (key, value) = (HSTRING::from(key), HSTRING::from(value));
    let mut bytes = 0u32;
    unsafe {
        if RegGetValueW(root, &key, &value, RRF_RT_ANY, None, None, Some(&mut bytes)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; bytes as usize];
        if RegGetValueW(root, &key, &value, RRF_RT_ANY, None, Some(buf.as_mut_ptr().cast()), Some(&mut bytes))
            != ERROR_SUCCESS
        {
            return None;
        }
        buf.truncate(bytes as usize);
        Some(buf)
    }
}

pub struct RegKey(pub HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl RegKey {
    pub fn open(root: HKEY, key: &str, extra: REG_SAM_FLAGS) -> Option<Self> {
        let key = HSTRING::from(key);
        let mut out = HKEY::default();
        let st = unsafe { RegOpenKeyExW(root, &key, None, KEY_READ | extra, &mut out) };
        (st == ERROR_SUCCESS).then_some(Self(out))
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut name = [0u16; 260];
            let mut len = name.len() as u32;
            let st = unsafe {
                RegEnumKeyExW(
                    self.0,
                    i,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if st != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        out
    }

    /// Every value of the key as (name, type, data).
    pub fn values(&self) -> Vec<(String, u32, Vec<u8>)> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut name = vec![0u16; 1024];
            let mut len = name.len() as u32;
            let mut ty = 0u32;
            let mut data = vec![0u8; 16 * 1024];
            let mut size = data.len() as u32;
            let st = unsafe {
                RegEnumValueW(
                    self.0,
                    i,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut len,
                    None,
                    Some(&mut ty),
                    Some(data.as_mut_ptr()),
                    Some(&mut size),
                )
            };
            if st != ERROR_SUCCESS {
                break;
            }
            data.truncate(size as usize);
            out.push((String::from_utf16_lossy(&name[..len as usize]), ty, data));
        }
        out
    }
}

/// Decodes a REG_SZ / REG_EXPAND_SZ payload.
pub fn reg_sz_data(data: &[u8]) -> String {
    let w: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    from_wide(&w)
}

// --------------------------------------------------------------------- PDH

/// One PDH query with its counters. English counter paths work on any UI language.
pub struct Pdh {
    query: PDH_HQUERY,
    buf: Vec<u64>,
}

unsafe impl Send for Pdh {}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Doubles, without the 100% cap (0x8000 = PDH_FMT_NOCAP100).
const FMT: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);

impl Pdh {
    pub fn new() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        let st = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) };
        (st == 0).then_some(Self { query, buf: Vec::new() })
    }

    pub fn add(&self, path: &str) -> Option<PDH_HCOUNTER> {
        let mut c = PDH_HCOUNTER::default();
        let path = HSTRING::from(path);
        let st = unsafe { PdhAddEnglishCounterW(self.query, &path, 0, &mut c) };
        (st == 0).then_some(c)
    }

    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.query) == 0 }
    }

    pub fn value(&self, c: Option<PDH_HCOUNTER>) -> Option<f64> {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let st = unsafe { PdhGetFormattedCounterValue(c?, FMT, None, &mut v) };
        if st != 0 || v.CStatus > 1 {
            return None;
        }
        Some(unsafe { v.Anonymous.doubleValue })
    }

    /// Calls `f(instance, value)` for every instance of a wildcard counter.
    pub fn each(&mut self, c: Option<PDH_HCOUNTER>, mut f: impl FnMut(&str, f64)) {
        let Some(c) = c else { return };
        for _ in 0..4 {
            let mut size = (self.buf.len() * 8) as u32;
            let mut count = 0u32;
            let ptr = (!self.buf.is_empty()).then_some(self.buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W);
            let st = unsafe { PdhGetFormattedCounterArrayW(c, FMT, &mut size, &mut count, ptr) };
            if st == PDH_MORE_DATA {
                self.buf.resize(size as usize / 8 + 512, 0);
                continue;
            }
            if st != 0 {
                return;
            }
            let items = unsafe {
                std::slice::from_raw_parts(self.buf.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize)
            };
            let mut name = String::with_capacity(96);
            for it in items {
                if it.FmtValue.CStatus > 1 || it.szName.is_null() {
                    continue;
                }
                name.clear();
                unsafe {
                    let w = it.szName.as_wide();
                    name.extend(char::decode_utf16(w.iter().copied()).map(|c| c.unwrap_or('?')));
                    f(&name, it.FmtValue.Anonymous.doubleValue);
                }
            }
            return;
        }
    }
}

/// Writes a text value below HKEY_CURRENT_USER unless it is already there.
pub fn set_user_string(key: &str, name: &str, value: &str) -> windows::core::Result<()> {
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    if reg_string(HKEY_CURRENT_USER, key, name).as_deref() == Some(value) {
        return Ok(());
    }
    let data = wide(value);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &windows::core::HSTRING::from(key), &windows::core::HSTRING::from(name), REG_SZ.0, Some(data.as_ptr().cast()), data.len() as u32 * 2) }.ok()
}

/// A name that nobody can guess.
pub fn random_name() -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut b = [0u8; 12];
    unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok().then(|| b.iter().map(|b| format!("{b:02x}")).collect())
}

/// SHA-256 as lowercase hex, computed by Windows.
pub fn sha256(data: &[u8]) -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.is_ok().then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

/// Whether this PC has a lid and a battery.
pub fn is_laptop() -> bool {
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    static LAPTOP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LAPTOP.get_or_init(|| {
        let mut c = SYSTEM_POWER_CAPABILITIES::default();
        unsafe { GetPwrCapabilities(&mut c) != 0 && c.LidPresent != 0 && c.SystemBatteriesPresent != 0 }
    })
}
