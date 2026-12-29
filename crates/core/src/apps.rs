//! Groups processes into applications the way Task Manager's Processes page does.

use std::collections::HashMap;
use std::sync::Arc;

use crate::process::{Proc, ProcKey, Status};
use crate::services::Service;
use crate::util::arc;
use crate::winenum::AppWindow;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    App,
    #[default]
    Background,
    Windows,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::App => "Apps",
            Kind::Background => "Background processes",
            Kind::Windows => "Windows processes",
        }
    }
    pub fn type_label(self) -> &'static str {
        match self {
            Kind::App => "App",
            Kind::Background => "Background process",
            Kind::Windows => "Windows process",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Totals {
    pub cpu: f64,
    pub memory: u64,
    pub read_bps: f64,
    pub write_bps: f64,
    pub net_bps: f64,
    pub net_send: Option<f64>,
    pub net_recv: Option<f64>,
    pub gpu: f64,
    pub gpu_dedicated: u64,
}

#[derive(Clone, Debug, Default)]
pub struct AppGroup {
    /// The process the group is named after.
    pub root: ProcKey,
    pub kind: Kind,
    pub name: Arc<str>,
    pub publisher: Arc<str>,
    /// Indices into the snapshot's process list, root first.
    pub procs: Vec<usize>,
    pub windows: Vec<AppWindow>,
    /// Display names of the services hosted by a service host.
    pub services: Vec<Service>,
    pub status: Status,
    pub totals: Totals,
    pub gpu_engine: Arc<str>,
    pub gpu_index: u8,
}

/// These start other programs without being part of them, so their children stand alone.
const LAUNCHERS: [&str; 14] = [
    "explorer.exe", "services.exe", "svchost.exe", "wininit.exe", "winlogon.exe", "smss.exe", "csrss.exe", "userinit.exe",
    "sihost.exe", "system", "taskhostw.exe", "taskmgr.exe", "launchtm.exe", "consent.exe",
];

const WINDOWS_PROCESSES: [&str; 24] = [
    "system", "secure system", "registry", "memory compression", "system interrupts", "smss.exe", "csrss.exe", "wininit.exe",
    "services.exe", "lsass.exe", "lsaiso.exe", "winlogon.exe", "svchost.exe", "fontdrvhost.exe", "dwm.exe", "explorer.exe",
    "sihost.exe", "taskhostw.exe", "ctfmon.exe", "conhost.exe", "logonui.exe", "userinit.exe", "wudfhost.exe", "vmmem",
];

fn is(name: &str, list: &[&str]) -> bool {
    list.iter().any(|l| name.eq_ignore_ascii_case(l))
}

/// Whether `p` is an app of its own rather than a part of its parent `q`.
fn stands_alone(p: &Proc, q: &Proc, has_window: bool) -> bool {
    if p.name.eq_ignore_ascii_case(&q.name) {
        return false;
    }
    let other_package = match (&p.meta.package, &q.meta.package) {
        (Some(a), Some(b)) => a != b,
        (Some(_), None) => true,
        _ => false,
    };
    if other_package {
        return true;
    }
    if !has_window {
        return false;
    }
    // Steam, Epic and Electron apps draw their window from a helper program. A game or any other
    // program they start has a window too, but not a helper's name and publisher.
    let name = p.name.to_ascii_lowercase();
    const HELPERS: [&str; 9] = ["helper", "webview", "cef", "renderer", "crash", "overlay", "tray", "browser", "subprocess"];
    let helper = HELPERS.iter().any(|h| name.contains(h));
    let same_maker = !p.publisher.is_empty() && p.publisher == q.publisher;
    !(helper && (same_maker || name == "msedgewebview2.exe"))
}

/// Package family of a package full name: "Name_1.0.0.0_x64__hash" -> "Name_hash".
pub fn package_family(full: &str) -> String {
    let mut parts = full.split('_');
    let name = parts.next().unwrap_or("");
    let hash = full.rsplit('_').next().unwrap_or("");
    format!("{name}_{hash}")
}

pub fn group(procs: &[Proc], windows: &[AppWindow], services: &HashMap<u32, Vec<Service>>) -> Vec<AppGroup> {
    let by_pid: HashMap<u32, usize> = procs.iter().enumerate().map(|(i, p)| (p.key.pid, i)).collect();
    let mut wins: HashMap<u32, Vec<&AppWindow>> = HashMap::new();
    for w in windows {
        wins.entry(w.pid).or_default().push(w);
    }

    // Walk towards the ancestor that owns each process.
    let mut root: Vec<Option<usize>> = vec![None; procs.len()];
    for start in 0..procs.len() {
        let mut chain = vec![start];
        let mut cur = start;
        let found = loop {
            if let Some(r) = root[cur] {
                break r;
            }
            let p = &procs[cur];
            // A parent PID can belong to a newer, unrelated process once the real parent has exited.
            let parent = by_pid.get(&p.ppid).copied().filter(|&i| {
                let q = &procs[i];
                i != cur && q.key.pid != 0 && q.key.created <= p.key.created && !is(&q.name, &LAUNCHERS)
            });
            let Some(up) = parent else { break cur };
            let q = &procs[up];
            if stands_alone(p, q, wins.contains_key(&p.key.pid)) {
                break cur;
            }
            if chain.len() > 64 {
                break cur;
            }
            chain.push(up);
            cur = up;
        };
        for i in chain {
            root[i] = Some(found);
        }
    }

    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, r) in root.iter().enumerate() {
        if !procs[i].is_idle() {
            members.entry(r.unwrap_or(i)).or_default().push(i);
        }
    }

    let mut out: Vec<AppGroup> = members
        .into_iter()
        .map(|(r, mut list)| {
            list.sort_by_key(|&i| (i != r, std::cmp::Reverse(procs[i].private_ws), procs[i].key));
            let p = &procs[r];
            let mut g = AppGroup { root: p.key, name: p.title.clone(), publisher: p.publisher.clone(), ..Default::default() };
            for &i in &list {
                let q = &procs[i];
                let t = &mut g.totals;
                t.cpu += q.cpu;
                t.memory += q.private_ws;
                t.read_bps += q.read_bps;
                t.write_bps += q.write_bps;
                t.net_bps += q.net_bps;
                t.net_send = add(t.net_send, q.net_send);
                t.net_recv = add(t.net_recv, q.net_recv);
                t.gpu_dedicated += q.gpu_dedicated;
                if q.gpu > 0.0 && (g.gpu_engine.is_empty() || q.gpu > t.gpu) {
                    g.gpu_engine = q.gpu_engine.clone();
                    g.gpu_index = q.gpu_index;
                }
                t.gpu += q.gpu;
                g.status.eco |= q.status.eco;
                if let Some(w) = wins.get(&q.key.pid) {
                    g.status.hung |= w.iter().any(|w| w.hung);
                    g.windows.extend(w.iter().map(|w| (*w).clone()));
                }
            }
            g.totals.gpu = g.totals.gpu.min(100.0);
            g.totals.cpu = g.totals.cpu.min(100.0);
            g.status.suspended = list.iter().all(|&i| procs[i].status.suspended);
            g.kind = if !g.windows.is_empty() {
                Kind::App
            } else if is(&p.name, &WINDOWS_PROCESSES) {
                Kind::Windows
            } else {
                Kind::Background
            };
            if let Some(s) = services.get(&p.key.pid) {
                if p.name.eq_ignore_ascii_case("svchost.exe") {
                    g.name = service_host_name(s);
                }
                g.services = s.clone();
            }
            g.procs = list;
            g
        })
        .collect();
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| cmp_names(&a.name, &b.name)).then(a.root.cmp(&b.root)));
    out
}

fn add(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        _ => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// Case-insensitive order without allocating.
pub fn cmp_names(a: &str, b: &str) -> std::cmp::Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase))
}

fn service_host_name(s: &[Service]) -> Arc<str> {
    match s {
        [one] => arc(&format!("Service Host: {}", one.display)),
        many => {
            let who = match &*many[0].account {
                "SYSTEM" => "Local System",
                "LOCAL SERVICE" => "Local Service",
                "NETWORK SERVICE" => "Network Service",
                _ => &many[0].group,
            };
            arc(&format!("Service Host: {who}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ProcMeta;

    fn p(pid: u32, ppid: u32, name: &str, created: i64) -> Proc {
        Proc { key: ProcKey { pid, created }, ppid, name: arc(name), title: arc(name), cpu: 1.0, private_ws: 10, ..Default::default() }
    }
    fn w(pid: u32) -> AppWindow {
        AppWindow { hwnd: 1, pid, title: "t".into(), hung: false }
    }
    fn find<'a>(g: &'a [AppGroup], name: &str) -> &'a AppGroup {
        g.iter().find(|g| &*g.name == name).unwrap_or_else(|| panic!("no group {name}"))
    }

    #[test]
    fn children_join_their_app_and_launchers_do_not_adopt() {
        let procs = [
            p(10, 1, "explorer.exe", 1),
            p(20, 10, "chrome.exe", 2),
            p(21, 20, "chrome.exe", 3),
            p(22, 21, "helper.exe", 4),
            p(30, 10, "steam.exe", 2),
        ];
        let g = group(&procs, &[w(20)], &HashMap::new());
        assert_eq!(g.len(), 3);
        let c = find(&g, "chrome.exe");
        assert_eq!((c.kind, c.procs.len(), c.procs[0], c.totals.memory), (Kind::App, 3, 1, 30));
        assert_eq!(find(&g, "steam.exe").kind, Kind::Background);
        assert_eq!(find(&g, "explorer.exe").kind, Kind::Windows);
    }

    #[test]
    fn a_game_started_by_a_launcher_app_is_its_own_app() {
        let mut procs = [p(30, 1, "steam.exe", 1), p(31, 30, "steamwebhelper.exe", 2), p(40, 30, "game.exe", 3), p(41, 40, "crash.exe", 4)];
        procs[0].publisher = arc("Valve Corporation");
        procs[1].publisher = arc("Valve Corporation");
        let g = group(&procs, &[w(31), w(40)], &HashMap::new());
        assert_eq!(find(&g, "game.exe").procs.len(), 2);
        // The web helper draws Steam's window, so it stays with Steam.
        let s = find(&g, "steam.exe");
        assert_eq!((s.procs.len(), s.kind), (2, Kind::App));
    }

    #[test]
    fn a_reused_parent_pid_is_not_a_parent() {
        let procs = [p(50, 1, "new.exe", 100), p(51, 50, "old.exe", 5)];
        assert_eq!(group(&procs, &[], &HashMap::new()).len(), 2);
    }

    #[test]
    fn parent_loops_end() {
        let procs = [p(60, 61, "a.exe", 5), p(61, 60, "b.exe", 5)];
        assert!(!group(&procs, &[], &HashMap::new()).is_empty());
    }

    #[test]
    fn store_apps_leave_the_program_that_started_them() {
        let mut child = p(71, 70, "calc.exe", 2);
        child.meta = Arc::new(ProcMeta { package: Some(arc("Calc_1_x64__h")), ..Default::default() });
        assert_eq!(group(&[p(70, 1, "cmd.exe", 1), child], &[], &HashMap::new()).len(), 2);
    }

    #[test]
    fn service_hosts_are_named_after_their_service() {
        let s = |d: &str| Service { display: arc(d), account: arc("SYSTEM"), ..Default::default() };
        assert_eq!(&*service_host_name(&[s("Themes")]), "Service Host: Themes");
        assert_eq!(&*service_host_name(&[s("Power"), s("Plug and Play")]), "Service Host: Local System");
    }

    #[test]
    fn package_families() {
        assert_eq!(package_family("Microsoft.WindowsCalculator_11.0.0.0_x64__8wekyb3d8bbwe"), "Microsoft.WindowsCalculator_8wekyb3d8bbwe");
    }
}
