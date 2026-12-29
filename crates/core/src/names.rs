//! Friendly names and publishers, read from files on background threads and cached.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};

use crate::util::arc;

#[derive(Clone, Debug, Default)]
pub struct FileFacts {
    pub description: Arc<str>,
    pub company: Arc<str>,
    pub version: Arc<str>,
}

#[derive(Default)]
struct Shared {
    done: Mutex<(HashMap<Arc<str>, Arc<FileFacts>>, usize)>,
    changed: Condvar,
}

pub struct Names {
    shared: Arc<Shared>,
    asked: HashMap<Arc<str>, ()>,
    ask: Sender<Arc<str>>,
}

/// Store apps are looked up by their application ID instead of a file path.
pub const APP_PREFIX: &str = "app:";

impl Names {
    pub fn new() -> Self {
        let shared = Arc::new(Shared::default());
        let (ask, rx) = channel::<Arc<str>>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..4 {
            let (shared, rx) = (shared.clone(), rx.clone());
            let _ = std::thread::Builder::new().name(format!("names-{i}")).spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                }
                loop {
                    let next = rx.lock().ok().and_then(|r| r.recv().ok());
                    let Some(key) = next else { break };
                    let facts = Arc::new(match key.strip_prefix(APP_PREFIX) {
                        Some(id) => FileFacts { description: arc(&app_name(id).unwrap_or_default()), ..Default::default() },
                        None => file_facts(&key),
                    });
                    if let Ok(mut g) = shared.done.lock() {
                        g.0.insert(key, facts);
                        g.1 -= 1;
                        shared.changed.notify_all();
                    }
                }
            });
        }
        Self { shared, asked: HashMap::new(), ask }
    }

    /// The facts for a file, or `None` while they are still being read.
    pub fn get(&mut self, key: &Arc<str>) -> Option<Arc<FileFacts>> {
        if !self.asked.contains_key(key) {
            self.asked.insert(key.clone(), ());
            if let Ok(mut g) = self.shared.done.lock() {
                g.1 += 1;
            }
            let _ = self.ask.send(key.clone());
            return None;
        }
        self.shared.done.lock().ok()?.0.get(key).cloned()
    }

    /// Waits for the outstanding lookups, so the first list appears with its final names.
    pub fn settle(&self, max: Duration) {
        let until = Instant::now() + max;
        let Ok(mut g) = self.shared.done.lock() else { return };
        while g.1 > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match self.shared.changed.wait_timeout(g, left) {
                Ok((n, _)) => g = n,
                Err(_) => break,
            }
        }
    }
}

fn app_name(aumid: &str) -> Option<String> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{aumid}")), None).ok()?;
        let p = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.filter(|s| !s.is_empty() && !s.contains('!'))
    }
}

pub fn file_facts(path: &str) -> FileFacts {
    let mut f = FileFacts::default();
    let p = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&p, None);
        if size == 0 {
            return f;
        }
        let mut buf = vec![0u64; size as usize / 8 + 1];
        if GetFileVersionInfoW(&p, None, size, buf.as_mut_ptr().cast()).is_err() {
            return f;
        }
        let query = |sub: &str| -> Option<(*const u16, usize)> {
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
            VerQueryValueW(buf.as_ptr().cast(), &HSTRING::from(sub), &mut ptr, &mut len)
                .as_bool()
                .then_some((ptr as *const u16, len as usize))
                .filter(|(p, n)| !p.is_null() && *n > 0)
        };
        let mut langs: Vec<(u16, u16)> = Vec::new();
        if let Some((p, n)) = query("\\VarFileInfo\\Translation") {
            for i in 0..n / 4 {
                langs.push((*p.add(i * 2), *p.add(i * 2 + 1)));
            }
        }
        langs.extend([(0x409, 0x4B0), (0x409, 0x4E4), (0, 0x4B0)]);
        let text = |name: &str| -> Arc<str> {
            for (l, c) in &langs {
                if let Some((p, n)) = query(&format!("\\StringFileInfo\\{l:04x}{c:04x}\\{name}")) {
                    let s = crate::util::from_wide(std::slice::from_raw_parts(p, n));
                    let s = s.trim();
                    if !s.is_empty() {
                        return arc(s);
                    }
                }
            }
            arc("")
        };
        f.description = text("FileDescription");
        f.company = text("CompanyName");
        f.version = text("ProductVersion");
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_files_have_a_name_and_publisher() {
        let f = file_facts("C:\\Windows\\System32\\notepad.exe");
        assert_eq!(&*f.description, "Notepad");
        assert_eq!(&*f.company, "Microsoft Corporation");
        assert!(file_facts("C:\\no\\such\\file.exe").description.is_empty());
    }

    #[test]
    fn lookups_arrive_after_settling() {
        let mut n = Names::new();
        let k = arc("C:\\Windows\\explorer.exe");
        assert!(n.get(&k).is_none());
        n.settle(Duration::from_secs(5));
        assert!(!n.get(&k).unwrap().description.is_empty());
    }
}
