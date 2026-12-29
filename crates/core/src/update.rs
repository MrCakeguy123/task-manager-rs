//! Looks for a newer release on GitHub and fetches its setup.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

pub const RELEASES: &str = "https://github.com/MrCakeguy123/task-manager-rs/releases/latest";
const LATEST: &str = "/repos/MrCakeguy123/task-manager-rs/releases/latest";
const DOWNLOADS: &str = "https://github.com/MrCakeguy123/task-manager-rs/releases/download/";
const MAX_SETUP: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub setup: Option<Setup>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub url: String,
    pub sha256: String,
}

type Version = (u32, u32, u32);

pub fn parse(v: &str) -> Option<Version> {
    let mut p = v.trim().trim_start_matches('v').split('.').map(|x| x.parse().ok());
    let out = (p.next()??, p.next()??, p.next()??);
    p.next().is_none().then_some(out)
}

pub fn is_newer(found: &str, own: &str) -> bool {
    matches!((parse(found), parse(own)), (Some(a), Some(b)) if a > b)
}

/// A request handle that closes itself.
struct Net(*mut c_void);

impl Net {
    fn new(h: *mut c_void) -> Result<Self, String> {
        if h.is_null() { Err(windows::core::Error::from_thread().message()) } else { Ok(Self(h)) }
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Fetches one file over HTTPS. WinHTTP checks the certificate and follows only secure redirects.
fn get(host: &str, path: &str, max: usize) -> Result<Vec<u8>, String> {
    let err = |e: windows::core::Error| e.message();
    unsafe {
        let s = Net::new(WinHttpOpen(w!("TaskManagerRS"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(s.0, 10_000, 10_000, 20_000, 20_000).map_err(err)?;
        let c = Net::new(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0))?;
        let r = Net::new(WinHttpOpenRequest(c.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0).map_err(err)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut()).map_err(err)?;
        let (mut code, mut n) = (0u32, 4u32);
        WinHttpQueryHeaders(r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some((&mut code as *mut u32).cast()), &mut n, std::ptr::null_mut()).map_err(err)?;
        if code != 200 {
            return Err(format!("GitHub answered with code {code}"));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let mut got = 0;
            WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got).map_err(err)?;
            if got == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..got as usize]);
            if out.len() > max {
                return Err("The download is larger than expected".into());
            }
        }
    }
}

fn read_release(json: &[u8]) -> Option<Release> {
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        browser_download_url: String,
        digest: Option<String>,
    }
    #[derive(Deserialize)]
    struct Answer {
        tag_name: String,
        #[serde(default)]
        assets: Vec<Asset>,
    }
    let a: Answer = serde_json::from_slice(json).ok()?;
    parse(&a.tag_name)?;
    let setup = a.assets.iter().find(|x| x.name.ends_with("-setup.exe") && x.browser_download_url.starts_with(DOWNLOADS)).and_then(|x| {
        let sha = x.digest.as_deref()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Setup { url: x.browser_download_url.clone(), sha256: sha })
    });
    Some(Release { version: a.tag_name.trim_start_matches('v').into(), setup })
}

/// The newest release.
pub fn latest() -> Result<Release, String> {
    read_release(&get("api.github.com", LATEST, 1 << 20)?).ok_or_else(|| "GitHub's answer could not be read".into())
}

/// A checked setup file. While this exists nobody can change, replace or delete the file.
pub struct Checked {
    pub path: PathBuf,
    _lock: File,
}

/// Saves the setup in a new folder below `dir` and checks what is on the disk.
pub fn download(s: &Setup, dir: &Path) -> Result<Checked, String> {
    let path = s.url.strip_prefix("https://github.com").ok_or("Unexpected address")?;
    let data = get("github.com", path, MAX_SETUP)?;
    keep(&data, s, dir)
}

fn keep(data: &[u8], s: &Setup, dir: &Path) -> Result<Checked, String> {
    let text = |e: std::io::Error| e.to_string();
    // A new folder holds no library that the setup could pick up by mistake.
    let own = dir.join(crate::util::random_name().ok_or("No random number")?);
    std::fs::create_dir_all(dir).map_err(text)?;
    std::fs::create_dir(&own).map_err(text)?;
    let path = own.join("TaskManagerRS-setup.exe");
    std::fs::write(&path, data).map_err(text)?;
    // Others may only read from here on, and the check reads through the same handle.
    let mut lock = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&path).map_err(text)?;
    let mut found = Vec::new();
    lock.read_to_end(&mut found).map_err(text)?;
    if crate::util::sha256(&found).as_deref() != Some(s.sha256.as_str()) {
        drop(lock);
        let _ = std::fs::remove_dir_all(&own);
        return Err("The download is damaged".into());
    }
    Ok(Checked { path, _lock: lock })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.10.0", "0.9.9") && is_newer("1.0.0", "0.99.0"));
        assert!(!is_newer("0.4.0", "0.4.0") && !is_newer("0.3.9", "0.4.0") && !is_newer("nightly", "0.4.0") && !is_newer("1.2", "0.1.0"));
    }

    #[test]
    fn a_checked_setup_cannot_be_swapped() {
        let d = std::env::temp_dir().join(format!("taskmgr-rs-update-{}", std::process::id()));
        let s = Setup { url: String::new(), sha256: crate::util::sha256(b"good").unwrap() };
        assert!(keep(b"bad", &s, &d).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let c = keep(b"good", &s, &d).unwrap();
        assert!(std::fs::write(&c.path, b"evil").is_err() && std::fs::remove_file(&c.path).is_err() && std::fs::rename(&c.path, d.join("x")).is_err());
        assert_eq!(std::fs::read(&c.path).unwrap(), b"good");
        drop(c);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn releases_are_read_with_care() {
        let sha = "ab".repeat(32);
        let json = |url: &str, digest: &str| format!(r#"{{"tag_name":"v1.2.3","assets":[{{"name":"TaskManagerRS-1.2.3.zip","browser_download_url":"x","digest":null}},{{"name":"TaskManagerRS-1.2.3-setup.exe","browser_download_url":"{url}","digest":"{digest}"}}]}}"#);
        let good = format!("{DOWNLOADS}v1.2.3/TaskManagerRS-1.2.3-setup.exe");
        let r = read_release(json(&good, &format!("sha256:{sha}")).as_bytes()).unwrap();
        assert_eq!((r.version.as_str(), r.setup), ("1.2.3", Some(Setup { url: good.clone(), sha256: sha.clone() })));
        // Another address or a missing checksum leaves only the notice.
        for bad in [json("https://example.com/TaskManagerRS-1.2.3-setup.exe", &format!("sha256:{sha}")), json(&good, "md5:1")] {
            assert_eq!(read_release(bad.as_bytes()).unwrap().setup, None);
        }
        assert_eq!(read_release(b"{\"tag_name\":\"latest\"}"), None);
        assert_eq!(read_release(b"<html>"), None);
    }
}
