//! Prints what the data engine reads, to check it against other tools.

use std::time::{Duration, Instant};

use taskmgr_core::apps::Kind;
use taskmgr_core::system::{Collector, Snapshot};
use taskmgr_core::{sensors, startup, users};

const HELP: &str = "taskmgr-probe [all|cpu|memory|disks|network|gpu|battery|update|apps|processes|services|startup|users|sensors|cost] [seconds]";

fn mb(v: u64) -> f64 {
    v as f64 / 1048576.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let what = args.first().map(String::as_str).unwrap_or("all");
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1);
    if matches!(what, "-h" | "--help" | "help") {
        println!("{HELP}");
        return;
    }
    if what == "cost" {
        return cost();
    }
    let mut c = Collector::new();
    std::thread::sleep(Duration::from_millis(200));
    c.sample();
    std::thread::sleep(Duration::from_secs(secs));
    let s = c.sample();
    let all = what == "all";
    if all || what == "cpu" {
        cpu(&s);
    }
    if all || what == "memory" {
        let (m, i) = (&s.mem, &s.mem_info);
        println!("MEMORY {:.1}% in use {:.0} MB, modified {:.0}, standby {:.0}, free {:.0}, compressed {:.0}, total {:.0}", m.used_percent(), mb(m.in_use), mb(m.modified), mb(m.standby), mb(m.free), mb(m.compressed), mb(m.total));
        println!("  committed {:.0}/{:.0} MB, cached {:.0}, paged {:.0}, non-paged {:.0}, processes {} threads {} handles {}", mb(m.commit), mb(m.commit_limit), mb(m.cached), mb(m.paged_pool), mb(m.nonpaged_pool), m.processes, m.threads, m.handles);
        println!("  {} {} MT/s, slots {}/{}, {}, installed {:.0} MB", i.kind, i.speed_mts, i.slots_used, i.slots, i.form_factor, mb(i.installed_bytes));
        i.modules.iter().for_each(|m| println!("  {m}"));
    }
    if all || what == "disks" {
        for d in &s.disks {
            println!("DISK {} {} {} {:?} sys={} page={} cap {:.0} GB formatted {:.0} GB free {:.0} GB", d.index, d.info.model, d.info.kind, d.info.letters, d.info.system, d.info.page_file, mb(d.info.capacity) / 1024.0, mb(d.info.formatted) / 1024.0, mb(d.info.free) / 1024.0);
            println!("  read {:.2} MB/s write {:.2} MB/s active {:.1}% latency {:.2} ms queue {:.0} iops {:.0}/{:.0} temp {:?}", d.read_bps / 1048576.0, d.write_bps / 1048576.0, d.active, d.latency_ms, d.queue, d.read_iops, d.write_iops, d.temp_c);
            println!("  health {:?}", d.health);
        }
    }
    if all || what == "network" {
        for n in &s.nets {
            println!("NET {} [{}] {} up={} send {:.1} Kbps recv {:.1} Kbps link {} Mbps {:?} {:?} ssid {:?} {:?} {:?}", n.name, n.kind.label(), n.adapter, n.up, n.send_bps * 8.0 / 1000.0, n.recv_bps * 8.0 / 1000.0, n.link_bps / 1_000_000, n.ipv4, n.ipv6, n.ssid, n.signal, n.wifi_type);
        }
    }
    if all || what == "gpu" {
        for g in s.gpus.iter().chain(&s.npus) {
            println!("GPU {} load {:.1}% ded {:.0}/{:.0} MB shared {:.0}/{:.0} MB temp {:?} power {:?}/{:?} W fan {:?}% {:?} rpm core {:?} mem {:?} MHz", g.info.name, g.load, mb(g.dedicated), mb(g.info.dedicated_total), mb(g.shared), mb(g.info.shared_total), g.temp_c, g.power_w, g.power_limit_w, g.fan_percent, g.fan_rpm, g.core_mhz, g.mem_mhz);
            println!("  driver {} {} dx {} {} engines {:?}", g.info.driver_version, g.info.driver_date, g.info.directx, g.info.location, g.engines.iter().map(|e| format!("{} {:.1}", e.name, e.load)).collect::<Vec<_>>());
        }
    }
    if all || what == "battery" {
        s.batteries.iter().for_each(|b| println!("BATTERY {} {b:?}", b.state()));
    }
    if what == "update" {
        println!("{:?}", taskmgr_core::update::latest());
    }
    if all || what == "apps" {
        for k in [Kind::App, Kind::Background, Kind::Windows] {
            let list: Vec<_> = s.groups.iter().filter(|g| g.kind == k).collect();
            println!("{} ({})", k.title().to_uppercase(), list.len());
            for g in list {
                let t = &g.totals;
                println!("  {:<44} {:>3}p {:>5.1}% {:>8.1} MB  R {:>7.2} W {:>7.2} MB/s  net {:>7.1} Kbps gpu {:>4.1}% {}{}{} | {}", g.name, g.procs.len(), t.cpu, mb(t.memory), t.read_bps / 1048576.0, t.write_bps / 1048576.0, t.net_bps * 8.0 / 1000.0, t.gpu, if g.status.eco { "eco " } else { "" }, if g.status.suspended { "suspended " } else { "" }, if g.status.hung { "hung" } else { "" }, g.publisher);
            }
        }
    }
    if what == "processes" {
        for p in &s.procs {
            println!("{:>6} {:<30} {:<16} {:<4} el={:?} crit={} prio {:>2} thr {:>4} h {:>6} ws {:>8.1} priv {:>8.1} | {} | {}", p.key.pid, p.name, p.meta.user, p.meta.arch, p.meta.elevated, p.meta.critical, p.base_priority, p.threads, p.handles, mb(p.working_set), mb(p.private_ws), p.title, p.meta.path.as_deref().unwrap_or("-"));
        }
    }
    if what == "services" {
        for v in s.services.iter() {
            println!("{:<34} {:>6} {:<9} {:<10} {:<18} {:<30} {}", v.name, v.pid, v.state.label(), v.start, v.account, v.group, v.display);
        }
    }
    if all || what == "startup" {
        println!("STARTUP (BIOS {:?} s)", startup::bios_seconds());
        for i in startup::list() {
            println!("  {:<36} {:<30} {:<8} {:<12} {:<28} {}", i.name, i.publisher, if i.enabled { "Enabled" } else { "Disabled" }, i.impact.label(), i.source.label(), i.path.as_deref().unwrap_or(&i.command));
        }
    }
    if all || what == "users" {
        users::sessions().iter().for_each(|u| println!("USER {u:?}"));
    }
    if all || what == "sensors" {
        println!("HELPER {}", if s.helper.is_some() { "running" } else { "not running" });
        for x in sensors::collect(&s) {
            println!("  {:<52} {:<16} {:<12} {:>9.2} {}", x.device, x.name, x.unit.title(), x.value, x.source);
        }
    }
}

fn cpu(s: &Snapshot) {
    let (c, i) = (&s.cpu, &s.cpu_info);
    println!("CPU {} | {} sockets {} cores ({}P+{}E) {} logical | base {} MHz | L1 {} KB L2 {:.1} MB L3 {:.1} MB | virt {} hv {}", i.name, i.sockets, i.cores, i.p_cores, i.e_cores, i.logical, i.base_mhz, i.l1_bytes / 1024, mb(i.l2_bytes), mb(i.l3_bytes), i.virtualization, i.hypervisor);
    println!("  load {:.1}% kernel {:.1}% interrupts {:.2}% | speed {:.0} MHz, P {:?}, E {:?} | up {} s", c.load, c.kernel, c.interrupts, c.mhz, c.p_mhz.map(|v| v.round()), c.e_mhz.map(|v| v.round()), s.uptime_s);
    println!("  per core MHz {:?}", c.core_mhz.iter().map(|v| v.round() as u32).collect::<Vec<_>>());
    println!("  nominal {:?}", i.nominal_mhz);
    println!("  sum of processes {:.1}%", s.procs.iter().filter(|p| !p.is_idle()).map(|p| p.cpu).sum::<f64>());
}

/// How long a reading takes and how much CPU the engine uses.
fn cost() {
    let t = Instant::now();
    let mut c = Collector::new();
    println!("start {:?}", t.elapsed());
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(900));
        let t = Instant::now();
        let s = c.sample();
        let me = s.proc_by_pid(std::process::id()).unwrap();
        println!("reading {:>6.1} ms | own CPU {:.2}% of the PC, {:.1} MB private", t.elapsed().as_secs_f64() * 1000.0, me.cpu, mb(me.private_ws));
    }
}
