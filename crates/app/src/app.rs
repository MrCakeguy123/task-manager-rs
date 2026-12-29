//! Application state and the frame around every page.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use taskmgr_core::actions;
use taskmgr_core::history::History;
use taskmgr_core::process::ProcKey;
use taskmgr_core::startup::{Source as StartSource, StartupItem};
use taskmgr_core::system::Snapshot;
use taskmgr_core::update::{self, Release};
use windows::Win32::Foundation::HWND;

use crate::alerts::Alerts;
use crate::elevate::{self, Op};
use crate::gfx::{rect, Align, Rect};
use crate::live::Live;
use crate::pages;
use crate::settings::{AlertLimits, CpuGraph, Look, MiniRow, Settings, Speed};
use crate::table::Col;
use crate::theme::*;
use crate::ui::{id, sub, Event, Key, Role, Ui};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Page {
    #[default]
    Processes,
    Performance,
    Sensors,
    History,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}

impl Page {
    pub const NAV: [Page; 8] =
        [Page::Processes, Page::Performance, Page::Sensors, Page::History, Page::Startup, Page::Users, Page::Details, Page::Services];

    pub fn title(self) -> &'static str {
        match self {
            Page::Processes => "Processes",
            Page::Performance => "Performance",
            Page::Sensors => "Sensors",
            Page::History => "App history",
            Page::Startup => "Startup apps",
            Page::Users => "Users",
            Page::Details => "Details",
            Page::Services => "Services",
            Page::Settings => "Settings",
        }
    }
    fn icon(self) -> char {
        match self {
            Page::Processes => icon::PROCESSES,
            Page::Performance => icon::PERFORMANCE,
            Page::Sensors => icon::SENSORS,
            Page::History => icon::HISTORY,
            Page::Startup => icon::STARTUP,
            Page::Users => icon::USERS,
            Page::Details => icon::DETAILS,
            Page::Services => icon::SERVICES,
            Page::Settings => icon::SETTINGS,
        }
    }
    pub fn from_name(s: &str) -> Option<Page> {
        let s = s.to_ascii_lowercase();
        Page::NAV.into_iter().chain([Page::Settings]).find(|p| format!("{p:?}").to_ascii_lowercase() == s)
    }
}

/// Everything a menu entry or button can do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Go(Page),
    RunTask,
    /// Processes to end, and what to call them.
    End(Vec<ProcKey>, String),
    EndTree(ProcKey, String),
    EndNow(Vec<ProcKey>, String),
    Suspend(Vec<ProcKey>, bool),
    Efficiency(Vec<ProcKey>, String, bool),
    EfficiencyNow(Vec<ProcKey>, bool),
    Priority(Vec<ProcKey>, u32),
    AskAffinity(ProcKey, String),
    Affinity(ProcKey, usize),
    Dump(ProcKey, String),
    Reveal(String),
    SearchOnline(String),
    Properties(String),
    ToDetails(Vec<u32>),
    ToServices(u32),
    RestartExplorer(ProcKey),
    SwitchTo(isize),
    MinimizeWindow(isize),
    MaximizeWindow(isize),
    CloseWindow(isize),
    Expand(u64),
    ExpandAll(bool),
    GroupByType,
    Column(&'static str, &'static str),
    ResetColumns(&'static str),
    PickColumns(&'static str),
    Service(&'static str, String),
    OpenProgram(&'static str, &'static str),
    Startup(StartSource, String, Option<String>, String, bool),
    Disconnect(u32),
    AskSignOut(u32, String),
    SignOut(u32),
    SetSpeed(Speed),
    SetLook(Look),
    SetStart(Option<Page>),
    CpuGraph(CpuGraph),
    KernelTimes,
    CopyReport,
    CopyText(String),
    HistoryRange(u32),
    AskClearHistory,
    ClearHistory,
    Sensors(bool),
    /// Starts the installed sensor helper again.
    StartSensors,
    Fahrenheit(bool),
    ResetRanges,
    GpuEngine(usize, String),
    ReplaceTaskManager(bool),
    OpenOriginal,
    RestartElevated,
    UpdateInstalled,
    /// Shows or hides the small view.
    Mini(bool),
    MiniRow(MiniRow),
    MiniOpacity(u32),
    MiniThrough(bool),
    SetAlerts(AlertLimits),
    /// A sensor's key and the name shown now.
    AskRename(String, String),
    HideSensor(String),
    ShowSensors,
    Autostart(bool),
    CheckUpdates,
    InstallUpdate,
    ResetSettings,
    Elevated(Op),
}

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub label: String,
    pub icon: Option<char>,
    pub action: Option<Action>,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub radio: bool,
    pub sub: Vec<Item>,
    pub separator: bool,
    pub keys: &'static str,
}

impl Item {
    pub fn new(label: &str, action: Action) -> Self {
        Self { label: label.into(), action: Some(action), enabled: true, ..Default::default() }
    }
    pub fn icon(mut self, i: char) -> Self {
        self.icon = Some(i);
        self
    }
    pub fn when(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    pub fn check(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self
    }
    pub fn radio(mut self, on: bool) -> Self {
        self.checked = Some(on);
        self.radio = true;
        self
    }
    pub fn keys(mut self, k: &'static str) -> Self {
        self.keys = k;
        self
    }
    pub fn submenu(label: &str, sub: Vec<Item>) -> Self {
        Self { label: label.into(), enabled: true, sub, ..Default::default() }
    }
    pub fn line() -> Self {
        Self { separator: true, ..Default::default() }
    }
}

/// Requests for the window that hosts the app.
#[derive(Clone, Debug)]
pub enum Cmd {
    Minimize,
    MaximizeRestore,
    Close,
    Quit,
    Menu { items: Vec<Item>, at: (f32, f32), width: f32 },
    Interval(Option<Duration>),
    Refresh,
    Theme,
    OnTop,
    Mini,
    /// Title and text of a Windows notification.
    Notify(String, String),
}

#[derive(Clone, Debug)]
pub enum Kind {
    Confirm(Action),
    Affinity { key: ProcKey, mask: usize, system: usize },
    Columns(&'static str),
    /// The sensor's key, its own name and the text being typed.
    Rename { key: String, own: String, text: String },
}

#[derive(Clone, Debug)]
pub struct Dialog {
    pub title: String,
    pub text: String,
    pub ok: String,
    pub cancel: Option<String>,
    pub kind: Kind,
    pub check: Option<(String, bool)>,
}

impl Dialog {
    pub fn confirm(title: &str, text: &str, ok: &str, action: Action) -> Self {
        Self { title: title.into(), text: text.into(), ok: ok.into(), cancel: Some("Cancel".into()), kind: Kind::Confirm(action), check: None }
    }
}

pub struct Toast {
    pub text: String,
    pub action: Option<(String, Action)>,
    pub error: bool,
    pub since: Instant,
}

/// Results from background work.
pub enum Msg {
    Startup(Vec<StartupItem>),
    /// What was attempted, whether it worked, and how to retry it elevated.
    Done { ok: Option<String>, error: Option<String>, retry: Option<Op>, reload_startup: bool },
    Dumped(PathBuf),
    Helper(elevate::Status),
    /// Whether an elevated copy has taken over.
    Restarted(bool),
    /// What GitHub answered, and whether the user is waiting for it.
    Update(Result<Release, String>, bool),
    UpdateFailed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Update {
    /// Nothing newer is known.
    #[default]
    Current,
    Asking,
    Found(Release),
    Installing(Release),
}

/// Why there are no CPU and motherboard readings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Never turned on.
    Off,
    /// On, but no reading has arrived yet.
    Starting,
    /// On, but the helper does not answer.
    Stopped,
}

pub struct App {
    pub set: Settings,
    pub dir: PathBuf,
    pub page: Page,
    pub snap: Option<Arc<Snapshot>>,
    pub live: Live,
    pub search: String,
    pub history: Option<Arc<RwLock<History>>>,
    pub cmds: Vec<Cmd>,
    pub dialog: Option<Dialog>,
    pub toast: Option<Toast>,
    pub elevated: bool,
    pub helper: elevate::Status,
    /// When the sensor helper was last asked to start; `None` until it is known whether it is installed.
    pub helper_since: Option<Instant>,
    pub maximized: bool,
    pub focused: bool,
    pub hwnd: HWND,
    /// False in snapshots and tests: nothing outside the app is touched.
    pub live_actions: bool,
    /// GDI and USER object counts are only read while a column shows them.
    pub want_gui: bool,
    alerts: Alerts,
    pub update: Update,
    ask_at: Instant,
    pub log: Vec<Action>,
    pub processes: pages::processes::State,
    pub processes_pending: Vec<u64>,
    pub performance: pages::performance::State,
    pub sensors: pages::sensors::State,
    pub app_history: pages::history::State,
    pub startup: pages::startup::State,
    pub users: pages::users::State,
    pub details: pages::details::State,
    pub services: pages::services::State,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
    save_at: Option<Instant>,
}

pub const TITLE_H: f32 = 52.0;
pub const RAIL_W: f32 = 48.0;
const NAV_OPEN_W: f32 = 240.0;
pub const HEADER_H: f32 = 51.0;
/// Lists start one pixel below the header's line.
pub const LIST_TOP: f32 = HEADER_H + 1.0;
const SEARCH: u64 = id("search");
pub const CAPTION_W: f32 = 46.0;
pub const CAPTION_H: f32 = 32.0;

/// Search box in the title bar: a third of the window, a little left of centre.
pub fn search_rect(w: f32) -> Rect {
    let width = (w * 0.337).clamp(150.0, 520.0).min(w - 330.0).max(0.0);
    let x = (w / 2.0 - 14.5 - width / 2.0).max(150.0).round();
    rect(x, 10.0, width, 32.0)
}

pub fn caption_rect(i: usize, w: f32) -> Rect {
    rect(w - CAPTION_W * (3 - i) as f32, 0.0, CAPTION_W, CAPTION_H)
}

impl App {
    pub fn new(dir: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let set = Settings::load(&dir);
        let page = set.start_page.unwrap_or(set.last_page);
        let (tx, rx) = channel();
        let t = |k: &str| set.tables.get(k).cloned().unwrap_or_default();
        Self {
            processes: pages::processes::State::new(t("processes")),
            processes_pending: Vec::new(),
            performance: Default::default(),
            sensors: Default::default(),
            app_history: pages::history::State::new(t("history")),
            startup: pages::startup::State::new(t("startup")),
            users: pages::users::State::new(t("users")),
            details: pages::details::State::new(t("details")),
            services: pages::services::State::new(t("services")),
            set,
            dir,
            page,
            snap: None,
            live: Live::default(),
            search: String::new(),
            history: None,
            cmds: Vec::new(),
            dialog: None,
            toast: None,
            elevated: elevate::is_elevated(),
            helper: elevate::Status::default(),
            helper_since: None,
            maximized: false,
            focused: true,
            hwnd: HWND::default(),
            live_actions: true,
            want_gui: false,
            alerts: Alerts::default(),
            update: Update::default(),
            // Not while everything else is starting.
            ask_at: Instant::now() + Duration::from_secs(20),
            log: Vec::new(),
            tx,
            rx,
            wake,
            save_at: None,
        }
    }

    // ------------------------------------------------------------- state

    pub fn deliver(&mut self, s: Arc<Snapshot>) {
        self.live.add(&s);
        for (title, text) in self.alerts.check(&s, &self.set) {
            self.cmds.push(Cmd::Notify(title, text));
        }
        self.startup.rate(s.helper.as_deref());
        self.snap = Some(s);
        self.processes.follow(self.snap.as_ref());
    }

    /// Takes in finished background work. Returns true when something changed.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(m) = self.rx.try_recv() {
            any = true;
            match m {
                Msg::Startup(l) => self.startup.take(l, self.snap.as_ref().and_then(|s| s.helper.as_deref())),
                Msg::Dumped(p) => {
                    let s = p.to_string_lossy().to_string();
                    self.say(&format!("Memory dump saved: {s}"), Some(("Open folder".into(), Action::Reveal(s))));
                }
                Msg::Helper(s) => {
                    if self.live_actions && s.outdated && !self.helper.outdated && self.toast.is_none() {
                        self.say("The installed copy is from another build", Some(("Update".into(), Action::UpdateInstalled)));
                    }
                    if self.helper_since.is_none() || s.sensors && !self.helper.sensors {
                        self.helper_since = Some(Instant::now());
                    }
                    self.helper = s;
                }
                Msg::Update(r, asked) => self.answer(r, asked),
                Msg::UpdateFailed(e) => {
                    if let Update::Installing(r) = std::mem::take(&mut self.update) {
                        self.update = Update::Found(r);
                    }
                    self.fail(&e);
                }
                Msg::Restarted(true) => self.cmds.push(Cmd::Quit),
                Msg::Restarted(false) => self.fail("Restarting as administrator was cancelled."),
                Msg::Done { ok, error, retry, reload_startup } => {
                    if reload_startup {
                        self.startup.load(&self.tx, &self.wake);
                    }
                    match (error, retry) {
                        (Some(e), Some(op)) if !self.elevated => {
                            self.dialog = Some(Dialog::confirm(
                                "Administrator rights needed",
                                &format!("{e}\n\nWindows allows this only with administrator rights. You can try again with them; Windows will ask you to confirm."),
                                "Try as administrator",
                                Action::Elevated(op),
                            ))
                        }
                        (Some(e), _) => self.fail(&e),
                        (None, _) => {
                            if let Some(s) = ok {
                                self.say(&s, None);
                            }
                        }
                    }
                    self.cmds.push(Cmd::Refresh);
                }
            }
        }
        if let Some(t) = &self.toast {
            if t.since.elapsed() > Duration::from_secs(if t.action.is_some() { 9 } else { 5 }) {
                self.toast = None;
                any = true;
            }
        }
        if self.live_actions && Instant::now() >= self.ask_at {
            self.ask_at = Instant::now() + Duration::from_secs(3600);
            let age = taskmgr_core::util::unix_ms() / 1000 - self.set.checked_at;
            if self.set.check_updates && !(0..86_400).contains(&age) && self.update == Update::Current {
                self.ask_github(false);
            }
        }
        if self.save_at.is_some_and(|t| Instant::now() >= t) {
            self.save_now();
        }
        any
    }

    fn ask_github(&mut self, asked: bool) {
        self.update = Update::Asking;
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Update(update::latest(), asked));
            wake();
        });
    }

    fn answer(&mut self, r: Result<Release, String>, asked: bool) {
        self.update = Update::Current;
        match r {
            Ok(r) => {
                self.set.checked_at = taskmgr_core::util::unix_ms() / 1000;
                self.changed();
                if update::is_newer(&r.version, env!("CARGO_PKG_VERSION")) {
                    self.say(&format!("Version {} is available", r.version), Some(("Update".into(), Action::InstallUpdate)));
                    self.update = Update::Found(r);
                } else if asked {
                    self.say("This is the newest version", None);
                }
            }
            // Without a connection there is nothing to report unless somebody asked.
            Err(e) if asked => self.fail(&format!("The check did not work: {}", e.trim())),
            Err(_) => {}
        }
    }

    pub fn say(&mut self, text: &str, action: Option<(String, Action)>) {
        self.toast = Some(Toast { text: text.into(), action, error: false, since: Instant::now() });
    }

    pub fn fail(&mut self, text: &str) {
        self.toast = Some(Toast { text: text.into(), action: None, error: true, since: Instant::now() });
    }

    /// Saves shortly, so dragging a column edge does not write a file per pixel.
    pub fn changed(&mut self) {
        self.save_at = Some(Instant::now() + Duration::from_millis(800));
    }

    pub fn save_now(&mut self) {
        self.save_at = None;
        self.set.last_page = self.page;
        for (k, c) in [
            ("processes", &self.processes.view.cfg),
            ("history", &self.app_history.view.cfg),
            ("startup", &self.startup.view.cfg),
            ("users", &self.users.view.cfg),
            ("details", &self.details.view.cfg),
            ("services", &self.services.view.cfg),
        ] {
            self.set.tables.insert(k.into(), c.clone());
        }
        if self.live_actions {
            self.set.save(&self.dir);
        }
    }

    fn table(&mut self, name: &str) -> (&mut crate::table::TableCfg, &'static [Col]) {
        match name {
            "history" => (&mut self.app_history.view.cfg, pages::history::COLS),
            "startup" => (&mut self.startup.view.cfg, pages::startup::COLS),
            "users" => (&mut self.users.view.cfg, pages::users::COLS),
            "details" => (&mut self.details.view.cfg, pages::details::COLS),
            "services" => (&mut self.services.view.cfg, pages::services::COLS),
            _ => (&mut self.processes.view.cfg, pages::processes::COLS),
        }
    }

    pub fn column_menu(&mut self, name: &'static str, at: (f32, f32)) {
        let (cfg, cols) = self.table(name);
        let mut items: Vec<Item> = Vec::new();
        if cols.len() <= 20 {
            items.extend(cols[1..].iter().map(|c| Item::new(c.title, Action::Column(name, c.key)).check(cfg.is_shown(cols, c.key))));
        } else {
            items.push(Item::new("Select columns", Action::PickColumns(name)));
        }
        items.push(Item::line());
        items.push(Item::new("Restore default columns", Action::ResetColumns(name)).icon(icon::RESET));
        self.menu(items, at);
    }

    pub fn menu(&mut self, items: Vec<Item>, at: (f32, f32)) {
        self.cmds.push(Cmd::Menu { items, at, width: 0.0 });
    }

    // ----------------------------------------------------------- actions

    pub fn act(&mut self, a: Action) {
        self.log.push(a.clone());
        if self.log.len() > 64 {
            self.log.remove(0);
        }
        match a {
            Action::Go(p) => self.go(p),
            Action::End(keys, name) => {
                let critical = self.snap.as_ref().is_some_and(|s| s.procs.iter().any(|p| keys.contains(&p.key) && p.meta.critical));
                if critical {
                    let mut d = Dialog::confirm(
                        &format!("Do you want to end {name}?"),
                        "This is a system process. Ending it will make Windows unusable or shut it down, and you will lose data that has not been saved.",
                        "End process",
                        Action::EndNow(keys, name),
                    );
                    d.check = Some(("Abandon unsaved data and shut down".into(), false));
                    self.dialog = Some(d);
                } else {
                    self.act(Action::EndNow(keys, name));
                }
            }
            Action::EndTree(key, name) => {
                let keys = self.snap.as_ref().map(|s| actions::tree(key, &s.procs)).unwrap_or_else(|| vec![key]);
                self.dialog = Some(Dialog::confirm(
                    &format!("Do you want to end the process tree of {name}?"),
                    &format!("{} processes will be closed. You will lose data in them that has not been saved.", keys.len()),
                    "End process tree",
                    Action::EndNow(keys, name),
                ));
            }
            Action::EndNow(keys, name) => {
                let op = Op::End(keys.clone());
                self.each(&keys, op, &format!("{name} could not be ended."), actions::end);
            }
            Action::Suspend(keys, on) => {
                let op = Op::Suspend(keys.clone(), on);
                let (f, what): (fn(ProcKey) -> actions::Res, _) = if on { (actions::suspend, "suspended") } else { (actions::resume, "resumed") };
                self.each(&keys, op, &format!("The process could not be {what}."), f);
            }
            Action::Efficiency(keys, name, on) => {
                if on && self.set.ask_efficiency {
                    let mut d = Dialog::confirm(
                        &format!("Do you want to turn on Efficiency mode for {name}?"),
                        "Efficiency mode lowers the process priority and improves power use. It may make some processes unstable.",
                        "Turn on Efficiency mode",
                        Action::EfficiencyNow(keys, true),
                    );
                    d.check = Some(("Don't ask me again".into(), false));
                    self.dialog = Some(d);
                } else {
                    self.act(Action::EfficiencyNow(keys, on));
                }
            }
            Action::EfficiencyNow(keys, on) => {
                let op = Op::Efficiency(keys.clone(), on);
                self.each(&keys, op, "Efficiency mode could not be changed.", move |k| actions::set_efficiency(k, on));
            }
            Action::Priority(keys, class) => {
                let op = Op::Priority(keys.clone(), class);
                self.each(&keys, op, "The priority could not be changed.", move |k| actions::set_priority(k, class));
            }
            Action::AskAffinity(key, name) => match actions::affinity(key) {
                Ok((mask, system)) => {
                    self.dialog = Some(Dialog {
                        title: "Processor affinity".into(),
                        text: format!("Which processors are allowed to run \"{name}\"?"),
                        ok: "OK".into(),
                        cancel: Some("Cancel".into()),
                        kind: Kind::Affinity { key, mask, system },
                        check: None,
                    })
                }
                Err(_) => self.fail(&format!("The processor affinity of {name} cannot be read.")),
            },
            Action::Affinity(key, mask) => {
                self.each(&[key], Op::Affinity(key, mask), "The processor affinity could not be changed.", move |k| actions::set_affinity(k, mask));
            }
            Action::Dump(key, name) => self.dump(key, name),
            Action::Service(verb, name) => self.service(verb, name),
            Action::Startup(source, item, family, title, on) => {
                if !self.live_actions {
                    return;
                }
                let r = taskmgr_core::startup::set_enabled(source, &item, family.as_deref(), on);
                let msg = match r {
                    Ok(()) => Msg::Done { ok: None, error: None, retry: None, reload_startup: true },
                    Err(e) => Msg::Done {
                        ok: None,
                        error: Some(format!("{title} could not be {}.", if on { "enabled" } else { "disabled" })),
                        retry: actions::is_denied(&e).then_some(Op::Startup(source, item, on)),
                        reload_startup: false,
                    },
                };
                let _ = self.tx.send(msg);
            }
            Action::Elevated(op) => self.run_elevated(op),
            Action::Expand(row) => self.processes_pending.push(row),
            Action::ExpandAll(on) => self.processes.expand_all(self.snap.as_deref(), on),
            Action::GroupByType => {
                self.set.group_by_type = !self.set.group_by_type;
                self.changed();
            }
            Action::Column(t, key) => {
                let (cfg, cols) = self.table(t);
                cfg.toggle(cols, key);
                self.changed();
            }
            Action::ResetColumns(t) => {
                let (cfg, _) = self.table(t);
                cfg.shown = None;
                cfg.widths.clear();
                self.changed();
            }
            Action::PickColumns(t) => {
                self.dialog = Some(Dialog {
                    title: "Select columns".into(),
                    text: String::new(),
                    ok: "Done".into(),
                    cancel: None,
                    kind: Kind::Columns(t),
                    check: None,
                })
            }
            Action::ToDetails(pids) => {
                self.go(Page::Details);
                self.search.clear();
                self.details.pick(self.snap.as_deref(), &pids);
            }
            Action::ToServices(pid) => {
                self.go(Page::Services);
                self.search.clear();
                self.services.pick(self.snap.as_deref(), pid);
            }
            Action::AskSignOut(session, user) => {
                self.dialog = Some(Dialog::confirm(
                    &format!("Do you want to sign out {user}?"),
                    "Unsaved data of this user will be lost.",
                    "Sign out user",
                    Action::SignOut(session),
                ))
            }
            Action::SetSpeed(s) => {
                self.set.speed = s;
                self.cmds.push(Cmd::Interval(s.interval()));
                self.changed();
            }
            Action::SetLook(l) => {
                self.set.look = l;
                self.cmds.push(Cmd::Theme);
                self.changed();
            }
            Action::SetStart(p) => {
                self.set.start_page = p;
                self.changed();
            }
            Action::CpuGraph(g) => {
                self.set.cpu_graph = g;
                self.changed();
            }
            Action::KernelTimes => {
                self.set.show_kernel = !self.set.show_kernel;
                self.changed();
            }
            Action::HistoryRange(h) => self.app_history.hours = h,
            Action::Fahrenheit(on) => {
                self.set.fahrenheit = on;
                self.changed();
            }
            Action::ResetRanges => self.live.ranges.clear(),
            Action::GpuEngine(slot, name) => {
                self.performance.engines.insert(slot, name);
            }
            Action::AskClearHistory => {
                self.dialog = Some(Dialog::confirm(
                    "Delete usage history?",
                    "The recorded graphs and the totals of every app will be deleted.",
                    "Delete",
                    Action::ClearHistory,
                ))
            }
            Action::ClearHistory => {
                if let (Some(h), true) = (&self.history, self.live_actions) {
                    if let Ok(mut h) = h.write() {
                        h.clear();
                    }
                }
            }
            Action::ResetSettings => {
                let keep = (self.set.window, self.set.maximized);
                // Names given to sensors are the user's own work.
                let (names, checked) = (std::mem::take(&mut self.set.sensor_names), self.set.checked_at);
                self.set = Settings { window: keep.0, maximized: keep.1, sensor_names: names, checked_at: checked, ..Default::default() };
                self.cmds.push(Cmd::Mini);
                for t in ["processes", "history", "startup", "users", "details", "services"] {
                    *self.table(t).0 = Default::default();
                }
                self.cmds.push(Cmd::Theme);
                self.cmds.push(Cmd::OnTop);
                self.cmds.push(Cmd::Interval(self.set.speed.interval()));
                self.changed();
            }
            Action::CopyReport => {
                if let Some(s) = &self.snap {
                    crate::clipboard::set(&pages::performance::report(s, self.performance.selected(s), &self.set));
                    self.say("Copied to the clipboard", None);
                }
            }
            Action::CopyText(s) => crate::clipboard::set(&s),
            Action::Mini(on) => {
                self.set.mini.on = on;
                self.cmds.push(Cmd::Mini);
                self.changed();
            }
            Action::MiniRow(r) => {
                let rows = &mut self.set.mini.rows;
                match rows.iter().position(|x| *x == r) {
                    Some(i) => drop(rows.remove(i)),
                    None => rows.push(r),
                }
                self.cmds.push(Cmd::Mini);
                self.changed();
            }
            Action::MiniOpacity(v) => {
                self.set.mini.opacity = v.min(100);
                self.cmds.push(Cmd::Mini);
                self.changed();
            }
            Action::MiniThrough(on) => {
                self.set.mini.through = on;
                self.cmds.push(Cmd::Mini);
                self.changed();
            }
            Action::SetAlerts(a) => {
                self.set.alerts = a;
                self.changed();
            }
            Action::AskRename(key, own) => {
                let text = self.set.sensor_names.get(&key).cloned().unwrap_or_else(|| own.clone());
                self.dialog = Some(Dialog {
                    title: "Rename sensor".into(),
                    text: format!("The sensor calls itself \"{own}\". Leave the field empty to use that name again."),
                    ok: "Rename".into(),
                    cancel: Some("Cancel".into()),
                    kind: Kind::Rename { key, own, text },
                    check: None,
                });
            }
            Action::HideSensor(key) => {
                self.set.hidden_sensors.insert(key);
                self.changed();
            }
            Action::ShowSensors => {
                self.set.hidden_sensors.clear();
                self.changed();
            }
            other => {
                if self.live_actions {
                    self.outside(other);
                }
            }
        }
    }

    /// Actions that reach outside the app.
    fn outside(&mut self, a: Action) {
        match a {
            Action::RunTask => {
                // The box stays open until answered; its own thread keeps this window alive meanwhile.
                let h = self.hwnd.0 as isize;
                std::thread::spawn(move || unsafe {
                    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    actions::run_new_task(HWND(h as *mut _));
                });
            }
            Action::Reveal(p) => actions::open_file_location(&p),
            Action::SearchOnline(q) => actions::search_online(&q),
            Action::Properties(p) => {
                if actions::properties(self.hwnd, &p).is_err() {
                    self.fail("Windows could not show the file's properties.");
                }
            }
            Action::RestartExplorer(k) => {
                if actions::restart_explorer(k).is_err() {
                    self.fail("Windows Explorer could not be restarted.");
                }
            }
            Action::SwitchTo(h) => {
                actions::switch_to(h);
                if self.set.minimize_on_use {
                    self.cmds.push(Cmd::Minimize);
                }
            }
            Action::MinimizeWindow(h) => self.window_result(actions::minimize(h)),
            Action::MaximizeWindow(h) => self.window_result(actions::maximize(h)),
            Action::CloseWindow(h) => self.window_result(actions::close_window(h)),
            Action::OpenProgram(p, args) => actions::open(p, args),
            Action::Disconnect(s) => {
                if taskmgr_core::users::disconnect(s).is_err() {
                    self.fail("The user could not be disconnected.");
                }
            }
            Action::SignOut(s) => {
                if taskmgr_core::users::sign_out(s).is_err() {
                    self.fail("The user could not be signed out.");
                }
            }
            Action::Sensors(on) => self.run_elevated(Op::Sensors(on)),
            Action::StartSensors => {
                self.helper_since = Some(Instant::now());
                std::thread::spawn(elevate::start_sensors);
            }
            Action::ReplaceTaskManager(on) => self.run_elevated(Op::Replace(on)),
            Action::UpdateInstalled => self.run_elevated(Op::Update),
            Action::Autostart(on) => {
                if !elevate::set_autostart(on) {
                    self.fail("Windows did not accept the change.");
                }
                self.check_helper();
            }
            Action::CheckUpdates => self.ask_github(true),
            Action::InstallUpdate => self.install_update(),
            Action::OpenOriginal => {
                if !elevate::open_windows_task_manager() {
                    self.fail("The Windows Task Manager could not be opened.");
                }
            }
            Action::RestartElevated => {
                self.save_now();
                let (tx, wake, h, page) = (self.tx.clone(), self.wake.clone(), self.hwnd.0 as isize, self.page);
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::Restarted(elevate::restart_elevated(HWND(h as *mut _), page).is_ok()));
                    wake();
                });
            }
            _ => {}
        }
    }

    /// Whether an update installs itself. The version without setup is replaced by hand, and a copy with
    /// administrator rights must not pass them on to a downloaded file.
    pub fn can_install(&self) -> bool {
        self.helper.set_up && !self.elevated
    }

    fn install_update(&mut self) {
        let Update::Found(r) = self.update.clone() else { return };
        let Some(setup) = r.setup.clone().filter(|_| self.can_install()) else {
            actions::open(update::RELEASES, "");
            return;
        };
        self.say(&format!("Downloading version {}", r.version), None);
        self.update = Update::Installing(r);
        self.save_now();
        let (tx, wake, dir) = (self.tx.clone(), self.wake.clone(), self.dir.join("update"));
        std::thread::spawn(move || {
            let done = update::download(&setup, &dir).and_then(|f| elevate::run_setup(&f.path));
            let _ = tx.send(Msg::UpdateFailed(match done {
                // Setup ends this app, so it is only still here when something went wrong.
                Ok(()) => "The update is installed. Restart the app to use it.".into(),
                Err(e) => e.trim().to_string(),
            }));
            wake();
        });
    }

    fn window_result(&mut self, r: actions::Res) {
        match r {
            Err(e) if actions::is_denied(&e) => self.fail("This program runs with administrator rights. Restart Task Manager with them to control its window."),
            Err(_) => self.fail("The window is no longer open."),
            Ok(()) => {}
        }
    }

    pub fn go(&mut self, p: Page) {
        if self.page != p {
            self.page = p;
            if p == Page::Startup && self.live_actions {
                self.startup.load(&self.tx, &self.wake);
            }
            if p == Page::Settings && self.live_actions {
                self.check_helper();
            }
            self.changed();
        }
    }

    pub fn load_page(&mut self) {
        if self.live_actions {
            // Left behind by an update, which ended the app that downloaded it.
            let _ = std::fs::remove_dir_all(self.dir.join("update"));
        }
        if self.page == Page::Startup {
            self.startup.load(&self.tx, &self.wake);
        }
        self.check_helper();
    }

    pub fn sensors_missing(&self) -> Missing {
        match self.helper_since {
            None => Missing::Starting,
            Some(_) if !self.helper.sensors => Missing::Off,
            Some(t) if t.elapsed() < Duration::from_secs(8) => Missing::Starting,
            Some(_) => Missing::Stopped,
        }
    }

    pub fn check_helper(&self) {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Helper(elevate::status()));
            wake();
        });
    }

    /// Applies `f` to each process and offers elevation if Windows refuses.
    fn each(&mut self, keys: &[ProcKey], retry: Op, error: &str, f: impl Fn(ProcKey) -> actions::Res) {
        if !self.live_actions {
            return;
        }
        let me = std::process::id();
        let (mut denied, mut failed) = (false, false);
        // Its own process goes last, or the rest would never be reached.
        let mut order: Vec<ProcKey> = keys.to_vec();
        order.sort_by_key(|k| k.pid == me);
        for k in order {
            if let Err(e) = f(k) {
                if actions::is_denied(&e) {
                    denied = true;
                } else if !actions::is_gone(&e) {
                    failed = true;
                }
            }
        }
        if denied || failed {
            let _ = self.tx.send(Msg::Done { ok: None, error: Some(error.into()), retry: denied.then_some(retry), reload_startup: false });
        } else {
            self.cmds.push(Cmd::Refresh);
        }
    }

    fn dump(&mut self, key: ProcKey, name: String) {
        if !self.live_actions {
            return;
        }
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        let stem = name.trim_end_matches(".exe").replace(|c: char| !(c.is_alphanumeric() || " -_.()".contains(c)), "_");
        std::thread::spawn(move || {
            let dir = std::env::temp_dir();
            let path = (0..).map(|i| dir.join(if i == 0 { format!("{stem}.DMP") } else { format!("{stem} ({i}).DMP") })).find(|p| !p.exists()).unwrap_or_default();
            let _ = tx.send(match actions::dump(key, &path) {
                Ok(()) => Msg::Dumped(path),
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    Msg::Done {
                        ok: None,
                        error: Some(format!("The memory of {name} could not be saved.")),
                        retry: actions::is_denied(&e).then_some(Op::Dump(key, path)),
                        reload_startup: false,
                    }
                }
            });
            wake();
        });
        self.say("Saving a memory dump", None);
    }

    fn service(&mut self, verb: &'static str, name: String) {
        if !self.live_actions {
            return;
        }
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let r = match verb {
                "start" => taskmgr_core::services::start(&name).map_err(anyhow::Error::from),
                "stop" => taskmgr_core::services::stop(&name).map_err(anyhow::Error::from),
                _ => taskmgr_core::services::restart(&name),
            };
            let _ = tx.send(match r {
                Ok(()) => Msg::Done { ok: None, error: None, retry: None, reload_startup: false },
                Err(e) => {
                    let denied = e.downcast_ref::<windows::core::Error>().is_some_and(actions::is_denied);
                    let what = match verb {
                        "start" => "started",
                        "stop" => "stopped",
                        _ => "restarted",
                    };
                    Msg::Done { ok: None, error: Some(format!("The service {name} could not be {what}.")), retry: denied.then(|| Op::Service(verb.into(), name)), reload_startup: false }
                }
            });
            wake();
        });
    }

    fn run_elevated(&mut self, op: Op) {
        if !self.live_actions {
            return;
        }
        let (tx, wake, hwnd) = (self.tx.clone(), self.wake.clone(), self.hwnd.0 as isize);
        std::thread::spawn(move || {
            let startup = matches!(op, Op::Startup(..));
            let done = op.done_text();
            let r = elevate::run(HWND(hwnd as *mut _), &op);
            let _ = tx.send(Msg::Done { ok: r.is_ok().then_some(done).flatten(), error: r.err(), retry: None, reload_startup: startup });
            let _ = tx.send(Msg::Helper(elevate::status()));
            wake();
        });
    }

    // ------------------------------------------------------------- frame

    pub fn frame(&mut self, ui: &mut Ui) {
        let b = ui.c.bounds();
        self.shortcuts(ui);
        let nav_w = if self.set.nav_open && b.w > 760.0 { NAV_OPEN_W } else { RAIL_W };
        let nav_w = ui.ease(id("nav-width"), nav_w, 140.0).round();
        ui.c.set_opaque(false);
        self.title_bar(ui, b);
        self.rail(ui, rect(0.0, TITLE_H, nav_w, b.h - TITLE_H));

        // The page sits on its own sheet with one rounded corner.
        let sheet = rect(nav_w + 1.0, TITLE_H, b.w - nav_w - 1.0, b.h - TITLE_H);
        let grown = rect(sheet.x, sheet.y, sheet.w + 20.0, sheet.h + 20.0);
        ui.c.fill_round(grown, 8.0, ui.t.content);
        ui.c.set_opaque(true);
        ui.clip(sheet, |ui| {
            pages::show(self, ui, sheet);
            self.show_toast(ui, sheet);
        });
        if self.dialog.is_some() {
            ui.modal(|ui| self.show_dialog(ui, b));
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui) {
        if self.dialog.is_some() {
            return;
        }
        match ui.ev {
            Event::Key(Key::Letter('F')) if ui.mods.ctrl && self.searchable() => {
                ui.m.focus = SEARCH;
                ui.m.ring = true;
                ui.ev = Event::Paint;
            }
            Event::Key(Key::Letter('N')) if ui.mods.alt => {
                self.act(Action::RunTask);
                ui.ev = Event::Paint;
            }
            Event::Key(Key::F5) => self.cmds.push(Cmd::Refresh),
            Event::Key(Key::Letter('C')) if ui.mods.ctrl && self.page == Page::Performance && ui.m.focus != SEARCH => self.act(Action::CopyReport),
            Event::Key(Key::Tab) if ui.mods.ctrl => {
                let i = Page::NAV.iter().position(|p| *p == self.page).unwrap_or(0);
                let n = Page::NAV.len();
                self.act(Action::Go(Page::NAV[if ui.mods.shift { (i + n - 1) % n } else { (i + 1) % n }]));
                ui.m.focus = 0;
                ui.ev = Event::Paint;
            }
            Event::Key(Key::Letter(c @ '1'..='9')) if ui.mods.ctrl => {
                let i = c as usize - '1' as usize;
                self.act(Action::Go(Page::NAV.get(i).copied().unwrap_or(Page::Settings)));
                ui.ev = Event::Paint;
            }
            Event::Key(Key::Escape) if !self.search.is_empty() => {
                self.search.clear();
                ui.m.focus = 0;
            }
            _ => {}
        }
    }

    /// As in the original, pages without a list have no search box.
    fn searchable(&self) -> bool {
        !matches!(self.page, Page::Performance | Page::Settings)
    }

    fn title_bar(&mut self, ui: &mut Ui, b: Rect) {
        let t = ui.t;
        let fg = if self.focused { t.text } else { t.text3 };
        ui.icon(&crate::app::app_icon(), rect(19.0, 16.0, 16.0, 16.0), 1.0);
        if b.w > 420.0 {
            ui.c.text("Task Manager", rect(57.0, 16.0, 90.0, 20.0), CAPTION, fg, Align::Left);
        }

        let s = search_rect(b.w);
        if s.w > 60.0 && self.searchable() {
            let focus = ui.m.focus == SEARCH;
            ui.c.fill_round(s, 4.0, if focus { t.field_focus } else { t.control });
            if t.dark && !focus {
                // Windows draws this edge much fainter than that of other fields.
                let white = crate::gfx::rgb(0xFFFFFF);
                ui.c.stroke_round(s, 4.0, white.alpha(0.015), ui.c.hair());
                ui.c.hline(s.x + 3.0, s.y, s.w - 6.0, white.alpha(0.024));
            } else {
                ui.c.stroke_round(s, 4.0, t.card_edge, ui.c.hair());
            }
            if focus {
                ui.clip(rect(s.x, s.bottom() - 2.0, s.w, 2.0), |ui| ui.c.fill_round(rect(s.x, s.bottom() - 8.0, s.w, 8.0), 4.0, t.accent));
            }
            ui.c.glyph(icon::SEARCH, rect(s.x + 13.0, s.y, 16.0, s.h), 12.0, t.text2);
            let has = !self.search.is_empty();
            let field = rect(s.x + 47.0, s.y - 1.0, s.w - 47.0 - if has { 40.0 } else { 10.0 }, s.h);
            if !has {
                ui.c.text("Type a name, publisher, or PID to search", field, BODY, t.text2, Align::Left);
            }
            // The whole box starts the search, not only the text in it.
            let mut text = std::mem::take(&mut self.search);
            if ui.hit(sub(SEARCH, 1), s, Role::Pane, "").pressed {
                ui.m.focus = SEARCH;
            }
            ui.text_field(SEARCH, field, &mut text, "Search");
            if has && ui.icon_button(sub(SEARCH, 2), rect(s.right() - 36.0, s.y + 3.0, 32.0, 26.0), icon::CLEAR, 10.0, "Clear search") {
                text.clear();
            }
            self.search = text;
        }

        let glyphs = [icon::MINIMIZE, if self.maximized { icon::RESTORE } else { icon::MAXIMIZE }, icon::CLOSE];
        let names = ["Minimize", if self.maximized { "Restore" } else { "Maximize" }, "Close"];
        for i in 0..3 {
            let r = caption_rect(i, b.w);
            let cid = sub(id("caption"), i as u64);
            let resp = ui.hit(cid, r, Role::Button, names[i]);
            let h = ui.fade(cid, resp.hover, 80.0);
            let close = i == 2;
            ui.c.fill(r, if close { t.close_hover.alpha(h * if resp.held { 0.9 } else { 1.0 }) } else if resp.held { t.pressed } else { t.hover.alpha(h) });
            let c = if close && resp.hover { crate::gfx::rgb(0xFFFFFF) } else { fg };
            // The minimize line sits half a pixel off the others in Windows' own title bars.
            let off = if i == 0 { 1.0 } else { 0.0 };
            ui.c.glyph(glyphs[i], rect(r.x - 1.0 + off, r.y + off, r.w, 30.0), 10.0, c);
            ui.tip(cid, r, names[i]);
            if resp.click {
                self.cmds.push([Cmd::Minimize, Cmd::MaximizeRestore, Cmd::Close][i].clone());
            }
        }
    }

    fn rail(&mut self, ui: &mut Ui, r: Rect) {
        let open = r.w > RAIL_W + 40.0;
        let slot = |y: f32| rect(r.x + 5.0, y + 2.0, r.w - 9.0, 36.0);
        let menu = rect(r.x + 5.0, r.y + 6.0, 40.0, 36.0);
        if ui.menu_button(id("nav-toggle"), menu, if self.set.nav_open { "Close Navigation" } else { "Open Navigation" }) {
            self.set.nav_open = !self.set.nav_open;
            self.changed();
        }
        let mut go = None;
        let mut entry = |ui: &mut Ui, p: Page, y: f32| {
            let s = slot(y);
            let nid = sub(id("nav"), p as u64);
            let on = self.page == p;
            let resp = ui.hit_on(nid, s, Role::Tab, p.title(), on);
            let t = ui.t;
            let h = ui.fade(nid, resp.hover || on, 90.0);
            ui.c.fill_round(s, 4.0, if resp.held { t.pressed } else { t.hover.alpha(h * if on && resp.hover { 1.3 } else { 1.0 }) });
            // The gear is a drawing in the original, a little smaller than the font's.
            let size = if p == Page::Settings { 15.0 } else { 16.0 };
            ui.c.glyph(p.icon(), rect(s.x + 12.0, s.y, 16.0, s.h), size, if resp.held { t.text2 } else { t.text });
            if p == Page::Settings && matches!(self.update, Update::Found(_)) {
                ui.c.circle(s.x + 29.0, s.y + 10.0, 4.0, t.accent);
            }
            if open {
                ui.clip(s, |ui| ui.c.text(p.title(), s.from_left(44.0), BODY, t.text, Align::Left));
            } else {
                ui.tip(nid, s, p.title());
            }
            ui.ring(nid, s, 4.0);
            if resp.click {
                go = Some(p);
            }
        };
        let top = r.y + 44.0;
        for (i, p) in Page::NAV.iter().enumerate() {
            entry(ui, *p, top + i as f32 * 40.0);
        }
        let bottom = r.bottom() - 45.0;
        entry(ui, Page::Settings, bottom);

        // The accent mark slides to the current page.
        let target = match Page::NAV.iter().position(|p| *p == self.page) {
            Some(i) => top + i as f32 * 40.0,
            None => bottom,
        };
        let y = ui.ease(id("nav-mark"), target, 130.0);
        let stretch = ((target - y).abs() * 0.25).min(14.0);
        ui.c.fill_round(rect(r.x + 5.0, y + 12.0 - stretch / 2.0, 3.0, 16.0 + stretch), 1.5, ui.t.accent);
        if let Some(p) = go {
            self.act(Action::Go(p));
        }
    }

    /// Title, command buttons on the right, and the line below. Returns the button that was clicked
    /// and the position of the menu it may open.
    pub fn header(&mut self, ui: &mut Ui, sheet: Rect, title: &str, buttons: &[(char, &'static str, bool)]) -> Option<(usize, (f32, f32))> {
        let t = ui.t;
        let r = rect(sheet.x, sheet.y, sheet.w, HEADER_H - 1.0);
        let title_w = ui.c.text_width(title, BODY_SEMI) + 40.0;
        let run_w = ui.command_width("Run new task") + 5.0;
        let full: f32 = run_w + buttons.iter().map(|b| ui.command_width(b.1)).sum::<f32>();
        // On narrow windows the labels go first.
        let short = full + title_w > sheet.w - 6.0;
        let label = |s: &'static str| if short { "" } else { s };
        let width = |ui: &Ui, s: &'static str| ui.command_width(label(s));
        let total: f32 = width(ui, "Run new task") + 5.0 + buttons.iter().map(|b| width(ui, b.1)).sum::<f32>();
        let mut x = sheet.right() - 5.0 - total;
        ui.c.text(title, rect(r.x + 17.0, r.y, (x - r.x - 17.0).max(0.0), r.h), BODY_SEMI, t.text, Align::Left);
        let mut out = None;
        let w = width(ui, "Run new task");
        let rr = rect(x, r.y, w, r.h);
        if ui.command(id("run-task"), rr, icon::RUN, label("Run new task"), "Run new task", true) {
            self.act(Action::RunTask);
        }
        if short {
            ui.tip(id("run-task"), rr, "Run new task");
        }
        x += w + 1.0;
        if !buttons.is_empty() {
            ui.c.vline(x + 1.0, r.y + 9.0, r.h - 18.0, t.line);
        }
        x += 4.0;
        for (i, (g, l, on)) in buttons.iter().enumerate() {
            let w = width(ui, l);
            let br = rect(x, r.y, w, r.h);
            let bid = sub(id("command"), i as u64 + id(l));
            let name = if l.is_empty() { "More options" } else { l };
            if ui.command(bid, br, *g, label(l), name, *on) {
                out = Some((i, (br.x, br.bottom() - 4.0)));
            }
            if short || l.is_empty() {
                ui.tip(bid, br, name);
            }
            x += w;
        }
        ui.c.hline(sheet.x, r.bottom(), sheet.w, t.line);
        out
    }

    fn show_toast(&mut self, ui: &mut Ui, sheet: Rect) {
        let Some(toast) = &self.toast else { return };
        let t = ui.t;
        let action = toast.action.clone();
        let aw = action.as_ref().map(|a| ui.c.text_width(&a.0, BODY) + 44.0).unwrap_or(0.0);
        let w = (ui.c.text_width(&toast.text, BODY) + 60.0 + aw).min(sheet.w - 40.0);
        let r = rect(sheet.cx() - w / 2.0, sheet.bottom() - 64.0, w, 44.0);
        ui.hit(id("toast"), r, Role::Pane, "");
        ui.c.fill_round(rect(r.x, r.y + 2.0, r.w, r.h), 6.0, crate::gfx::rgb(0).alpha(0.25));
        ui.c.fill_round(r, 6.0, t.menu);
        ui.c.stroke_round(r, 6.0, t.menu_edge, ui.c.hair());
        let (g, c) = if toast.error { (icon::WARNING, t.critical) } else { (icon::CHECK, t.good) };
        ui.c.glyph(g, rect(r.x + 14.0, r.y, 16.0, r.h), 16.0, c);
        ui.c.text(&toast.text, rect(r.x + 42.0, r.y, w - 54.0 - aw, r.h), BODY, t.text, Align::Left);
        if let Some((label, a)) = action {
            if ui.button(id("toast-action"), rect(r.right() - aw + 4.0, r.y + 7.0, aw - 12.0, 30.0), &label, false, true) {
                self.toast = None;
                self.act(a);
            }
        }
    }

    fn show_dialog(&mut self, ui: &mut Ui, b: Rect) {
        let Some(mut d) = self.dialog.take() else { return };
        let t = ui.t;
        ui.c.set_opaque(false);
        ui.hit(id("smoke"), b, Role::Pane, "");
        ui.c.fill(b, t.smoke);
        let logical = |m: usize| (0..64usize).filter(|i| m & (1 << i) != 0).collect::<Vec<_>>();
        let w = match d.kind {
            Kind::Affinity { .. } => 520.0,
            _ => 448.0f32,
        }
        .min(b.w - 40.0);
        let inner = w - 48.0;
        let title_h = ui.c.paragraph(&d.title, rect(0.0, 0.0, inner, 0.0), SUBTITLE, t.text.alpha(0.0));
        let text_h = if d.text.is_empty() { 0.0 } else { ui.c.paragraph(&d.text, rect(0.0, 0.0, inner, 0.0), BODY, t.text.alpha(0.0)) + 12.0 };
        let extra = match &d.kind {
            Kind::Affinity { system, .. } => 40.0 + (logical(*system).len() as f32 / 4.0).ceil() * 32.0 + 8.0,
            Kind::Columns(_) => (b.h - 300.0).clamp(160.0, 420.0),
            Kind::Rename { .. } => 44.0,
            _ => 0.0,
        };
        let check_h = if d.check.is_some() { 40.0 } else { 0.0 };
        let h = 24.0 + title_h + text_h + extra + check_h + 24.0 + 80.0;
        let r = rect((b.cx() - w / 2.0).round(), (b.cy() - h / 2.0).round().max(8.0), w, h);
        ui.c.fill_round(rect(r.x - 1.0, r.y + 6.0, r.w + 2.0, r.h), 10.0, crate::gfx::rgb(0).alpha(0.22));
        ui.c.fill_round(r, 8.0, t.dialog_footer);
        ui.clip(rect(r.x, r.y, r.w, r.h - 80.0), |ui| ui.c.fill_round(rect(r.x, r.y, r.w, r.h), 8.0, t.dialog));
        ui.c.hline(r.x, r.bottom() - 80.0, r.w, t.card_edge);
        ui.c.stroke_round(r, 8.0, t.menu_edge, ui.c.hair());
        ui.c.set_opaque(true);

        let x = r.x + 24.0;
        let mut y = r.y + 24.0;
        ui.c.paragraph(&d.title, rect(x, y, inner, title_h), SUBTITLE, t.text);
        y += title_h;
        if text_h > 0.0 {
            y += 12.0;
            ui.c.paragraph(&d.text, rect(x, y, inner, text_h), BODY, t.text);
            y += text_h - 12.0;
        }
        match &mut d.kind {
            Kind::Affinity { mask, system, .. } => {
                y += 12.0;
                let cpus = logical(*system);
                let mut all = *mask & *system == *system;
                if ui.checkbox(id("cpu-all"), rect(x, y, 200.0, 28.0), "<All Processors>", &mut all) {
                    *mask = if all { *system } else { 0 };
                }
                y += 32.0;
                let cw = inner / 4.0;
                for (i, cpu) in cpus.iter().enumerate() {
                    let c = rect(x + (i % 4) as f32 * cw, y + (i / 4) as f32 * 32.0, cw - 8.0, 28.0);
                    let mut on = *mask & (1 << cpu) != 0;
                    if ui.checkbox(sub(id("cpu"), *cpu as u64), c, &format!("CPU {cpu}"), &mut on) {
                        *mask ^= 1 << cpu;
                    }
                }
                y += (cpus.len() as f32 / 4.0).ceil() * 32.0 + 4.0;
            }
            Kind::Columns(name) => {
                let name: &'static str = name;
                let (cfg, cols) = self.table(name);
                let mut cfg2 = cfg.clone();
                let area = rect(x, y + 12.0, inner + 12.0, extra - 12.0);
                let sid = id("columns");
                let off = ui.scroll(sid, area, (cols.len() - 1) as f32 * 32.0);
                let mut hit = false;
                ui.clip(area, |ui| {
                    for (i, c) in cols[1..].iter().enumerate() {
                        let r = rect(x, area.y + i as f32 * 32.0 - off, inner - 10.0, 30.0);
                        if ui.visible(r) {
                            let mut on = cfg2.is_shown(cols, c.key);
                            if ui.checkbox(sub(sid, i as u64 + 10), r, c.title, &mut on) {
                                cfg2.toggle(cols, c.key);
                                hit = true;
                            }
                        }
                    }
                });
                ui.vbar(sid, area);
                if hit {
                    *self.table(name).0 = cfg2;
                    self.changed();
                }
                y += extra;
            }
            Kind::Rename { text, .. } => {
                let fid = id("rename");
                let field = rect(x, y + 12.0, inner, 32.0);
                // Whatever had the focus on the page behind gives it to the name.
                if ![fid, id("dialog-ok"), id("dialog-cancel")].contains(&ui.m.focus) {
                    ui.m.focus = fid;
                }
                let on = ui.m.focus == fid;
                ui.c.fill_round(field, 4.0, if on { t.field_focus } else { t.control });
                ui.c.stroke_round(field, 4.0, t.control_edge, ui.c.hair());
                if on {
                    ui.c.hline(field.x + 2.0, field.bottom() - 2.0, field.w - 4.0, t.accent);
                }
                ui.text_field(fid, rect(field.x + 11.0, field.y, field.w - 22.0, field.h), text, "Name");
                y += extra;
            }
            _ => {}
        }
        if let Some((label, on)) = &mut d.check {
            ui.checkbox(id("dialog-check"), rect(x, y + 12.0, inner, 28.0), label, on);
        }

        // A system process needs the box ticked before it can be ended.
        let must_tick = matches!(&d.kind, Kind::Confirm(Action::EndNow(..))) && d.check.as_ref().is_some_and(|c| !c.1);
        let none_left = matches!(&d.kind, Kind::Affinity { mask: 0, .. });
        let ready = !must_tick && !none_left;
        let by = r.bottom() - 56.0;
        let two = d.cancel.is_some();
        let bw = (inner - 8.0) / 2.0;
        let ok_r = if two { rect(x, by, bw, 32.0) } else { rect(x + bw + 8.0, by, bw, 32.0) };
        let mut ok = ui.button(id("dialog-ok"), ok_r, &d.ok, true, ready);
        let mut cancel = d.cancel.as_ref().is_some_and(|c| ui.button(id("dialog-cancel"), rect(x + bw + 8.0, by, bw, 32.0), c, false, true));
        match ui.ev {
            Event::Key(Key::Escape) => cancel = true,
            Event::Key(Key::Enter) if (ui.m.focus == 0 || ui.m.focus == id("rename")) && ready => ok = true,
            _ => {}
        }
        if ok {
            if let (Some((_, true)), Kind::Confirm(Action::EfficiencyNow(..))) = (&d.check, &d.kind) {
                self.set.ask_efficiency = false;
                self.changed();
            }
            match d.kind {
                Kind::Confirm(a) => self.act(a),
                Kind::Affinity { key, mask, .. } => self.act(Action::Affinity(key, mask)),
                Kind::Rename { key, own, text } => {
                    let name: String = text.trim().chars().take(60).collect();
                    if name.is_empty() || name == own {
                        self.set.sensor_names.remove(&key);
                    } else {
                        self.set.sensor_names.insert(key, name);
                    }
                    self.changed();
                }
                _ => {}
            }
        } else if !cancel {
            self.dialog = Some(d);
        }
    }
}

/// The real Task Manager's icon, read from the user's own Windows.
pub fn app_icon() -> crate::icons::Icon {
    use std::sync::OnceLock;
    static P: OnceLock<Arc<str>> = OnceLock::new();
    crate::icons::Icon::File(P.get_or_init(|| Arc::from(format!("{}\\Taskmgr.exe", taskmgr_core::util::system_dir()))).clone())
}

/// Whether any of `fields` contains the search text.
pub fn matches(search: &str, fields: &[&str]) -> bool {
    let s = search.trim().to_lowercase();
    s.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_box_matches_the_original_position() {
        // Measured from Task Manager at two window widths.
        let a = search_rect(1315.0);
        assert!((a.x - 420.0).abs() < 1.5 && (a.right() - 863.0).abs() < 1.5, "{a:?}");
        let b = search_rect(1042.0);
        assert!((b.x - 329.6).abs() < 2.0 && (b.right() - 681.6).abs() < 2.0, "{b:?}");
        assert!(search_rect(500.0).right() < 500.0 - 3.0 * CAPTION_W);
    }

    #[test]
    fn search_ignores_case_and_outer_spaces() {
        assert!(matches(" CHROME ", &["Google Chrome", ""]));
        assert!(!matches("edge", &["Google Chrome"]));
        assert!(matches("", &[]));
    }

    #[test]
    fn pages_have_names_for_the_command_line() {
        assert_eq!(Page::from_name("performance"), Some(Page::Performance));
        assert_eq!(Page::from_name("nope"), None);
    }
}
