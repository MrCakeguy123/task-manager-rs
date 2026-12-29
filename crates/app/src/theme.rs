//! Colours and fonts, measured from the Windows 11 Task Manager.

use windows::UI::ViewManagement::{UIColorType, UISettings};

use crate::gfx::{argb, font, rgb, Color, Face, Font};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Res {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
    Temp,
    Battery,
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Window colour where Windows does not provide its translucent backdrop.
    pub mica: Color,
    pub content: Color,
    pub line: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub disabled: Color,
    pub label: Color,
    /// Column titles.
    pub head: Color,
    pub hover: Color,
    pub pressed: Color,
    pub row_hover: Color,
    pub control: Color,
    pub control_hover: Color,
    pub control_pressed: Color,
    pub control_edge: Color,
    pub field_focus: Color,
    pub card: Color,
    pub card_edge: Color,
    pub menu: Color,
    pub menu_edge: Color,
    pub dialog: Color,
    pub dialog_footer: Color,
    pub smoke: Color,
    pub scroll: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub on_accent: Color,
    pub good: Color,
    pub caution: Color,
    pub critical: Color,
    pub close_hover: Color,
    pub heat: [Color; 5],
    pub heat_line: Color,
}

struct Accent {
    light3: Color,
    light2: Color,
    light1: Color,
    dark1: Color,
    dark2: Color,
}

fn accent() -> Accent {
    let s = UISettings::new().ok();
    let get = |t: UIColorType, fallback: u32| {
        s.as_ref().and_then(|s| s.GetColorValue(t).ok()).map(|c| rgb((c.R as u32) << 16 | (c.G as u32) << 8 | c.B as u32)).unwrap_or(rgb(fallback))
    };
    Accent {
        light3: get(UIColorType::AccentLight3, 0x99EBFF),
        light2: get(UIColorType::AccentLight2, 0x60CDFF),
        light1: get(UIColorType::AccentLight1, 0x0091F8),
        dark1: get(UIColorType::AccentDark1, 0x005FB8),
        dark2: get(UIColorType::AccentDark2, 0x003D92),
    }
}

/// Whether Windows is set to dark apps.
pub fn system_dark() -> bool {
    use windows::Win32::System::Registry::HKEY_CURRENT_USER;
    taskmgr_core::util::reg_dword(HKEY_CURRENT_USER, "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize", "AppsUseLightTheme") == Some(0)
}

impl Theme {
    pub fn load(dark: bool) -> Self {
        let a = accent();
        if dark {
            let content = rgb(0x191919);
            // Cells deepen with use: tints of the accent's dark shades, as in Task Manager.
            let tint = |t: f32| a.dark2.alpha(t).over(content);
            Self {
                dark,
                mica: rgb(0x202020),
                content,
                line: rgb(0x2D2D2D),
                text: rgb(0xFFFFFF),
                text2: argb(0xC5FFFFFF),
                text3: argb(0x8BFFFFFF),
                disabled: argb(0x5DFFFFFF),
                label: rgb(0x9A9A9A),
                head: rgb(0xCFCFCF),
                hover: argb(0x0FFFFFFF),
                pressed: argb(0x0AFFFFFF),
                row_hover: rgb(0x2D2D2D),
                control: argb(0x0FFFFFFF),
                control_hover: argb(0x15FFFFFF),
                control_pressed: argb(0x08FFFFFF),
                control_edge: argb(0x18FFFFFF),
                field_focus: rgb(0x1F1F1F),
                card: argb(0x0DFFFFFF),
                card_edge: argb(0x12FFFFFF),
                menu: rgb(0x2C2C2C),
                menu_edge: argb(0x24FFFFFF),
                dialog: rgb(0x2B2B2B),
                dialog_footer: rgb(0x202020),
                smoke: argb(0x4D000000),
                scroll: rgb(0x9F9F9F),
                accent: a.light2,
                accent_text: a.light3,
                on_accent: rgb(0x000000),
                good: rgb(0x6CCB5F),
                caution: rgb(0xFCE100),
                critical: rgb(0xFF99A4),
                close_hover: rgb(0xC42B1C),
                heat: [tint(0.30), tint(0.70), tint(0.925), a.dark2, a.dark1],
                heat_line: rgb(0xFFFFFF).alpha(0.04),
            }
        } else {
            let content = rgb(0xFFFFFF);
            let tint = |t: f32| a.light2.alpha(t).over(content);
            Self {
                dark,
                mica: rgb(0xF3F3F3),
                content,
                line: rgb(0xE5E5E5),
                text: argb(0xE4000000),
                text2: argb(0x9E000000),
                text3: argb(0x72000000),
                disabled: argb(0x5C000000),
                label: rgb(0x707070),
                head: rgb(0x4C4C4C),
                hover: argb(0x0A000000),
                pressed: argb(0x06000000),
                row_hover: rgb(0xF0F0F0),
                control: argb(0xB3FFFFFF),
                control_hover: argb(0x80F9F9F9),
                control_pressed: argb(0x4DF9F9F9),
                control_edge: argb(0x1A000000),
                field_focus: rgb(0xFFFFFF),
                card: argb(0x05000000),
                card_edge: argb(0x14000000),
                menu: rgb(0xF9F9F9),
                menu_edge: argb(0x1F000000),
                dialog: rgb(0xFFFFFF),
                dialog_footer: rgb(0xF3F3F3),
                smoke: argb(0x4D000000),
                scroll: rgb(0x8A8A8A),
                accent: a.dark1,
                accent_text: a.dark2,
                on_accent: rgb(0xFFFFFF),
                good: rgb(0x0F7B0F),
                caution: rgb(0x9D5D00),
                critical: rgb(0xC42B1C),
                close_hover: rgb(0xC42B1C),
                heat: [tint(0.30), tint(0.70), tint(0.925), a.light2, a.light1],
                heat_line: rgb(0x000000).alpha(0.05),
            }
        }
    }

    /// Chart colours. Task Manager has its own set for each mode.
    pub fn res(&self, r: Res) -> Color {
        rgb(match (r, self.dark) {
            (Res::Cpu, true) => 0x31B0CD,
            (Res::Memory, true) => 0x768DF1,
            (Res::Disk, true) => 0x218B8B,
            (Res::Network, true) => 0xEF8CCB,
            (Res::Gpu, true) => 0xA083C9,
            (Res::Temp, true) => 0xF2A65A,
            (Res::Battery, true) => 0x7CC576,
            (Res::Cpu, false) => 0x0078D4,
            (Res::Memory, false) => 0x4F6BED,
            (Res::Disk, false) => 0x0E7878,
            (Res::Network, false) => 0xE43BA6,
            (Res::Gpu, false) => 0x8764B8,
            (Res::Temp, false) => 0xCA5010,
            (Res::Battery, false) => 0x2E7D32,
        })
    }
}

pub const LIST: Font = font(Face::List, 12.0);
pub const LIST_SMALL: Font = font(Face::List, 11.0);
pub const HEAD_VALUE: Font = font(Face::List, 16.0);
pub const GROUP: Font = font(Face::List, 16.0);
pub const RES_TITLE: Font = font(Face::List, 29.0);
pub const STAT: Font = font(Face::List, 21.0);
pub const CAPTION: Font = font(Face::Body, 12.0);
pub const BODY: Font = font(Face::Body, 14.0);
pub const BODY_SEMI: Font = font(Face::BodySemi, 14.0);
pub const SUBTITLE: Font = font(Face::BodySemi, 20.0);
pub const TITLE: Font = font(Face::BodySemi, 28.0);

/// Segoe Fluent Icons used by Task Manager.
pub mod icon {
    pub const PROCESSES: char = '\u{ECAA}';
    pub const PERFORMANCE: char = '\u{E9D9}';
    pub const HISTORY: char = '\u{E81C}';
    pub const STARTUP: char = '\u{EC4A}';
    pub const USERS: char = '\u{E716}';
    pub const DETAILS: char = '\u{E8FD}';
    pub const SERVICES: char = '\u{EA86}';
    pub const SENSORS: char = '\u{E9CA}';
    pub const SETTINGS: char = '\u{E713}';
    pub const RUN: char = '\u{EFDA}';
    pub const END: char = '\u{E733}';
    pub const LEAF: char = '\u{EC0A}';
    pub const MORE: char = '\u{E712}';
    pub const SEARCH: char = '\u{E721}';
    pub const CLEAR: char = '\u{E894}';
    pub const MINIMIZE: char = '\u{E921}';
    pub const MAXIMIZE: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const CLOSE: char = '\u{E8BB}';
    pub const RIGHT: char = '\u{E970}';
    pub const DOWN: char = '\u{E70D}';
    pub const UP: char = '\u{E70E}';
    pub const CHECK: char = '\u{E73E}';
    pub const PAUSE: char = '\u{E769}';
    pub const PLAY: char = '\u{E768}';
    pub const STOP: char = '\u{E71A}';
    pub const RESTART: char = '\u{E72C}';
    pub const COPY: char = '\u{E8C8}';
    pub const FOLDER: char = '\u{E838}';
    pub const OPEN: char = '\u{E8A7}';
    pub const PROPERTIES: char = '\u{E90F}';
    pub const SHIELD: char = '\u{EA18}';
    pub const DISCONNECT: char = '\u{E8F8}';
    pub const ACCOUNTS: char = '\u{E716}';
    pub const GRAPH: char = '\u{E9D2}';
    pub const THEME: char = '\u{E790}';
    pub const HOME: char = '\u{E80F}';
    pub const SPEED: char = '\u{EC4A}';
    pub const WINDOW: char = '\u{E737}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const RESET: char = '\u{E777}';
    pub const DELETE: char = '\u{E74D}';
    pub const TEMPERATURE: char = '\u{E9CA}';
    pub const WARNING: char = '\u{E7BA}';
    pub const BOLT: char = '\u{E945}';
    pub const BATTERY: char = '\u{E83F}';
    pub const PLUG: char = '\u{E8AE}';
    pub const BELL: char = '\u{EA8F}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const POWER: char = '\u{E7E8}';
    pub const RENAME: char = '\u{E8AC}';
    pub const HIDE: char = '\u{ED1A}';
    pub const SMALL_VIEW: char = '\u{E8A0}';
}
