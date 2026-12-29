//! Invented readings for pictures of the interface, so that they show nobody's programs.

use std::sync::Arc;

use taskmgr_core::apps::{AppGroup, Kind, Totals};
use taskmgr_core::disk::{DiskInfo, DiskSample};
use taskmgr_core::helper::{BoardKind::*, BoardReading, CpuSensors, Frame};
use taskmgr_core::network::{NetKind, NetSample};
use taskmgr_core::process::{Proc, ProcKey, ProcMeta, Status};
use taskmgr_core::system::Snapshot;
use taskmgr_core::util::arc;

/// Name, program file, type, processes, CPU %, memory MB, read and write MB/s, network Mbps, GPU %, efficiency mode.
type App = (&'static str, &'static str, Kind, usize, f64, f64, f64, f64, f64, f64, bool);

const APPS: &[App] = &[
    ("Command Prompt", "System32\\cmd.exe", Kind::App, 3, 0.2, 38.4, 0.0, 0.0, 0.0, 0.0, false),
    ("Disk Cleanup", "System32\\cleanmgr.exe", Kind::App, 1, 6.4, 112.7, 184.2, 0.6, 0.0, 0.0, false),
    ("File Explorer", "explorer.exe", Kind::App, 1, 0.8, 231.5, 2.1, 0.0, 0.0, 1.2, false),
    ("Notepad", "System32\\notepad.exe", Kind::App, 2, 0.0, 46.9, 0.0, 0.0, 0.0, 0.0, false),
    ("PowerShell", "System32\\WindowsPowerShell\\v1.0\\powershell.exe", Kind::App, 6, 3.7, 1312.6, 0.4, 31.8, 14.6, 0.0, false),
    ("Registry Editor", "regedit.exe", Kind::App, 1, 0.0, 9.3, 0.0, 0.0, 0.0, 0.0, false),
    ("Task Manager", "System32\\Taskmgr.exe", Kind::App, 1, 0.3, 51.8, 0.0, 0.0, 0.0, 0.1, false),
    ("Calculator", "System32\\calc.exe", Kind::Background, 1, 0.0, 22.1, 0.0, 0.0, 0.0, 0.0, true),
    ("COM Surrogate", "System32\\dllhost.exe", Kind::Background, 1, 0.0, 4.2, 0.0, 0.0, 0.0, 0.0, false),
    ("CTF Loader", "System32\\ctfmon.exe", Kind::Background, 1, 0.1, 18.6, 0.0, 0.0, 0.0, 0.0, false),
    ("Host Process for Windows Tasks", "System32\\taskhostw.exe", Kind::Background, 1, 0.0, 7.9, 0.0, 0.0, 0.0, 0.0, false),
    ("Microsoft Windows Search Indexer", "System32\\SearchIndexer.exe", Kind::Background, 1, 1.4, 64.3, 0.7, 5.2, 0.0, 0.0, false),
    ("Runtime Broker", "System32\\RuntimeBroker.exe", Kind::Background, 4, 0.0, 31.7, 0.0, 0.0, 0.0, 0.0, false),
    ("Spooler SubSystem App", "System32\\spoolsv.exe", Kind::Background, 1, 0.0, 6.8, 0.0, 0.0, 0.0, 0.0, false),
    ("System Information", "System32\\msinfo32.exe", Kind::Background, 1, 0.0, 12.4, 0.0, 0.0, 0.0, 0.0, false),
    ("Windows Security notification icon", "System32\\SecurityHealthSystray.exe", Kind::Background, 1, 0.0, 3.1, 0.0, 0.0, 0.0, 0.0, false),
    ("Client Server Runtime Process", "System32\\conhost.exe", Kind::Windows, 1, 0.0, 2.4, 0.0, 0.0, 0.0, 0.0, false),
    ("Desktop Window Manager", "System32\\dwm.exe", Kind::Windows, 1, 1.1, 96.2, 0.0, 0.0, 0.0, 4.3, false),
    ("Services and Controller app", "System32\\services.exe", Kind::Windows, 1, 0.1, 8.7, 0.0, 0.0, 0.0, 0.0, false),
];

const MB: f64 = 1048576.0;

/// `n` counts the readings, so graphs get a shape.
pub fn dress(s: &mut Snapshot, n: u64) {
    let t = n as f64;
    let wave = |mid: f64, a: f64, b: f64, p: f64| (mid + a * (t / 5.0 + p).sin() + b * (t / 1.7 + p * 2.0).sin()).max(0.0);
    let peak = |at: f64, wide: f64, high: f64| high * (-((t - at) / wide).powi(2)).exp();

    s.cpu.load = wave(15.0, 5.0, 3.0, 0.0) + peak(38.0, 4.0, 46.0);
    s.cpu.kernel = s.cpu.load * 0.22;
    for (i, c) in s.cpu.cores.iter_mut().enumerate() {
        *c = (s.cpu.load * (0.6 + 0.5 * ((i * 7 % 5) as f64 / 4.0)) + 6.0 * (t / 2.0 + i as f64).sin()).clamp(0.0, 100.0);
    }
    let hot = 41.0 + s.cpu.load * 0.42;
    s.cpu_sensors = CpuSensors {
        package_c: Some(hot),
        max_core_c: Some(hot - 1.0),
        tjmax_c: Some(100.0),
        cores_c: (0..s.cpu_info.cores).map(|i| (hot - 3.0 - (i * 5 % 7) as f64).round()).collect(),
        package_w: Some(24.0 + s.cpu.load * 1.9),
        core_w: Some(20.0 + s.cpu.load * 1.8),
        core_v: Some(1.284),
        throttling: false,
    };
    (s.mem.total, s.mem.in_use) = (34_190_000_000, (12.6e9 + 4e8 * (t / 9.0).sin()) as u64);
    (s.mem.processes, s.mem.threads, s.mem.handles, s.uptime_s) = (214, 3_168, 96_412, 273_845);

    let disk = |index, letter: &str, model: &str, kind: &str, active, read, write, temp| DiskSample {
        index,
        info: DiskInfo { model: model.into(), kind: kind.into(), capacity: 1 << 40, letters: vec![letter.into()], ..Default::default() },
        read_bps: read,
        write_bps: write,
        active,
        temp_c: Some(temp),
        ..Default::default()
    };
    s.disks = vec![
        disk(0, "C:", "NVMe SSD 1 TB", "SSD (NVMe)", wave(12.0, 6.0, 4.0, 1.0), wave(188.0, 60.0, 30.0, 1.0) * MB, wave(38.0, 14.0, 9.0, 2.0) * MB, 43.0),
        disk(1, "D:", "SATA SSD 2 TB", "SSD (SATA)", 0.0, 0.0, 0.0, 31.0),
    ];
    s.nets = vec![NetSample {
        luid: 1,
        kind: NetKind::Ethernet,
        name: "Ethernet".into(),
        adapter: "2.5 Gigabit Ethernet".into(),
        up: true,
        send_bps: wave(9.0e4, 4e4, 3e4, 0.5),
        recv_bps: wave(1.75e6, 6e5, 3e5, 1.5),
        link_bps: 1_000_000_000,
        ..Default::default()
    }];
    for g in &mut s.gpus {
        (g.load, g.temp_c, g.power_w, g.asleep) = (wave(9.0, 4.0, 2.0, 2.0), Some(46.0), Some(31.4), false);
    }
    let board = |kind, name: &str, value| BoardReading { kind, name: name.into(), value };
    s.helper = Some(Arc::new(Frame {
        board_chip: "Mainboard (ITE IT8689E)".into(),
        board: vec![
            board(Temperature, "System 1", 33.0),
            board(Temperature, "Chipset", 41.0),
            board(Temperature, "Voltage regulator", 46.0),
            board(Fan, "CPU fan", wave(1210.0, 30.0, 12.0, 0.0)),
            board(Fan, "System fan 1", 846.0),
            board(Fan, "System fan 2", 858.0),
            board(Voltage, "CPU core", 1.284),
            board(Voltage, "+12 V", 12.096),
        ],
        net_ok: true,
        ..Default::default()
    }));

    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    (s.procs, s.groups) = Default::default();
    for (i, (name, file, kind, count, cpu, mem, read, write, net, gpu, eco)) in APPS.iter().enumerate() {
        let first = s.procs.len();
        let status = Status { eco: *eco, ..Default::default() };
        for k in 0..*count {
            s.procs.push(Proc {
                key: ProcKey { pid: 1000 + (i * 40 + k * 4) as u32, created: 1 },
                name: arc(file.rsplit('\\').next().unwrap_or(file)),
                title: arc(name),
                publisher: arc("Microsoft Corporation"),
                meta: Arc::new(ProcMeta { path: Some(arc(&format!("{windows}\\{file}"))), ..Default::default() }),
                status,
                threads: 8,
                ..Default::default()
            });
        }
        s.groups.push(AppGroup {
            root: s.procs[first].key,
            kind: *kind,
            name: arc(name),
            publisher: arc("Microsoft Corporation"),
            procs: (first..first + count).collect(),
            totals: Totals { cpu: *cpu, memory: (mem * MB) as u64, read_bps: read * MB, write_bps: write * MB, net_bps: net * 125_000.0, gpu: *gpu, ..Default::default() },
            status,
            ..Default::default()
        });
    }
    s.services = Default::default();
}

/// A laptop's battery, in use or "charging".
pub fn add_battery(s: &mut Snapshot, tick: u64, how: &str) {
    use taskmgr_core::battery::{BatteryInfo, BatterySample};
    let info = BatteryInfo { name: "Laptop battery".into(), chemistry: "Lithium-ion".into(), design_mwh: Some(76_000), full_mwh: Some(71_440), cycles: Some(48), ..Default::default() };
    let charging = how == "charging";
    let percent = how.parse().unwrap_or(62.0);
    let sign = if charging { -2.6 } else { 1.0 };
    s.batteries = vec![BatterySample {
        index: 0,
        info: Arc::new(info),
        discharging: !charging,
        charging,
        plugged_in: charging,
        percent,
        remaining_mwh: Some((71_440.0 * percent / 100.0) as u32),
        rate_w: Some(sign * if tick < 3 { -14.2 } else { -14.2 - 3.0 * (tick as f64 / 5.0).sin() - 1.2 * (tick as f64 / 1.7).sin() }),
        voltage_v: Some(15.62),
        seconds: Some(if charging { 2_580 } else { (percent * 181.0) as u64 }),
        ..Default::default()
    }];
}
