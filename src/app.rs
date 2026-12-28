//! Tray icon, the main window and the restore/auto-save state machine.
//!
//! A hidden top-level Win32 window owns the tray icon, the timer, display-change broadcasts,
//! child-process results, second-launch and update messages. The visible window is Slint
//! (`ui/main.slint`), which also runs the message loop.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{LoadIconMetric, LIM_SMALL};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::child::{Job, Runner, WM_CHILD_DONE};
use crate::display::{self, Display};
use crate::engine::{Fail, Outcome};
use crate::i18n::{is_zh, q, tr};
use crate::profiles::{self, Rule, Scope, Settings};
use crate::release::{self, Release};
use crate::trf;
use crate::util::{log, Wide};

mod ui {
    slint::include_modules!();
}
use ui::{ActionItem, MainWindow, MenuEntry, MonitorTile, SetupRow, Theme, T};

pub const CLASS: PCWSTR = w!("IconHarborMain");
const WM_TRAY: u32 = WM_APP + 1;
pub const WM_SHOW_MAIN: u32 = WM_APP + 3;
/// Sent by a newer copy that is about to replace this one.
pub const WM_EXIT_FOR_UPDATE: u32 = WM_APP + 4;
/// A release check or download finished on its worker thread.
const WM_RELEASE: u32 = WM_APP + 5;
const TIMER_TICK: usize = 1;

// Tray menu ids.
const M_OPEN: usize = 1;
const M_RESTORE: usize = 2;
const M_PAUSE_HOUR: usize = 3;
const M_PAUSE: usize = 4;
const M_RESUME: usize = 5;
const M_EXIT: usize = 6;
const M_UPDATE: usize = 7;

// Window "···" menu ids.
const W_FOLDER: i32 = 1;
const W_LOG: i32 = 2;
const W_PREINSTALL: i32 = 3;
const W_PAUSE_HOUR: i32 = 4;
const W_PAUSE: i32 = 5;
const W_RESUME: i32 = 6;
const W_ABOUT: i32 = 7;
const W_EXIT: i32 = 8;
const W_CHECK: i32 = 9;
const W_AUTO_CHECK: i32 = 10;

// Tones shared with the Slint file.
const NEUTRAL: i32 = 0;
const SUCCESS: i32 = 1;
const WARNING: i32 = 2;
const DANGER: i32 = 3;
const INFO: i32 = 4;

// Action button kinds.
/// How long a success note ("Saved", "Restored") replaces the usual status pill.
const FLASH: Duration = Duration::from_secs(4);

const PRIMARY: i32 = 0;
const SECONDARY: i32 = 1;

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Restore,
    Overwrite,
    UndoRestore,
    SaveNew,
    Adopt(i32),
    Ignore,
    Unignore,
    ArrangeOff,
    Recheck,
    Resume,
    Retry,
}

#[derive(Clone, Debug, PartialEq)]
enum Issue {
    Arrange,
    Grid,
    ManyMoved,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pause {
    Off,
    Until(Instant, SystemTime),
    Forever,
}

/// Everything that resets when the screens change.
struct Visit {
    matched: Option<i32>,
    since: Instant,
    tries: u32,
    watching: bool,
    held: bool,
    issue: Option<Issue>,
    notified: bool,
    warned: bool,
    restored: usize,
    /// The user clicked Restore; report the result even when nothing moved.
    asked: bool,
    /// The last requested restore found every icon already in place.
    in_place: bool,
    undo: bool,
    just_saved: bool,
    stable: Option<(u64, u32)>,
    next_sample: Instant,
    probed: Option<Instant>,
}

impl Visit {
    fn new(matched: Option<i32>) -> Self {
        let now = Instant::now();
        Visit {
            matched,
            since: now,
            tries: 0,
            watching: false,
            held: false,
            issue: None,
            notified: false,
            warned: false,
            restored: 0,
            asked: false,
            in_place: false,
            undo: false,
            just_saved: false,
            stable: None,
            next_sample: now,
            probed: None,
        }
    }
}

/// What the status card shows.
struct View {
    title: String,
    detail: String,
    pill: Option<(String, i32)>,
    /// Tone of the monitor tiles: neutral, warning or danger.
    stage: i32,
    /// (field label, suggested name) when the card asks for a name.
    name: Option<(String, String)>,
    actions: Vec<(String, Action, i32)>,
    similar: Option<i32>,
}

impl View {
    fn simple(title: String, detail: String, pill: Option<(String, i32)>) -> Self {
        View { title, detail, pill, stage: NEUTRAL, name: None, actions: Vec::new(), similar: None }
    }
}

/// What the in-window dialog does when confirmed.
enum Pending {
    Job(Job),
    Delete(i32),
    Startup,
    /// Open a release page in the browser.
    OpenPage(String),
    Nothing,
}

/// Results sent back from the release worker thread.
enum ReleaseMsg {
    Checked(bool, Result<Option<Release>, String>),
    Downloaded(Result<PathBuf, String>),
}

/// Online update state: what was found and what is running.
struct Updates {
    tx: Sender<ReleaseMsg>,
    rx: Receiver<ReleaseMsg>,
    found: Option<Release>,
    /// `Some(manual)` while a check runs.
    checking: Option<bool>,
    downloading: bool,
    /// When the downloaded copy was started; it stops this process once it takes over.
    installing: Option<Instant>,
    next_check: Instant,
    announced: Option<crate::update::Version>,
    key: String,
}

enum Plan {
    None,
    Start(Job),
    Confirm { title: String, text: String, ok: String, job: Job },
    Message(String),
}

struct App {
    hwnd: HWND,
    ui: MainWindow,
    runner: Runner,
    busy: Option<Job>,
    rules: Vec<Rule>,
    settings: Settings,
    disp: Display,
    key: String,
    visit: Visit,
    pause: Pause,
    taskbar_created: u32,
    actions: Vec<Action>,
    view_key: String,
    rows_key: String,
    rows: Rc<VecModel<SetupRow>>,
    menu_key: String,
    selected: Option<i32>,
    scope_choices: Vec<Scope>,
    pending: Option<Pending>,
    tip: String,
    icon_small: HICON,
    load_error: Option<String>,
    placed: bool,
    updates: Updates,
    /// A short success note for the status pill ("Saved", "Restored") and when it was set.
    flash: Option<(String, Instant)>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

/// A plain system message box. Only used before the window exists.
pub fn message(hwnd: HWND, text: &str) {
    unsafe {
        let t = Wide::new(text);
        MessageBoxW(Some(hwnd), t.pcwstr(), w!("IconHarbor"), MB_OK | MB_ICONINFORMATION);
    }
}

fn ago(t: SystemTime) -> String {
    let s = SystemTime::now().duration_since(t).unwrap_or_default().as_secs();
    match s {
        0..=59 => tr("just now", "刚刚").to_string(),
        60..=3599 => trf!("{} min ago", "{} 分钟前", s / 60),
        3600..=86399 => trf!("{} h ago", "{} 小时前", s / 3600),
        _ => trf!("{} days ago", "{} 天前", s / 86400),
    }
}

fn clock(t: SystemTime) -> String {
    // Local HH:MM for "paused until".
    let delta = t.duration_since(SystemTime::now()).unwrap_or_default();
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let mins = now.wHour as u64 * 60 + now.wMinute as u64 + (delta.as_secs() + 59) / 60;
    format!("{:02}:{:02}", (mins / 60) % 24, mins % 60)
}

fn saved_time(r: &Rule) -> Option<SystemTime> {
    std::fs::metadata(r.snapshot_path()).and_then(|m| m.modified()).ok()
}

fn fail_text(f: Option<Fail>, detail: &str) -> String {
    match f {
        Some(Fail::Display) => tr("The screens changed while working. Try again in a moment.", "操作时屏幕变了，请稍后再试。").into(),
        Some(Fail::Arrange) => tr(
            "Turn off “Auto arrange icons” first: right-click the desktop → View → uncheck “Auto arrange icons”.",
            "请先关闭“自动排列图标”：右键桌面 → 查看 → 取消勾选“自动排列图标”。",
        )
        .into(),
        Some(Fail::Grid) => tr(
            "The saved positions don't fit these screens (resolution, scaling or icon size changed).",
            "保存的位置和当前屏幕对不上（分辨率、缩放或图标大小变了）。",
        )
        .into(),
        Some(Fail::Layout) => tr("Desktop icons changed while working, or none of them matched.", "操作时桌面图标变了，或者没有对得上的图标。").into(),
        Some(Fail::Mismatch) => trf!("Some icons did not move into place ({}).", "有些图标没有移动到位（{}）。", detail),
        Some(Fail::Explorer) => tr(
            "Could not reach Explorer. If it just restarted, try again in a moment.",
            "无法连接资源管理器。如果它刚重启过，请稍后再试。",
        )
        .into(),
        Some(Fail::Undo) => tr("There is nothing to undo, or the screens changed since.", "没有可以撤销的操作，或者屏幕已经变了。").into(),
        Some(Fail::Timeout) => tr("Explorer did not respond in time.", "资源管理器没有及时响应。").into(),
        _ => trf!("Something went wrong: {}", "出错了：{}", detail),
    }
}

fn scope_label(s: Scope) -> &'static str {
    match s {
        Scope::Exact => tr("Exactly these screens", "精确匹配这套屏幕"),
        Scope::Monitors => tr("Same monitors, any resolution", "同样的显示器，任意分辨率和位置"),
        Scope::Count => tr("Any setup with this many screens", "任意同样数量的屏幕"),
    }
}

/// Compact label for the list row.
fn scope_short(s: Scope) -> &'static str {
    match s {
        Scope::Exact => tr("Exact match", "精确匹配"),
        Scope::Monitors => tr("Same monitors", "同样的显示器"),
        Scope::Count => tr("Same screen count", "同样的屏幕数"),
    }
}

fn ss(s: &str) -> SharedString {
    SharedString::from(s)
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

/// Monitor tiles normalised to the bounding box, plus its aspect ratio and a spoken summary.
fn tiles(d: &Display) -> (Vec<MonitorTile>, f32, String) {
    if d.monitors.is_empty() {
        return (Vec::new(), 1.6, String::new());
    }
    let minx = d.monitors.iter().map(|m| m.bounds.x).min().unwrap();
    let miny = d.monitors.iter().map(|m| m.bounds.y).min().unwrap();
    let maxx = d.monitors.iter().map(|m| m.bounds.x + m.bounds.w).max().unwrap();
    let maxy = d.monitors.iter().map(|m| m.bounds.y + m.bounds.h).max().unwrap();
    let (bw, bh) = ((maxx - minx).max(1) as f32, (maxy - miny).max(1) as f32);
    let mut spoken = Vec::new();
    let list = d
        .monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let (b, wk) = (&m.bounds, &m.work);
            let taskbar = if wk.h < b.h {
                if wk.y > b.y { 2 } else { 1 }
            } else if wk.w < b.w {
                if wk.x > b.x { 3 } else { 4 }
            } else {
                0
            };
            let scale = if m.dpi != 96 { format!("{}%", m.dpi * 100 / 96) } else { String::new() };
            let res = format!("{}×{}", b.w, b.h);
            let mut say = trf!("Screen {}: {}", "第 {} 块屏幕：{}", i + 1, res);
            if !scale.is_empty() {
                say.push_str(&format!(", {scale}"));
            }
            if m.primary {
                say.push_str(&format!(", {}", tr("main display", "主显示器")));
            }
            spoken.push(say);
            MonitorTile {
                x: (b.x - minx) as f32 / bw,
                y: (b.y - miny) as f32 / bh,
                w: b.w as f32 / bw,
                h: b.h as f32 / bh,
                index: i as i32 + 1,
                res: ss(&res),
                scale: ss(&scale),
                primary: m.primary,
                taskbar,
            }
        })
        .collect();
    (list, bw / bh, spoken.join("; "))
}

/// Windows accent colours from the registry: (for light theme, for dark theme).
fn accent_colors() -> (slint::Color, slint::Color) {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
    let mut buf = [0u8; 32];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut len),
        )
        .is_ok()
    };
    if !ok || len < 32 {
        return (slint::Color::from_rgb_u8(0x00, 0x5f, 0xb8), slint::Color::from_rgb_u8(0x60, 0xcd, 0xff));
    }
    // Entries: Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, (unused). Windows 11 uses
    // Dark1 for accent buttons in light theme and Light2 in dark theme.
    let at = |i: usize| slint::Color::from_rgb_u8(buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2]);
    (at(4), at(1))
}

/// Let the tray menu follow the Windows dark mode (uxtheme ordinals 135/136, best effort).
fn allow_dark_menus() {
    use windows::core::PCSTR;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let Ok(lib) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(lib, PCSTR(135 as *const u8)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(1); // AllowDark
        }
        if let Some(f) = GetProcAddress(lib, PCSTR(136 as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

impl App {
    fn rule(&self, id: i32) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    fn matched(&self) -> Option<&Rule> {
        self.visit.matched.and_then(|id| self.rule(id))
    }

    fn visible(&self) -> bool {
        self.ui.window().is_visible()
    }

    fn paused(&self) -> bool {
        self.pause != Pause::Off
    }

    fn reload_rules(&mut self) {
        match profiles::load_rules() {
            Ok(r) => {
                self.rules = r;
                self.load_error = None;
            }
            Err(e) => {
                log(&e);
                self.load_error = Some(e);
            }
        }
    }

    fn save_rules(&mut self) -> bool {
        match profiles::save_rules(&self.rules) {
            Ok(()) => true,
            Err(e) => {
                log(&e);
                false
            }
        }
    }

    fn start(&mut self, job: Job) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(job.clone());
        self.runner.start(job, self.hwnd);
        self.refresh();
    }

    fn ignored(&self) -> bool {
        self.settings.ignored.contains(&self.disp.key())
    }

    /// Every second: watch the screens and drive restore and auto-save.
    fn tick(&mut self) {
        if let Pause::Until(t, _) = self.pause {
            if Instant::now() >= t {
                self.pause = Pause::Off;
                self.key.clear();
            }
        }
        self.disp = Display::read();
        let matched = profiles::find_match(&self.rules, &self.disp).map(|r| r.id);
        let key = self.visit_key(matched);
        if key != self.key {
            self.key = key;
            self.visit = Visit::new(matched);
            log(&format!("Change {}|{}", matched.unwrap_or(-1), self.disp.topology()));
        }
        self.drive();
        self.schedule_check();
        self.refresh();
    }

    fn visit_key(&self, matched: Option<i32>) -> String {
        format!(
            "{}|{:?}|{}|{}|{:?}",
            self.disp.key(),
            matched,
            self.disp.active,
            self.disp.client,
            self.disp.monitors.iter().map(|m| m.dpi).collect::<Vec<_>>()
        )
    }

    fn drive(&mut self) {
        if self.paused() || self.busy.is_some() || !self.disp.supported() {
            return;
        }
        let now = Instant::now();
        let stable = self.visit.since.elapsed();
        let Some(rule) = self.matched().cloned() else {
            // Unregistered: never touch icons. Check auto arrange for the save flow, and tell the
            // user once per visit when the setup has been stable for a while.
            if self.visible() && stable > Duration::from_secs(2) && self.needs_probe(now) {
                self.visit.probed = Some(now);
                self.start(Job::Probe);
                return;
            }
            if stable > Duration::from_secs(30) && !self.visit.notified && !self.ignored() && !self.visible() {
                self.visit.notified = true;
                let similar = profiles::find_similar(&self.rules, &self.disp).map(|r| r.name.clone());
                let text = match similar {
                    Some(n) => trf!(
                        "These screens look like {}. Icons were not moved. Click to choose what to do.",
                        "这套屏幕和{}很像。图标没有被移动，点这里选择怎么处理。",
                        q(&n)
                    ),
                    None => trf!(
                        "{}. Icons were not moved. Click to save this setup.",
                        "{}。图标没有被移动，点这里保存这套屏幕。",
                        self.disp.describe()
                    ),
                };
                self.balloon(tr("New screen setup", "检测到新的屏幕组合"), &text);
            }
            return;
        };
        if self.visit.held {
            return;
        }
        match self.visit.issue {
            Some(Issue::Arrange) => {
                if self.needs_probe(now) {
                    self.visit.probed = Some(now);
                    self.start(Job::Probe);
                }
                return;
            }
            Some(Issue::Grid) | Some(Issue::Failed(_)) => return,
            _ => {}
        }
        if self.visit.watching {
            if now >= self.visit.next_sample {
                self.visit.next_sample = now + Duration::from_secs(6);
                let commit = self.visit.stable.filter(|s| s.1 >= 2).map(|s| s.0);
                self.start(Job::Sample(rule.id, commit));
            }
            return;
        }
        let settle = rule.settle_seconds.clamp(2, 300) as u64;
        if self.visit.tries < 3 && stable >= Duration::from_secs(settle * (self.visit.tries as u64 + 1)) {
            self.visit.tries += 1;
            self.start(Job::Apply(rule.id));
        }
    }

    fn needs_probe(&self, now: Instant) -> bool {
        self.visit.probed.map_or(true, |t| now.duration_since(t) > Duration::from_secs(5))
    }

    /// A child finished. Returns text to show the user, if any.
    fn finished(&mut self, job: Job, o: Outcome) -> Option<String> {
        self.busy = None;
        let manual = job.manual();
        let mut note = None;
        if !o.ok && o.fail == Some(Fail::Arrange) {
            self.visit.issue = Some(Issue::Arrange);
        }
        match job {
            Job::Apply(_) => {
                let asked = std::mem::take(&mut self.visit.asked);
                if o.ok {
                    self.visit.watching = true;
                    self.visit.issue = None;
                    self.visit.restored = o.moved;
                    self.visit.in_place = asked && o.moved == 0;
                    if asked {
                        let note = if o.moved > 0 { tr("Restored", "已恢复") } else { tr("Already in place", "已在原位") };
                        self.flash = Some((note.into(), Instant::now()));
                    }
                    self.visit.undo = o.moved > 0;
                    self.visit.next_sample = Instant::now() + Duration::from_secs(6);
                    if o.moved > 0 {
                        log(&format!("Restored {} icons", o.moved));
                    }
                } else {
                    match o.fail {
                        Some(Fail::Arrange) => self.warn_once(tr("“Auto arrange icons” is on, so icons were not restored. Click for details.", "“自动排列图标”已开启，图标没有被恢复。点这里查看。")),
                        Some(Fail::Grid) => {
                            self.visit.issue = Some(Issue::Grid);
                            let n = self.matched().map(|r| r.name.clone()).unwrap_or_default();
                            self.warn_once(&trf!(
                                "The saved positions for {} don't fit these screens. Icons were not moved.",
                                "{}保存的位置和当前屏幕对不上，图标没有被移动。",
                                q(&n)
                            ));
                        }
                        Some(Fail::Display) => {}
                        f if self.visit.tries >= 3 => {
                            let text = fail_text(f, &o.detail);
                            self.visit.issue = Some(Issue::Failed(text.clone()));
                            self.warn_once(&text);
                        }
                        _ => {}
                    }
                }
            }
            Job::Sample(..) => {
                if let Some(s) = o.sample {
                    match s.kind.as_str() {
                        "saved" => {
                            self.visit.stable = None;
                            self.visit.warned = false;
                            self.visit.undo = false;
                            if self.visit.issue == Some(Issue::ManyMoved) {
                                self.visit.issue = None;
                            }
                        }
                        "changed" => {
                            self.visit.stable = match self.visit.stable {
                                Some((h, n)) if h == s.hash => Some((h, n + 1)),
                                _ => Some((s.hash, 1)),
                            };
                        }
                        "unsafe" => {
                            self.visit.stable = None;
                            if !self.visit.warned {
                                self.visit.issue = Some(Issue::ManyMoved);
                                self.warn_once(tr(
                                    "Many icons moved at once, so this was not saved. Click to restore or keep it.",
                                    "很多图标同时移动了，这次变化没有被保存。点这里选择恢复还是保留。",
                                ));
                            }
                        }
                        "same" => {
                            self.visit.stable = None;
                            self.visit.warned = false;
                            if self.visit.issue == Some(Issue::ManyMoved) {
                                self.visit.issue = None;
                            }
                        }
                        _ => self.visit.stable = None,
                    }
                }
            }
            Job::Save(_) | Job::Register(_) | Job::Adopt(_) => {
                if o.ok {
                    self.reload_rules();
                    let matched = profiles::find_match(&self.rules, &self.disp).map(|r| r.id);
                    // Re-key the visit so restore isn't attempted on positions just saved.
                    self.key = self.visit_key(matched);
                    self.visit = Visit::new(matched);
                    self.visit.watching = true;
                    self.visit.just_saved = true;
                    self.visit.next_sample = Instant::now() + Duration::from_secs(6);
                    self.flash = Some((tr("Saved", "已保存").into(), Instant::now()));
                } else if o.fail != Some(Fail::Arrange) {
                    note = Some(fail_text(o.fail, &o.detail));
                }
            }
            Job::Revert(_) | Job::PreInstall(_) => {
                if o.ok {
                    self.visit.held = true;
                    self.visit.undo = false;
                    self.visit.watching = false;
                } else {
                    note = Some(fail_text(o.fail, &o.detail));
                }
            }
            Job::Probe => {
                if let Some(off) = o.arrange_off {
                    if !off {
                        self.visit.issue = Some(Issue::Arrange);
                    } else if self.visit.issue == Some(Issue::Arrange) {
                        self.visit.issue = None;
                        self.visit.tries = 0;
                        self.visit.since = Instant::now() - Duration::from_secs(60);
                    }
                }
            }
            Job::ArrangeOff => {
                if o.ok {
                    self.visit.issue = None;
                    self.visit.tries = 0;
                    self.visit.since = Instant::now() - Duration::from_secs(60);
                } else {
                    note = Some(fail_text(Some(Fail::Arrange), ""));
                }
            }
        }
        self.refresh();
        if manual {
            note
        } else {
            None
        }
    }

    fn warn_once(&mut self, text: &str) {
        if self.visit.warned {
            return;
        }
        self.visit.warned = true;
        if !self.visible() {
            self.balloon("IconHarbor", text);
        }
    }

    /// Short suggested name: "Dual screens", "Remote Desktop", with a number if taken.
    fn default_name(&self) -> String {
        let d = &self.disp;
        let base = if d.protocol == 2 {
            tr("Remote Desktop", "远程桌面").to_string()
        } else {
            match d.count() {
                1 => tr("Single screen", "单屏").to_string(),
                2 => tr("Dual screens", "双屏").to_string(),
                3 => tr("Three screens", "三屏").to_string(),
                n => trf!("{} screens", "{} 屏", n),
            }
        };
        let taken = |s: &str| self.rules.iter().any(|r| r.name.eq_ignore_ascii_case(s));
        if !taken(&base) {
            return base;
        }
        (2..).map(|i| format!("{base} {i}")).find(|s| !taken(s)).unwrap()
    }

    fn view(&self) -> View {
        let v = &self.visit;
        let d = &self.disp;
        let paused_text = tr("Icons are not restored or saved while paused.", "暂停期间不会恢复或保存图标。").to_string();
        let resume = vec![(tr("Resume", "继续运行").to_string(), Action::Resume, PRIMARY)];

        if let Some(e) = &self.load_error {
            let mut view = View::simple(
                tr("profiles.json could not be read", "无法读取 profiles.json").into(),
                trf!("{} Fix or remove the file, then restart IconHarbor.", "{} 请修复或移走这个文件后重新启动 IconHarbor。", e),
                Some((tr("Problem", "出错了").into(), DANGER)),
            );
            view.stage = DANGER;
            return view;
        }
        match self.pause {
            Pause::Until(_, at) => {
                let mut view = View::simple(trf!("Paused until {}", "已暂停到 {}", clock(at)), paused_text, Some((tr("Paused", "已暂停").into(), WARNING)));
                view.actions = resume;
                return view;
            }
            Pause::Forever => {
                let mut view = View::simple(tr("Paused", "已暂停").into(), paused_text, Some((tr("Paused", "已暂停").into(), WARNING)));
                view.actions = resume;
                return view;
            }
            Pause::Off => {}
        }
        if !d.active {
            return View::simple(tr("Session not active", "当前会话未激活").into(), tr("Icons will not be moved.", "图标不会被移动。").into(), None);
        }
        if !d.supported() {
            return View::simple(
                tr("This kind of session is not supported", "不支持这种会话").into(),
                tr("IconHarbor works in local and Remote Desktop sessions. Icons will not be moved.", "IconHarbor 只在本地和远程桌面会话中工作，图标不会被移动。").into(),
                None,
            );
        }
        if v.issue == Some(Issue::Arrange) {
            return View {
                title: tr("“Auto arrange icons” is on", "“自动排列图标”已开启").into(),
                detail: tr(
                    "IconHarbor can't place icons while it is on. Turn it off here, or right-click the desktop → View → uncheck “Auto arrange icons”.",
                    "开着它时 IconHarbor 无法摆放图标。可以在这里一键关闭，也可以手动：右键桌面 → 查看 → 取消勾选“自动排列图标”。",
                )
                .into(),
                pill: Some((tr("Action needed", "需要处理").into(), DANGER)),
                stage: DANGER,
                name: None,
                actions: vec![
                    (tr("Turn off auto arrange", "关闭自动排列").into(), Action::ArrangeOff, PRIMARY),
                    (tr("Check again", "重新检查").into(), Action::Recheck, SECONDARY),
                ],
                similar: None,
            };
        }

        let restore = || (tr("Restore icons", "恢复图标位置").to_string(), Action::Restore, PRIMARY);
        let update = |kind| (tr("Update with current positions…", "用当前位置更新…").to_string(), Action::Overwrite, kind);

        if let Some(r) = self.matched() {
            let title = r.label();
            let settle = Duration::from_secs(r.settle_seconds.clamp(2, 300) as u64);
            if v.held {
                let mut view = View::simple(
                    title,
                    tr("Until the screens change, icons are not restored or saved automatically.", "在屏幕再次变化之前，不会自动恢复或保存图标。").into(),
                    Some((tr("Restore undone", "已撤销恢复").into(), WARNING)),
                );
                view.actions = vec![restore()];
                return view;
            }
            match &v.issue {
                Some(Issue::Grid) => {
                    let mut view = View::simple(
                        title,
                        tr(
                            "Resolution, scaling or icon size changed, so the saved positions can't be used as they are. Your desktop was not changed.",
                            "可能是分辨率、缩放或图标大小变了，保存的位置无法直接套用。桌面没有被改动。",
                        )
                        .into(),
                        Some((tr("Icon grid changed", "图标网格变了").into(), WARNING)),
                    );
                    view.stage = WARNING;
                    view.actions = vec![update(PRIMARY)];
                    return view;
                }
                Some(Issue::ManyMoved) => {
                    let mut view = View::simple(
                        title,
                        tr("Many icons moved at once, so IconHarbor did not save this change.", "很多图标同时移动了，IconHarbor 没有保存这次变化。").into(),
                        Some((tr("Not saved", "未保存").into(), WARNING)),
                    );
                    view.actions = vec![restore(), (tr("Keep current positions…", "保留当前位置…").into(), Action::Overwrite, SECONDARY)];
                    return view;
                }
                Some(Issue::Failed(why)) => {
                    let mut view = View::simple(title, why.clone(), Some((tr("Restore failed", "恢复失败").into(), DANGER)));
                    view.stage = DANGER;
                    view.actions = vec![(tr("Try again", "重试").into(), Action::Retry, PRIMARY), update(SECONDARY)];
                    return view;
                }
                _ => {}
            }
            if !r.snapshot_path().exists() && !r.first_capture && !r.grid_fallback {
                let mut view = View::simple(
                    title,
                    tr("Arrange your icons, then save them for these screens.", "摆好图标后，为这套屏幕保存一次。").into(),
                    Some((tr("No positions yet", "还没有位置").into(), NEUTRAL)),
                );
                view.actions = vec![(tr("Save current positions", "保存当前位置").into(), Action::Overwrite, PRIMARY)];
                return view;
            }
            if !v.watching {
                let waiting = v.since.elapsed() < settle && v.tries == 0;
                return View::simple(
                    title,
                    tr("Recognised. Icons are not moved until the screens are stable.", "已识别。屏幕稳定前不会移动图标。").into(),
                    Some((if waiting { tr("Waiting", "等待中") } else { tr("Restoring…", "正在恢复…") }.into(), INFO)),
                );
            }
            let mut facts = Vec::new();
            if let Some(n) = profiles::load_snapshot(r).map(|s| s.items.len()) {
                facts.push(trf!("{} icons", "{} 个图标", n));
            }
            if let Some(t) = saved_time(r) {
                facts.push(trf!("saved {}", "{}保存", ago(t)));
            }
            let mut lines = Vec::new();
            if !facts.is_empty() {
                lines.push(facts.join(" · "));
            }
            if v.just_saved {
                lines.push(tr("Small changes are saved automatically.", "日常的小调整会自动保存。").to_string());
            }
            if v.restored > 0 {
                lines.push(trf!("Just put {} icons back.", "刚把 {} 个图标放回了原位。", v.restored));
            } else if v.in_place {
                lines.push(tr("Every icon was already in place.", "所有图标本来就在原位。").to_string());
            }
            let mut actions = vec![restore(), (tr("Replace saved positions…", "替换已保存的位置…").into(), Action::Overwrite, SECONDARY)];
            if v.undo {
                actions.push((tr("Undo restore", "撤销恢复").into(), Action::UndoRestore, SECONDARY));
            }
            let pill = match &self.flash {
                Some((note, at)) if at.elapsed() < FLASH => note.clone(),
                _ => tr("Auto-save on", "自动保存已开启").into(),
            };
            let mut view = View::simple(title, lines.join("\n"), Some((pill, SUCCESS)));
            view.actions = actions;
            return view;
        }

        // Not registered.
        if v.since.elapsed() < Duration::from_secs(3) {
            return View::simple(
                tr("Checking these screens…", "正在识别这套屏幕…").into(),
                tr("Icons are not moved.", "图标不会被移动。").into(),
                Some((tr("Waiting", "等待中").into(), INFO)),
            );
        }
        if self.ignored() {
            let mut view = View::simple(
                tr("These screens are ignored", "已忽略这套屏幕").into(),
                trf!("{} · IconHarbor won't move icons here.", "{} · IconHarbor 不会在这里移动图标。", d.describe()),
                Some((tr("Ignored", "已忽略").into(), NEUTRAL)),
            );
            view.actions = vec![(tr("Stop ignoring", "取消忽略").into(), Action::Unignore, SECONDARY)];
            return view;
        }
        if let Some(r) = profiles::find_similar(&self.rules, d) {
            let n = q(&r.label());
            let diff = r
                .topology
                .as_deref()
                .and_then(display::parse_topology)
                .map(|t| display::difference(&t, &d.monitors))
                .unwrap_or_else(|| tr("The screens changed.", "屏幕变了。").into());
            return View {
                title: trf!("Looks like {}", "很像{}", n),
                detail: trf!("{} {} is unchanged and no icons were moved.", "{}{}没有被改动，图标也没有被移动。", diff, n),
                pill: Some((tr("Not saved", "未保存").into(), WARNING)),
                stage: WARNING,
                name: Some((tr("Name for a new setup", "新布局的名称").into(), self.default_name())),
                actions: vec![
                    (tr("Update saved setup…", "更新已保存的布局…").into(), Action::Adopt(r.id), PRIMARY),
                    (tr("Save as new", "另存为新布局").into(), Action::SaveNew, SECONDARY),
                    (tr("Ignore", "忽略").into(), Action::Ignore, SECONDARY),
                ],
                similar: Some(r.id),
            };
        }
        let name = Some((tr("Setup name", "布局名称").to_string(), self.default_name()));
        if self.rules.is_empty() {
            return View {
                title: tr("Save your first screen setup", "保存你的第一个屏幕布局").into(),
                detail: tr(
                    "Arrange your desktop icons on these screens, name the setup and save. When these screens come back, IconHarbor puts the icons back. Setups you haven't saved are never touched.",
                    "先在这套屏幕上把桌面图标摆好，起个名字再保存。以后接回这套屏幕时，IconHarbor 会把图标放回原位。没保存过的屏幕组合不会被改动。",
                )
                .into(),
                pill: None,
                stage: NEUTRAL,
                name,
                actions: vec![(tr("Save this setup", "保存这个布局").into(), Action::SaveNew, PRIMARY)],
                similar: None,
            };
        }
        View {
            title: tr("New screen setup", "新的屏幕组合").into(),
            detail: trf!(
                "{} · Icons were not moved. Arrange your icons and save to have them restored next time.",
                "{} · 图标没有被改动。摆好图标后保存，下次接回这套屏幕时会自动恢复。",
                d.describe()
            ),
            pill: Some((tr("Not saved", "未保存").into(), NEUTRAL)),
            stage: NEUTRAL,
            name,
            actions: vec![
                (tr("Save setup", "保存布局").into(), Action::SaveNew, PRIMARY),
                (tr("Ignore", "忽略").into(), Action::Ignore, SECONDARY),
            ],
            similar: None,
        }
    }

    /// Push the current state to the window and tray.
    fn refresh(&mut self) {
        let mut view = self.view();
        // A job the user started can take a few seconds: say what is happening.
        let working = match &self.busy {
            Some(Job::Save(_) | Job::Register(_) | Job::Adopt(_)) => Some(tr("Saving…", "正在保存…")),
            Some(Job::Revert(_) | Job::PreInstall(_)) => Some(tr("Moving icons…", "正在移动图标…")),
            Some(Job::ArrangeOff) => Some(tr("Turning off…", "正在关闭…")),
            _ => None,
        };
        if let Some(w) = working {
            view.pill = Some((w.into(), INFO));
        }
        let ui = self.ui.clone_strong();
        let (tile_list, aspect, spoken) = tiles(&self.disp);
        let pill = view.pill.clone().unwrap_or_default();
        let key = format!(
            "{}|{}|{:?}|{:?}|{}|{:?}|{}",
            view.title,
            view.detail,
            view.pill,
            view.name,
            view.stage,
            view.actions.iter().map(|a| (&a.0, a.2)).collect::<Vec<_>>(),
            spoken
        );
        if key != self.view_key {
            let title_changed = !self.view_key.starts_with(&format!("{}|", view.title));
            self.view_key = key;
            ui.set_status_title(ss(&view.title));
            ui.set_detail(ss(&view.detail));
            ui.set_pill_text(ss(&pill.0));
            ui.set_pill_tone(pill.1);
            ui.set_stage_tone(view.stage);
            ui.set_matched(self.visit.matched.is_some() && view.stage == NEUTRAL);
            ui.set_tiles(model(tile_list));
            ui.set_aspect(aspect);
            ui.set_stage_description(ss(&spoken));
            ui.set_show_name(view.name.is_some());
            if let Some((label, suggested)) = &view.name {
                ui.set_name_label(ss(label));
                if title_changed || ui.get_name_text().trim().is_empty() {
                    ui.set_name_text(ss(suggested));
                }
            }
            self.actions = view.actions.iter().map(|a| a.1.clone()).collect();
            ui.set_actions(model(view.actions.iter().map(|a| ActionItem { label: ss(&a.0), kind: a.2 }).collect()));
        }
        ui.set_busy(self.busy.as_ref().is_some_and(|j| j.manual()));
        self.push_rows(view.similar);
        self.push_menu();
        self.push_updates();

        let tip = match &view.pill {
            Some((p, _)) => format!("IconHarbor · {} · {}", crate::util::clip(&view.title, 60), p),
            None => format!("IconHarbor · {}", crate::util::clip(&view.title, 100)),
        };
        if tip != self.tip {
            self.tip = tip;
            self.tray(NIM_MODIFY);
        }
    }

    /// Update the saved-setups list in place so an open editor keeps its draft.
    fn push_rows(&mut self, similar: Option<i32>) {
        let current = self.visit.matched;
        let rows: Vec<SetupRow> = self
            .rules
            .iter()
            .map(|r| {
                let kind = if r.protocol == 2 { tr("Remote", "远程") } else { tr("Local", "本地") };
                SetupRow {
                    id: r.id,
                    name: ss(&r.name),
                    sub: ss(&format!("{kind} · {} · {}", display::screens(r.count), scope_short(r.scope()))),
                    saved: ss(&saved_time(r).map(ago).unwrap_or_else(|| tr("Not saved yet", "尚未保存").into())),
                    current: Some(r.id) == current,
                    similar: Some(r.id) == similar,
                }
            })
            .collect();
        let key = rows.iter().map(|r| format!("{}|{}|{}|{}|{}|{};", r.id, r.name, r.sub, r.saved, r.current, r.similar)).collect::<String>();
        if key == self.rows_key {
            return;
        }
        self.rows_key = key;
        let same_ids = self.rows.row_count() == rows.len() && rows.iter().enumerate().all(|(i, r)| self.rows.row_data(i).is_some_and(|o| o.id == r.id));
        if same_ids {
            for (i, r) in rows.into_iter().enumerate() {
                self.rows.set_row_data(i, r);
            }
        } else {
            self.rows.set_vec(rows);
        }
        if self.selected.is_some_and(|id| self.rule(id).is_none()) {
            self.select(None);
        }
    }

    fn push_menu(&mut self) {
        let pre = crate::util::data("Before.json").exists() && self.matched().is_some_and(|r| r.allow_undo);
        let mut entries = vec![
            (W_FOLDER, tr("Open data folder", "打开数据文件夹"), false),
            (W_LOG, tr("View log", "查看日志"), false),
        ];
        if pre {
            entries.push((W_PREINSTALL, tr("Restore pre-install layout…", "恢复安装前的布局…"), false));
        }
        if self.paused() {
            entries.push((W_RESUME, tr("Resume", "继续运行"), true));
        } else {
            entries.push((W_PAUSE_HOUR, tr("Pause for 1 hour", "暂停 1 小时"), true));
            entries.push((W_PAUSE, tr("Pause until resumed", "暂停，直到手动继续"), false));
        }
        let checking = self.updates.checking.is_some();
        entries.push((W_CHECK, if checking { tr("Checking for updates…", "正在检查更新…") } else { tr("Check for updates", "检查更新") }, true));
        entries.push((W_AUTO_CHECK, tr("Check for updates automatically", "自动检查更新"), false));
        entries.push((W_ABOUT, tr("About IconHarbor", "关于 IconHarbor"), true));
        entries.push((W_EXIT, tr("Exit IconHarbor", "退出 IconHarbor"), false));
        let auto = self.settings.check_for_updates;
        let key = format!("{}|{checking}|{auto}", entries.iter().map(|e| e.0.to_string()).collect::<Vec<_>>().join(","));
        if key != self.menu_key {
            self.menu_key = key;
            self.ui.set_menu_entries(model(
                entries
                    .into_iter()
                    .map(|(id, label, sep)| MenuEntry {
                        id,
                        label: ss(label),
                        separator_before: sep,
                        checkable: id == W_AUTO_CHECK,
                        checked: id == W_AUTO_CHECK && auto,
                    })
                    .collect(),
            ));
        }
    }

    /// Open or close the inline editor for a saved setup.
    fn select(&mut self, id: Option<i32>) {
        self.selected = id;
        let ui = self.ui.clone_strong();
        let Some(r) = id.and_then(|id| self.rule(id)).cloned() else {
            self.selected = None;
            ui.set_selected_id(-1);
            return;
        };
        self.scope_choices = if r.protocol == 2 { vec![Scope::Exact, Scope::Count] } else { vec![Scope::Exact, Scope::Monitors, Scope::Count] };
        ui.set_edit_name(ss(&r.name));
        ui.set_edit_settle(ss(&r.settle_seconds.to_string()));
        ui.set_scope_options(model(self.scope_choices.iter().map(|s| ss(scope_label(*s))).collect()));
        ui.set_edit_scope(self.scope_choices.iter().position(|s| *s == r.scope()).unwrap_or(0) as i32);
        ui.set_show_client(r.protocol == 2);
        ui.set_edit_client(r.client.as_deref().is_some_and(|c| !c.is_empty()));
        ui.set_selected_id(r.id);
    }

    /// Apply the inline editor. Returns a message for the user, if any.
    fn apply_edit(&mut self) -> Option<String> {
        let id = self.selected?;
        let ui = self.ui.clone_strong();
        let name = ui.get_edit_name().trim().to_string();
        if name.is_empty() {
            return Some(tr("Enter a name.", "请输入名称。").into());
        }
        let settle: u32 = match ui.get_edit_settle().trim().parse() {
            Ok(n) if (2..=300).contains(&n) => n,
            _ => return Some(tr("Wait time must be 2–300 seconds.", "等待时间需为 2–300 秒。").into()),
        };
        let scope = self.scope_choices.get(ui.get_edit_scope().max(0) as usize).copied().unwrap_or(Scope::Exact);
        let is_current = self.visit.matched == Some(id);
        let topo = self.disp.topology();
        let client_on = ui.get_edit_client();
        let client_now = self.disp.client.clone();
        let r = self.rules.iter_mut().find(|r| r.id == id)?;
        let mut next = r.clone();
        next.name = crate::util::clip(&name, 60);
        next.settle_seconds = settle;
        if scope != Scope::Count && !next.topology.as_deref().is_some_and(|t| !t.is_empty()) {
            if !is_current {
                return Some(tr(
                    "Connect this setup's screens first, then choose a narrower match.",
                    "请先接上这个布局对应的屏幕，再改成更精确的匹配。",
                )
                .into());
            }
            next.topology = Some(topo);
        }
        next.scope = if scope == Scope::Exact { None } else { Some(scope) };
        if next.protocol == 2 {
            next.client = match (client_on, next.client.clone()) {
                (false, _) => None,
                (true, Some(c)) if !c.is_empty() => Some(c),
                (true, _) if is_current && !client_now.is_empty() => Some(client_now),
                (true, _) => return Some(tr("Connect from that computer first.", "请先从那台电脑连接一次。").into()),
            };
        }
        let old = std::mem::replace(r, next);
        if let Err(e) = profiles::validate(&self.rules) {
            *self.rules.iter_mut().find(|r| r.id == id)? = old;
            return Some(e);
        }
        if !self.save_rules() {
            return Some(tr("Could not save. See the log.", "保存失败，请查看日志。").into());
        }
        self.select(None);
        self.tick();
        None
    }

    fn delete_rule(&mut self, id: i32) {
        let Some(pos) = self.rules.iter().position(|r| r.id == id) else { return };
        let r = self.rules.remove(pos);
        if self.save_rules() {
            let snap = r.snapshot_path();
            let _ = std::fs::rename(&snap, format!("{}.bak", snap.display()));
            log(&format!("Deleted setup {} {}", r.id, r.name));
        } else {
            self.rules.insert(pos, r);
        }
        self.select(None);
        self.tick();
    }

    fn dialog(&mut self, title: &str, text: &str, ok: &str, cancel: bool, danger: bool, pending: Pending) {
        let ui = &self.ui;
        ui.set_dialog_title(ss(title));
        ui.set_dialog_text(ss(text));
        ui.set_dialog_ok(ss(ok));
        ui.set_dialog_cancel(cancel);
        ui.set_dialog_danger(danger);
        ui.set_dialog_visible(true);
        self.pending = Some(pending);
    }

    fn notify(&mut self, text: &str) {
        self.dialog("IconHarbor", text, tr("OK", "好"), false, false, Pending::Nothing);
    }

    /// Starts the daily release check when it is due.
    fn schedule_check(&mut self) {
        let u = &mut self.updates;
        if let Some(t) = u.installing {
            if t.elapsed() > Duration::from_secs(30) {
                // The downloaded copy did not take over; let the user try again.
                log("The downloaded update did not take over");
                u.installing = None;
            }
        }
        if self.settings.check_for_updates && u.checking.is_none() && !u.downloading && u.installing.is_none() && Instant::now() >= u.next_check {
            self.check_release(false);
        }
    }

    fn check_release(&mut self, manual: bool) {
        let u = &mut self.updates;
        if u.checking.is_some() || u.downloading || u.installing.is_some() {
            return;
        }
        u.checking = Some(manual);
        let tx = u.tx.clone();
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            release::cleanup();
            let result = release::check();
            let _ = tx.send(ReleaseMsg::Checked(manual, result));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_RELEASE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn download_release(&mut self) {
        let u = &mut self.updates;
        let Some(r) = u.found.clone() else { return };
        if u.downloading || u.installing.is_some() || u.checking.is_some() {
            return;
        }
        log(&format!("Downloading version {}", crate::update::show(r.version)));
        u.downloading = true;
        let tx = u.tx.clone();
        let hwnd = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = release::download(&r);
            let _ = tx.send(ReleaseMsg::Downloaded(result));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut c_void)), WM_RELEASE, WPARAM(0), LPARAM(0));
            }
        });
    }

    /// The release the window and tray offer, unless the user skipped it.
    fn offered(&self) -> Option<&Release> {
        let skipped = crate::update::parse(&self.settings.skipped_update);
        self.updates.found.as_ref().filter(|r| r.version != skipped)
    }

    fn release_page(&self) -> String {
        self.updates.found.as_ref().map(|r| r.page.clone()).unwrap_or_else(|| release::RELEASES.into())
    }

    /// Handles a worker result, telling the user in the window when needed.
    fn release_done(&mut self, msg: ReleaseMsg) {
        let now = Instant::now();
        let current = crate::update::show(crate::update::current());
        // A message, and whether to offer the release page with it.
        let reply: Option<(String, bool)> = match msg {
            ReleaseMsg::Checked(manual, Ok(Some(r))) => {
                self.updates.checking = None;
                self.updates.next_check = now + Duration::from_secs(24 * 3600);
                let v = crate::update::show(r.version);
                if manual && self.settings.skipped_update == v {
                    self.settings.skipped_update.clear();
                    profiles::save_settings(&self.settings);
                }
                if self.updates.found.as_ref().map(|f| f.version) != Some(r.version) {
                    log(&format!("Version {v} is available"));
                }
                self.updates.found = Some(r);
                let offered = self.offered().map(|r| r.version);
                if !manual && offered.is_some() && self.updates.announced != offered {
                    self.updates.announced = offered;
                    self.balloon(
                        &trf!("IconHarbor {} is available", "IconHarbor {} 已发布", v),
                        tr("Click here to open IconHarbor and update. Your saved setups are kept.", "点这里打开 IconHarbor 进行更新，保存的布局都会保留。"),
                    );
                }
                None
            }
            ReleaseMsg::Checked(manual, Ok(None)) => {
                self.updates.checking = None;
                self.updates.found = None;
                self.updates.next_check = now + Duration::from_secs(24 * 3600);
                manual.then(|| (trf!("IconHarbor is up to date (version {}).", "IconHarbor 已经是最新版本（{}）。", current), false))
            }
            ReleaseMsg::Checked(manual, Err(e)) => {
                self.updates.checking = None;
                self.updates.next_check = now + Duration::from_secs(3600);
                log(&format!("Update check failed: {e}"));
                manual.then(|| (trf!("Could not check for updates.\n\n{}", "无法检查更新。\n\n{}", e), true))
            }
            ReleaseMsg::Downloaded(Ok(path)) => {
                self.updates.downloading = false;
                log(&format!("Starting the downloaded update {}", path.display()));
                match std::process::Command::new(&path).current_dir(path.parent().unwrap_or(&path)).spawn() {
                    Ok(_) => {
                        // The new copy stops this one and replaces its file (see `update::take_over`).
                        self.updates.installing = Some(now);
                        None
                    }
                    Err(e) => Some((trf!("Could not start the update.\n\n{}", "无法启动更新。\n\n{}", e), true)),
                }
            }
            ReleaseMsg::Downloaded(Err(e)) => {
                self.updates.downloading = false;
                log(&format!("Update download failed: {e}"));
                Some((trf!("Could not download the update.\n\n{}", "无法下载更新。\n\n{}", e), true))
            }
        };
        match reply {
            Some((text, false)) => self.notify(&text),
            Some((text, true)) => {
                let page = self.release_page();
                self.dialog(
                    tr("Update", "更新"),
                    &format!("{text}\n\n{}", tr("Open the release page to download it yourself?", "要打开发布页面手动下载吗？")),
                    tr("Open release page", "打开发布页面"),
                    true,
                    false,
                    Pending::OpenPage(page),
                );
            }
            None => {}
        }
    }

    /// Show or hide the update banner.
    fn push_updates(&mut self) {
        let u = &self.updates;
        let offered = self.offered().map(|r| r.version);
        let key = format!("{:?}|{:?}|{}|{}", offered, u.checking, u.downloading, u.installing.is_some());
        if key == self.updates.key {
            return;
        }
        let ui = &self.ui;
        ui.set_update_visible(offered.is_some());
        if let Some(v) = offered {
            let v = crate::update::show(v);
            let text = if u.installing.is_some() {
                trf!("Installing IconHarbor {}…", "正在安装 IconHarbor {}…", v)
            } else if u.downloading {
                trf!("Downloading IconHarbor {}…", "正在下载 IconHarbor {}…", v)
            } else {
                trf!(
                    "IconHarbor {} is available. You have {}.",
                    "IconHarbor {} 已发布，当前是 {}。",
                    v,
                    crate::update::show(crate::update::current())
                )
            };
            ui.set_update_text(ss(&text));
            let idle = !u.downloading && u.installing.is_none();
            ui.set_update_go_enabled(idle && u.checking.is_none());
            ui.set_update_skip_enabled(idle);
        }
        self.updates.key = key;
    }

    fn tray(&mut self, msg: NOTIFY_ICON_MESSAGE) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: WM_TRAY,
                hIcon: self.icon_small,
                ..Default::default()
            };
            copy_into(&mut nid.szTip, &self.tip);
            let _ = Shell_NotifyIconW(msg, &nid);
            if msg == NIM_ADD {
                nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
            }
        }
    }

    pub fn balloon(&self, title: &str, text: &str) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                uFlags: NIF_INFO,
                dwInfoFlags: NIIF_INFO,
                ..Default::default()
            };
            copy_into(&mut nid.szInfoTitle, title);
            copy_into(&mut nid.szInfo, text);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Decide what a card button does.
    fn plan(&mut self, a: &Action) -> Plan {
        let id = self.visit.matched;
        let n = self.matched().map(|r| q(&r.label())).unwrap_or_default();
        match a {
            Action::Restore | Action::Retry => match id {
                Some(id) => {
                    self.visit.held = false;
                    self.visit.issue = None;
                    self.visit.watching = false;
                    self.visit.tries = 3;
                    self.visit.asked = true;
                    self.visit.in_place = false;
                    Plan::Start(Job::Apply(id))
                }
                None => Plan::None,
            },
            Action::Overwrite => match id {
                Some(id) => Plan::Confirm {
                    title: tr("Replace saved positions?", "替换已保存的位置？").into(),
                    text: trf!(
                        "The current icon positions become the saved positions for {}. The previous positions are kept as a backup.",
                        "当前的图标位置会成为{}保存的位置。原来的位置会保留一份备份。",
                        n
                    ),
                    ok: tr("Replace", "替换").into(),
                    job: Job::Save(id),
                },
                None => Plan::None,
            },
            Action::UndoRestore => id.map_or(Plan::None, |id| Plan::Start(Job::Revert(id))),
            Action::SaveNew => {
                let name = self.ui.get_name_text().trim().to_string();
                if name.is_empty() {
                    return Plan::Message(tr("Enter a name for this setup.", "请给这个布局起个名字。").into());
                }
                Plan::Start(Job::Register(name))
            }
            Action::Adopt(rid) => {
                let rn = self.rule(*rid).map(|r| q(&r.label())).unwrap_or_default();
                Plan::Confirm {
                    title: trf!("Update {}?", "更新{}？", rn),
                    text: trf!(
                        "{} will use these screens and the current icon positions. It stops matching its previous screens.",
                        "{}会改用这套屏幕和当前的图标位置，不再匹配原来的屏幕。",
                        rn
                    ),
                    ok: tr("Update", "更新").into(),
                    job: Job::Adopt(*rid),
                }
            }
            Action::Ignore => {
                self.settings.ignored.push(self.disp.key());
                profiles::save_settings(&self.settings);
                Plan::None
            }
            Action::Unignore => {
                let k = self.disp.key();
                self.settings.ignored.retain(|x| *x != k);
                profiles::save_settings(&self.settings);
                Plan::None
            }
            Action::ArrangeOff => Plan::Start(Job::ArrangeOff),
            Action::Recheck => {
                self.visit.probed = Some(Instant::now());
                Plan::Start(Job::Probe)
            }
            Action::Resume => {
                self.pause = Pause::Off;
                self.key.clear();
                Plan::None
            }
        }
    }

    fn run_plan(&mut self, plan: Plan) {
        match plan {
            Plan::Start(job) => self.start(job),
            Plan::Confirm { title, text, ok, job } => self.dialog(&title, &text, &ok, true, false, Pending::Job(job)),
            Plan::Message(text) => self.notify(&text),
            Plan::None => {}
        }
        self.tick();
    }

    fn set_pause(&mut self, p: Pause) {
        self.pause = p;
        if p == Pause::Off {
            self.key.clear();
            log("Resumed");
        } else {
            log("Paused");
        }
        self.tick();
    }

    fn tray_menu(&mut self) -> HMENU {
        unsafe {
            let menu = CreatePopupMenu().unwrap_or_default();
            let view = self.view();
            let status = match &view.pill {
                Some((p, _)) => format!("{} · {}", crate::util::clip(&view.title, 40), p),
                None => crate::util::clip(&view.title, 60),
            };
            let status = Wide::new(&status);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, status.pcwstr());
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let open = Wide::new(tr("Open IconHarbor", "打开 IconHarbor"));
            let _ = AppendMenuW(menu, MF_STRING, M_OPEN, open.pcwstr());
            let _ = SetMenuDefaultItem(menu, M_OPEN as u32, 0);
            if let Some(r) = self.offered() {
                let t = Wide::new(&trf!("Update to version {}", "更新到 {} 版", crate::update::show(r.version)));
                let busy = self.updates.downloading || self.updates.installing.is_some() || self.updates.checking.is_some();
                let _ = AppendMenuW(menu, if busy { MF_STRING | MF_GRAYED } else { MF_STRING }, M_UPDATE, t.pcwstr());
            }
            if let Some(r) = self.matched() {
                if !self.paused() && (r.snapshot_path().exists() || r.grid_fallback) {
                    let t = Wide::new(tr("Restore icons", "恢复图标位置"));
                    let flags = if self.busy.is_some() { MF_STRING | MF_GRAYED } else { MF_STRING };
                    let _ = AppendMenuW(menu, flags, M_RESTORE, t.pcwstr());
                }
            }
            if self.paused() {
                let t = Wide::new(tr("Resume", "继续运行"));
                let _ = AppendMenuW(menu, MF_STRING, M_RESUME, t.pcwstr());
            } else {
                let a = Wide::new(tr("Pause for 1 hour", "暂停 1 小时"));
                let b = Wide::new(tr("Pause until resumed", "暂停，直到手动继续"));
                let _ = AppendMenuW(menu, MF_STRING, M_PAUSE_HOUR, a.pcwstr());
                let _ = AppendMenuW(menu, MF_STRING, M_PAUSE, b.pcwstr());
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let e = Wide::new(tr("Exit", "退出"));
            let _ = AppendMenuW(menu, MF_STRING, M_EXIT, e.pcwstr());
            menu
        }
    }
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

fn shell_open(path: &str) {
    unsafe {
        let p = Wide::new(path);
        ShellExecuteW(None, w!("open"), p.pcwstr(), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

const WINDOW_WIDTH: f32 = 600.0;
/// Height used only to place the window on the primary screen before its real size is known.
const PLACEMENT_HEIGHT: f32 = 640.0;

/// Primary work area (physical) and its height in logical pixels.
fn primary_work() -> (Option<(RECT, f32)>, f32) {
    unsafe {
        let mon = MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return (None, 720.0);
        }
        let scale = dx as f32 / 96.0;
        let work = info.rcWork;
        (Some((work, scale)), (work.bottom - work.top) as f32 / scale)
    }
}

/// Winit creates the window inside the event loop; start it on the primary screen so it gets
/// that screen's scale. `open_window` centres it once its real size is known.
fn window_attributes(attrs: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    use slint::winit_030::winit::dpi::PhysicalPosition;
    let h = PLACEMENT_HEIGHT;
    match primary_work().0 {
        Some((work, scale)) => {
            let (pw, ph) = ((WINDOW_WIDTH * scale) as i32, (h * scale) as i32);
            let (x, y) = (work.left + (work.right - work.left - pw) / 2, work.top + (work.bottom - work.top - ph) / 2);
            attrs.with_position(PhysicalPosition::new(x, y))
        }
        None => attrs,
    }
}

fn hwnd_of(ui: &MainWindow) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = ui.window().window_handle();
    match handle.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut c_void)),
        _ => None,
    }
}

/// Show the window, centred on the primary work area the first time, and bring it forward.
fn open_window() {
    let ui = with_app(|a| {
        a.visit.probed = None;
        let first = !a.placed;
        a.placed = true;
        (a.ui.clone_strong(), first)
    });
    let Some((ui, first)) = ui else { return };
    if first {
        let (_, avail) = primary_work();
        ui.set_max_open_height((avail - 64.0).max(460.0));
    }
    let _ = ui.window().show();
    if first {
        // The window now exists with its content-based size: centre it on the primary screen.
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(30), move || {
            let Some(ui) = weak.upgrade() else { return };
            // Win32 directly: winit's position conversion misplaces windows when a monitor
            // with a different scale sits left of the primary one.
            if let (Some((work, _)), _, Some(h)) = (primary_work().0, (), hwnd_of(&ui)) {
                unsafe {
                    let mut rc = RECT::default();
                    let _ = GetWindowRect(h, &mut rc);
                    let (w, hh) = (rc.right - rc.left, rc.bottom - rc.top);
                    let _ = SetWindowPos(
                        h,
                        None,
                        work.left + (work.right - work.left - w) / 2,
                        work.top + (work.bottom - work.top - hh) / 2,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        });
    }
    if ui.window().is_minimized() {
        ui.window().set_minimized(false);
    }
    if let Some(h) = hwnd_of(&ui) {
        unsafe {
            let _ = SetForegroundWindow(h);
        }
    }
    with_app(|a| a.tick());
}

fn menu_command(hwnd: HWND, cmd: usize) {
    match cmd {
        M_OPEN => open_window(),
        M_RESTORE => {
            with_app(|a| {
                let p = a.plan(&Action::Restore);
                a.run_plan(p);
            });
        }
        M_PAUSE_HOUR => {
            with_app(|a| a.set_pause(Pause::Until(Instant::now() + Duration::from_secs(3600), SystemTime::now() + Duration::from_secs(3600))));
        }
        M_PAUSE => {
            with_app(|a| a.set_pause(Pause::Forever));
        }
        M_RESUME => {
            with_app(|a| a.set_pause(Pause::Off));
        }
        M_UPDATE => {
            open_window();
            with_app(|a| {
                a.download_release();
                a.refresh();
            });
        }
        M_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

/// The "···" menu in the window.
fn window_menu(id: i32) {
    match id {
        W_FOLDER => shell_open(crate::util::root().to_string_lossy().as_ref()),
        W_LOG => shell_open(&crate::util::data("IconHarbor.log").to_string_lossy()),
        W_PREINSTALL => {
            with_app(|a| {
                if let Some(rid) = a.visit.matched {
                    a.dialog(
                        tr("Restore the pre-install layout?", "恢复安装前的布局？"),
                        tr(
                            "Icons move back to where they were before IconHarbor was installed. Automatic restore and saving stop until the screens change.",
                            "图标会移回安装 IconHarbor 之前的位置。在屏幕再次变化之前，会停止自动恢复和保存。",
                        ),
                        tr("Restore", "恢复"),
                        true,
                        false,
                        Pending::Job(Job::PreInstall(rid)),
                    );
                }
            });
        }
        W_PAUSE_HOUR => {
            with_app(|a| a.set_pause(Pause::Until(Instant::now() + Duration::from_secs(3600), SystemTime::now() + Duration::from_secs(3600))));
        }
        W_PAUSE => {
            with_app(|a| a.set_pause(Pause::Forever));
        }
        W_RESUME => {
            with_app(|a| a.set_pause(Pause::Off));
        }
        W_CHECK => {
            with_app(|a| {
                a.check_release(true);
                a.refresh();
            });
        }
        W_AUTO_CHECK => {
            with_app(|a| {
                a.settings.check_for_updates = !a.settings.check_for_updates;
                profiles::save_settings(&a.settings);
                if a.settings.check_for_updates {
                    a.updates.next_check = Instant::now();
                }
                a.tick();
            });
        }
        W_ABOUT => {
            with_app(|a| a.ui.set_about_visible(true));
        }
        W_EXIT => {
            if let Some(h) = with_app(|a| a.hwnd) {
                unsafe {
                    let _ = DestroyWindow(h);
                }
            }
        }
        _ => {}
    }
}

fn startup_toggled(want: bool) {
    with_app(|a| {
        let other = match crate::startup::state() {
            crate::startup::State::Other(p) if want => Some(p),
            _ => None,
        };
        match other {
            Some(p) => a.dialog(
                tr("Start this copy at sign-in?", "开机时启动这一份？"),
                &trf!(
                    "Another copy starts at sign-in ({}). Use this copy instead?",
                    "开机时启动的是另一份 IconHarbor（{}）。改为启动这一份吗？",
                    p.display()
                ),
                tr("Use this copy", "改为这一份"),
                true,
                false,
                Pending::Startup,
            ),
            None => {
                if let Err(e) = crate::startup::set(want) {
                    a.notify(&e);
                }
            }
        }
        a.ui.set_startup(matches!(crate::startup::state(), crate::startup::State::On));
    });
}

fn dialog_done(ok: bool) {
    with_app(|a| {
        a.ui.set_dialog_visible(false);
        let pending = a.pending.take();
        if !ok {
            return;
        }
        match pending {
            Some(Pending::Job(job)) => {
                a.start(job);
                a.tick();
            }
            Some(Pending::Delete(id)) => a.delete_rule(id),
            Some(Pending::Startup) => {
                if let Err(e) = crate::startup::set(true) {
                    a.notify(&e);
                }
                a.ui.set_startup(matches!(crate::startup::state(), crate::startup::State::On));
            }
            Some(Pending::OpenPage(page)) => shell_open(&page),
            _ => {}
        }
    });
}

/// The update banner's buttons.
fn update_clicked(i: i32) {
    with_app(|a| {
        match i {
            0 => a.download_release(),
            1 => shell_open(&a.release_page()),
            2 => {
                if let Some(r) = &a.updates.found {
                    a.settings.skipped_update = crate::update::show(r.version);
                    log(&format!("Skipped version {}", a.settings.skipped_update));
                    profiles::save_settings(&a.settings);
                }
            }
            _ => {}
        }
        a.refresh();
    });
}

fn set_strings(ui: &MainWindow) {
    let t = ui.global::<T>();
    t.set_font(ss(if is_zh() { "Microsoft YaHei UI" } else { "Segoe UI Variable Text" }));
    t.set_saved_setups(ss(tr("Saved setups", "已保存的布局")));
    t.set_click_to_edit(ss(tr("Select a setup to edit it", "点一个布局可以编辑")));
    t.set_no_setups(ss(tr("No saved setups yet. They will appear here.", "还没有保存的布局，保存后会显示在这里。")));
    t.set_startup(ss(tr("Start at sign-in", "开机时启动")));
    t.set_more(ss(tr("More", "更多")));
    t.set_main_screen(ss(tr("Main", "主屏")));
    t.set_current(ss(tr("Current", "当前")));
    t.set_similar(ss(tr("Similar", "相似")));
    t.set_name(ss(tr("Name", "名称")));
    t.set_wait_seconds(ss(tr("Wait (seconds)", "等待（秒）")));
    t.set_recognise(ss(tr("Recognise this setup when", "什么情况下识别为这个布局")));
    t.set_client_only(ss(tr("Only from this remote computer", "仅限当前这台远程电脑")));
    t.set_delete(ss(tr("Delete…", "删除…")));
    t.set_cancel(ss(tr("Cancel", "取消")));
    t.set_save_changes(ss(tr("Save changes", "保存修改")));
    t.set_ok(ss(tr("OK", "好")));
    t.set_about_title(ss(&format!("IconHarbor {}", env!("CARGO_PKG_VERSION"))));
    t.set_about_text(ss(tr(
        "Remembers where your desktop icons go on each screen setup and puts them back when that setup returns. Your layouts stay on this PC.",
        "为每套屏幕记住桌面图标的位置，接回这套屏幕时把图标放回原位。布局只保存在这台电脑上。",
    )));
    t.set_close(ss(tr("Close", "关闭")));
    t.set_update_now(ss(tr("Update now", "立即更新")));
    t.set_whats_new(ss(tr("What's new", "更新内容")));
    t.set_skip_version(ss(tr("Skip this version", "跳过这个版本")));
}

fn apply_theme(ui: &MainWindow) {
    let (light, dark) = accent_colors();
    let theme = ui.global::<Theme>();
    theme.set_accent_light(light);
    theme.set_accent_dark(dark);
    match std::env::var("ICONHARBOR_THEME").as_deref() {
        Ok("dark") => ui.invoke_force_scheme(true),
        Ok("light") => ui.invoke_force_scheme(false),
        _ => {}
    }
}

fn wire(ui: &MainWindow) {
    ui.on_action(|i| {
        with_app(|a| {
            if let Some(act) = a.actions.get(i as usize).cloned() {
                let p = a.plan(&act);
                a.run_plan(p);
            }
        });
    });
    ui.on_select(|id| {
        with_app(|a| {
            let next = if a.selected == Some(id) { None } else { Some(id) };
            a.select(next);
        });
    });
    ui.on_save_edit(|| {
        with_app(|a| {
            if let Some(msg) = a.apply_edit() {
                a.notify(&msg);
            }
        });
    });
    ui.on_delete_edit(|| {
        with_app(|a| {
            let Some(id) = a.selected else { return };
            let n = a.rule(id).map(|r| q(&r.label())).unwrap_or_default();
            a.dialog(
                &trf!("Delete {}?", "删除{}？", n),
                tr(
                    "Its saved icon positions are removed too. A .bak copy stays in the data folder.",
                    "它保存的图标位置也会一起删除，数据文件夹里会保留一份 .bak 备份。",
                ),
                tr("Delete", "删除"),
                true,
                true,
                Pending::Delete(id),
            );
        });
    });
    ui.on_name_accepted(|| {
        with_app(|a| {
            if a.busy.is_some() {
                return;
            }
            if a.actions.iter().any(|x| *x == Action::SaveNew) {
                let p = a.plan(&Action::SaveNew);
                a.run_plan(p);
            }
        });
    });
    ui.window().on_close_requested(|| {
        with_app(|a| {
            if !a.settings.tray_hint_shown {
                a.settings.tray_hint_shown = true;
                profiles::save_settings(&a.settings);
                a.balloon(
                    tr("IconHarbor is still running", "IconHarbor 仍在运行"),
                    tr(
                        "It keeps watching your screens from the notification area. To quit, use More → Exit IconHarbor.",
                        "它会在通知区域继续守护你的桌面图标。要退出，请点“更多”→“退出 IconHarbor”。",
                    ),
                );
            }
        });
        slint::CloseRequestResponse::HideWindow
    });
    ui.on_toggle_startup(startup_toggled);
    ui.on_menu(window_menu);
    ui.on_dialog_done(dialog_done);
    ui.on_update(update_clicked);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar = with_app(|a| a.taskbar_created).unwrap_or(0);
    match msg {
        WM_TIMER if wp.0 == TIMER_TICK => {
            with_app(|a| a.tick());
            LRESULT(0)
        }
        WM_CHILD_DONE => {
            with_app(|a| {
                while let Ok((job, outcome)) = a.runner.rx.try_recv() {
                    if let Some(text) = a.finished(job, outcome) {
                        a.notify(&text);
                    }
                }
                a.drive();
            });
            LRESULT(0)
        }
        WM_TRAY => {
            let event = (lp.0 & 0xffff) as u32;
            match event {
                x if x == NIN_SELECT || x == NIN_SELECT + 1 || x == NIN_BALLOONUSERCLICK => open_window(),
                WM_CONTEXTMENU => {
                    if let Some(menu) = with_app(|a| a.tray_menu()) {
                        let x = (wp.0 & 0xffff) as i16 as i32;
                        let y = ((wp.0 >> 16) & 0xffff) as i16 as i32;
                        let _ = SetForegroundWindow(hwnd);
                        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, x, y, None, hwnd, None);
                        let _ = DestroyMenu(menu);
                        menu_command(hwnd, cmd.0 as usize);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_SHOW_MAIN => {
            open_window();
            LRESULT(0)
        }
        WM_RELEASE => {
            with_app(|a| {
                while let Ok(m) = a.updates.rx.try_recv() {
                    a.release_done(m);
                }
                a.refresh();
            });
            LRESULT(0)
        }
        WM_EXIT_FOR_UPDATE => {
            log("Exiting for an update");
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| a.tick());
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SETTINGCHANGE => {
            with_app(|a| {
                apply_theme(&a.ui);
                a.tick();
            });
            allow_dark_menus();
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            with_app(|a| {
                let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = a.ui.window().hide();
            });
            log("Exited");
            let _ = slint::quit_event_loop();
            LRESULT(0)
        }
        m if m == taskbar && m != 0 => {
            // Explorer restarted: it may reload stale positions, so treat it as a new visit.
            with_app(|a| {
                log("Explorer restarted");
                a.tray(NIM_ADD);
                a.key.clear();
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn run() {
    match crate::update::take_over() {
        crate::update::Outcome::Updated => return,
        crate::update::Outcome::Failed(text) => message(HWND::default(), &text),
        crate::update::Outcome::None => {}
    }
    crate::update::cleanup();
    unsafe {
        let lock = if std::env::var_os("ICONHARBOR_HOME").is_some() { "Local\\IconHarborTest" } else { "Local\\IconHarbor" };
        let lock = Wide::new(lock);
        let mutex = windows::Win32::System::Threading::CreateMutexW(None, true, lock.pcwstr());
        if windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // Only the tray instance may remove the download; a second launch could race the installer.
        release::cleanup();
        crate::shell::init_com();
        allow_dark_menus();
        // Software Skia: no GPU driver dependency, which matters in Remote Desktop sessions.
        if let Err(e) = slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("skia-software".into())
            .with_winit_window_attributes_hook(window_attributes)
            .select()
        {
            log(&format!("Renderer: {e}"));
        }
        let ui = match MainWindow::new() {
            Ok(ui) => ui,
            Err(e) => {
                log(&format!("Could not create the window: {e}"));
                message(HWND::default(), &format!("IconHarbor could not create its window: {e}"));
                return;
            }
        };
        set_strings(&ui);
        apply_theme(&ui);
        wire(&ui);
        let rows = Rc::new(VecModel::<SetupRow>::default());
        ui.set_rows(ModelRc::from(rows.clone()));
        ui.set_startup(matches!(crate::startup::state(), crate::startup::State::On));

        // Hidden top-level window for the tray, timer and broadcasts.
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let small = LoadIconMetric(Some(inst), PCWSTR(1 as *const u16), LIM_SMALL).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("IconHarbor"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(inst), None) else {
            return;
        };

        let mut app = App {
            hwnd,
            ui: ui.clone_strong(),
            runner: Runner::new(),
            busy: None,
            rules: Vec::new(),
            settings: profiles::load_settings(),
            disp: Display::read(),
            key: String::new(),
            visit: Visit::new(None),
            pause: Pause::Off,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            actions: Vec::new(),
            view_key: String::new(),
            rows_key: String::new(),
            rows,
            menu_key: String::new(),
            selected: None,
            scope_choices: Vec::new(),
            pending: None,
            tip: "IconHarbor".into(),
            icon_small: small,
            load_error: None,
            placed: false,
            flash: None,
            updates: {
                let (tx, rx) = channel();
                Updates {
                    tx,
                    rx,
                    found: None,
                    checking: None,
                    downloading: false,
                    installing: None,
                    // Let the screens settle and icons be restored before going online.
                    next_check: Instant::now() + Duration::from_secs(20),
                    announced: None,
                    key: String::new(),
                }
            },
        };
        app.reload_rules();
        app.tray(NIM_ADD);
        let first = app.rules.is_empty();
        APP.with(|c| *c.borrow_mut() = Some(app));
        with_app(|a| a.tick());
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
        log(&format!("Started {}", env!("CARGO_PKG_VERSION")));
        if let Some((title, text)) = crate::update::notice() {
            with_app(|a| a.balloon(&title, &text));
        }
        if first || std::env::var_os("ICONHARBOR_SHOW").is_some() {
            open_window();
        }

        if let Err(e) = slint::run_event_loop_until_quit() {
            log(&format!("Event loop: {e}"));
        }
        APP.with(|c| *c.borrow_mut() = None);
        let _ = mutex;
    }
}
