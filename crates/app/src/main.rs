#![windows_subsystem = "windows"]
//! A Windows 11 style task manager.

mod alerts;
mod app;
mod chart;
mod clipboard;
mod demo;
mod elevate;
mod fmt;
mod gfx;
mod icons;
mod live;
mod menu;
mod mini;
mod pages;
mod settings;
mod snapshot;
mod table;
mod theme;
mod toast;
mod ui;
mod uia;
mod window;

use std::path::PathBuf;

use app::Page;
use settings::Look;

fn main() {
    unsafe {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| -> Option<String> {
        args.iter().enumerate().find_map(|(i, a)| a.strip_prefix(&format!("{name}=")).map(str::to_string).or_else(|| (a == name).then(|| args.get(i + 1).cloned()).flatten()))
    };
    if let Some(out) = value("--snapshot") {
        attach_console();
        let size = value("--size").and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1100, 720));
        let o = snapshot::Options {
            out: PathBuf::from(out),
            page: value("--page").and_then(|p| Page::from_name(&p)),
            size,
            scale: value("--scale").and_then(|s| s.parse().ok()).unwrap_or(1.0),
            look: match value("--theme").as_deref() {
                Some("light") => Look::Light,
                Some("dark") => Look::Dark,
                _ => Look::System,
            },
            warm: value("--warm").and_then(|s| s.parse().ok()).unwrap_or(2),
            script: value("--do").unwrap_or_default(),
            dir: value("--data").map(PathBuf::from).unwrap_or_else(settings::data_dir),
            inactive: args.iter().any(|a| a == "--inactive"),
            sample_history: args.iter().any(|a| a == "--sample-history"),
            demo: args.iter().any(|a| a == "--demo"),
            battery: value("--battery"),
            mini: args.iter().any(|a| a == "--mini"),
        };
        if let Err(e) = snapshot::run(&o) {
            println!("snapshot failed: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    let flag = |f: &str| args.iter().any(|a| a == f);
    if flag("--replaces") && elevate::is_elevated() && elevate::take_pass() {
        elevate::open_windows_task_manager();
        return;
    }
    if flag("--original") {
        elevate::open_windows_task_manager();
        // The original asks for its second start only after this one.
        std::thread::sleep(std::time::Duration::from_secs(5));
        return;
    }
    let start = window::Start {
        // Windows itself starts Task Manager with /startup from its notifications.
        page: value("--page").and_then(|p| Page::from_name(&p)).or_else(|| flag("/startup").then_some(Page::Startup)),
        take_over: flag("--take-over"),
        data: value("--data").map(PathBuf::from),
        separate: flag("--separate"),
        tray: flag("--tray"),
    };
    if let Err(e) = window::run(start) {
        window::log(&format!("could not start: {e:#}"));
        window::fatal(&format!("Task Manager could not start.\n\n{e:#}"));
        std::process::exit(1);
    }
}

/// Lets a windowed program print to the terminal it was started from.
fn attach_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
