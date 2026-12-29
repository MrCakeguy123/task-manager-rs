//! Program icons, loaded on background threads and cached per size.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use windows::core::HSTRING;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SHDefExtractIconW, SHGetStockIconInfo, SHGSI_ICONLOCATION, SHSTOCKICONINFO, SIID_APPLICATION, SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

use crate::gfx::{Canvas, Rect};
use crate::ui::Ui;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    File(Arc<str>),
    /// A Store app by application ID.
    App(Arc<str>),
    /// The plain program icon Windows shows for files without one.
    Program,
    /// A symbol from the icon font.
    Glyph(char),
}

#[derive(Clone)]
struct Pixels {
    data: Vec<u8>,
    w: u32,
    h: u32,
}

type Key = (Icon, u32);

pub struct Icons {
    ready: HashMap<Key, Option<ID2D1Bitmap1>>,
    ask: Sender<Key>,
    got: Receiver<(Key, Option<Pixels>)>,
    pending: usize,
}

impl Icons {
    /// `wake` runs on a loader thread whenever an icon is ready.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (ask, rx) = channel::<Key>();
        let (tx, got) = channel();
        let rx = Arc::new(Mutex::new(rx));
        let wake = Arc::new(wake);
        for i in 0..3 {
            let (rx, tx, wake) = (rx.clone(), tx.clone(), wake.clone());
            let _ = std::thread::Builder::new().name(format!("icons-{i}")).spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                }
                loop {
                    let next = rx.lock().ok().and_then(|r| r.recv().ok());
                    let Some(k) = next else { break };
                    let px = load(&k.0, k.1);
                    if tx.send((k, px)).is_err() {
                        break;
                    }
                    wake();
                }
            });
        }
        Self { ready: HashMap::new(), ask, got, pending: 0 }
    }

    fn take(&mut self, c: &Canvas) {
        while let Ok((k, px)) = self.got.try_recv() {
            self.pending -= 1;
            let b = px.and_then(|p| c.image(&p.data, p.w, p.h));
            self.ready.insert(k, b);
        }
    }

    pub fn draw(&mut self, c: &Canvas, icon: &Icon, r: Rect, opacity: f32) {
        if !c.draw {
            return;
        }
        self.take(c);
        let px = (r.w * c.scale).round() as u32;
        for i in [icon, &Icon::Program] {
            let key = (i.clone(), px);
            match self.ready.get(&key) {
                Some(Some(b)) => return c.draw_image(b, r, opacity),
                Some(None) => {}
                None => {
                    self.ready.insert(key.clone(), None);
                    self.pending += 1;
                    let _ = self.ask.send(key);
                }
            }
        }
    }

    /// Forgets the images, which belong to a graphics device that is gone.
    pub fn reset(&mut self) {
        self.ready.clear();
    }

    /// Waits for everything asked for so far, for snapshots.
    pub fn settle(&mut self, c: &Canvas) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while self.pending > 0 && std::time::Instant::now() < until {
            self.take(c);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl Ui<'_> {
    pub fn icon(&mut self, i: &Icon, r: Rect, opacity: f32) {
        match i {
            Icon::Glyph(g) => self.c.glyph(*g, r, 14.0, self.t.text2.alpha(opacity)),
            _ if self.visible(r) => self.icons.draw(self.c, i, r, opacity),
            _ => {}
        }
    }
}

fn load(i: &Icon, px: u32) -> Option<Pixels> {
    match i {
        Icon::File(p) => from_file(p, 0, px).or_else(|| shell_image(p, px)),
        Icon::Glyph(_) => None,
        Icon::App(id) => shell_image(&format!("shell:AppsFolder\\{id}"), px),
        Icon::Program => unsafe {
            let mut s = SHSTOCKICONINFO { cbSize: std::mem::size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
            SHGetStockIconInfo(SIID_APPLICATION, SHGSI_ICONLOCATION, &mut s).ok()?;
            let path = taskmgr_core::util::from_wide(&s.szPath);
            from_file(&path, s.iIcon, px)
        },
    }
}

fn from_file(path: &str, index: i32, px: u32) -> Option<Pixels> {
    unsafe {
        let mut h = HICON::default();
        // Returns S_FALSE when the file has no icon.
        let hr = SHDefExtractIconW(&HSTRING::from(path), index, 0, Some(&mut h), None, px);
        if hr.0 != 0 || h.is_invalid() {
            return None;
        }
        let out = icon_pixels(h);
        let _ = DestroyIcon(h);
        out
    }
}

fn shell_image(name: &str, px: u32) -> Option<Pixels> {
    unsafe {
        let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(name), None).ok()?;
        let b = f.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT).ok()?;
        let p = bitmap_pixels(b);
        let _ = DeleteObject(b.into());
        // The shell already premultiplies these.
        p
    }
}

/// Top-down BGRA rows of a bitmap.
unsafe fn bitmap_pixels(b: HBITMAP) -> Option<Pixels> {
    let mut bm = BITMAP::default();
    if GetObjectW(b.into(), std::mem::size_of::<BITMAP>() as i32, Some((&mut bm as *mut BITMAP).cast())) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut data = vec![0u8; (w * h * 4) as usize];
    let dc = GetDC(None);
    let n = GetDIBits(dc, b, 0, h as u32, Some(data.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    (n > 0).then_some(Pixels { data, w: w as u32, h: h as u32 })
}

unsafe fn icon_pixels(h: HICON) -> Option<Pixels> {
    let mut i = ICONINFO::default();
    GetIconInfo(h, &mut i).ok()?;
    let color = (!i.hbmColor.is_invalid()).then(|| bitmap_pixels(i.hbmColor)).flatten();
    let mask = bitmap_pixels(i.hbmMask);
    let _ = DeleteObject(i.hbmColor.into());
    let _ = DeleteObject(i.hbmMask.into());
    let mut p = color?;
    if p.data.chunks_exact(4).all(|c| c[3] == 0) {
        // Old icons have no alpha; their mask says which pixels are transparent.
        let m = mask?;
        for (c, m) in p.data.chunks_exact_mut(4).zip(m.data.chunks_exact(4)) {
            c[3] = if m[0] == 0 { 255 } else { 0 };
        }
    }
    for c in p.data.chunks_exact_mut(4) {
        let a = c[3] as u32;
        for v in &mut c[..3] {
            *v = (*v as u32 * a / 255) as u8;
        }
    }
    Some(p)
}

/// A file's icon as a handle, for the title bar, taskbar and notification area.
pub fn window_icon(path: &str, px: u32) -> Option<HICON> {
    let mut h = HICON::default();
    let hr = unsafe { SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut h), None, px) };
    (hr.0 == 0 && !h.is_invalid()).then_some(h)
}
