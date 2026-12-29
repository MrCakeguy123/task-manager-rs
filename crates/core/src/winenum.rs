//! Top-level application windows: which process owns them and whether they respond.

use windows::core::{BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
    IsHungAppWindow, IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

#[derive(Clone, Debug)]
pub struct AppWindow {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub hung: bool,
}

/// Windows that would appear on the taskbar.
pub fn app_windows() -> Vec<AppWindow> {
    let mut out: Vec<AppWindow> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&mut out as *mut Vec<AppWindow> as isize));
    }
    out
}

unsafe extern "system" fn visit(h: HWND, l: LPARAM) -> BOOL {
    let out = &mut *(l.0 as *mut Vec<AppWindow>);
    if !IsWindowVisible(h).as_bool() {
        return true.into();
    }
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    let app = ex & WS_EX_APPWINDOW.0 != 0;
    let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.0.is_null());
    if ex & WS_EX_TOOLWINDOW.0 != 0 || (!app && (owned || ex & WS_EX_NOACTIVATE.0 != 0)) {
        return true.into();
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
    if cloaked != 0 {
        return true.into();
    }
    let mut text = [0u16; 512];
    let n = GetWindowTextW(h, &mut text) as usize;
    let mut class = [0u16; 128];
    let c = GetClassNameW(h, &mut class) as usize;
    let class = String::from_utf16_lossy(&class[..c]);
    if n == 0 || matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
        return true.into();
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    if class == "ApplicationFrameWindow" {
        // Store apps draw inside a frame owned by another process; the inner window has the real owner.
        if let Ok(inner) = FindWindowExW(Some(h), None, &HSTRING::from("Windows.UI.Core.CoreWindow"), PCWSTR::null()) {
            GetWindowThreadProcessId(inner, Some(&mut pid));
        }
    }
    out.push(AppWindow {
        hwnd: h.0 as isize,
        pid,
        title: String::from_utf16_lossy(&text[..n]),
        hung: IsHungAppWindow(h).as_bool(),
    });
    true.into()
}
