//! Tray icon, the main window and the restore/auto-save state machine.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, LoadIconMetric, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX, LIM_LARGE,
    LIM_SMALL,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::child::{Job, Runner, WM_CHILD_DONE};
use crate::display::{self, Display};
use crate::engine::{Fail, Outcome};
use crate::i18n::{q, tr};
use crate::profiles::{self, Rule, Scope, Settings};
use crate::release::{self, Release};
use crate::trf;
use crate::util::{log, wide, Wide};

pub const CLASS: PCWSTR = w!("IconHarborMain");
const WM_TRAY: u32 = WM_APP + 1;
pub const WM_SHOW_MAIN: u32 = WM_APP + 3;
/// Sent by a newer copy that is about to replace this one.
pub const WM_EXIT_FOR_UPDATE: u32 = WM_APP + 4;
/// A release check or download finished on its worker thread.
const WM_RELEASE: u32 = WM_APP + 5;
const TIMER_TICK: usize = 1;

// Control ids.
const ID_TITLE: i32 = 100;
const ID_DETAIL: i32 = 101;
const ID_NAME: i32 = 102;
const ID_ACT: i32 = 110; // 110..113
const ID_LIST_HEAD: i32 = 120;
const ID_LIST: i32 = 121;
const ID_L_NAME: i32 = 130;
const ID_L_SCOPE: i32 = 131;
const ID_L_SETTLE: i32 = 132;
const ID_E_NAME: i32 = 133;
const ID_E_SCOPE: i32 = 134;
const ID_E_SETTLE: i32 = 135;
const ID_E_CLIENT: i32 = 136;
const ID_E_APPLY: i32 = 137;
const ID_E_DELETE: i32 = 138;
const ID_STARTUP: i32 = 150;
const ID_FOLDER: i32 = 151;
const ID_LOG: i32 = 152;
const ID_PREINSTALL: i32 = 153;
const ID_EMPTY: i32 = 154;
const ID_HINT: i32 = 155;
const ID_UPD_TEXT: i32 = 160;
const ID_UPD_GO: i32 = 161;
const ID_UPD_NOTES: i32 = 162;
const ID_UPD_SKIP: i32 = 163;
const ID_AUTO_CHECK: i32 = 164;
const ID_CHECK_NOW: i32 = 165;
const ID_VERSION: i32 = 166;
const UPDATE_ROW: [i32; 4] = [ID_UPD_TEXT, ID_UPD_GO, ID_UPD_NOTES, ID_UPD_SKIP];
const EDITOR: [i32; 9] = [ID_L_NAME, ID_L_SCOPE, ID_L_SETTLE, ID_E_NAME, ID_E_SCOPE, ID_E_SETTLE, ID_E_CLIENT, ID_E_APPLY, ID_E_DELETE];

// Tray menu ids.
const M_OPEN: usize = 1;
const M_RESTORE: usize = 2;
const M_PAUSE_HOUR: usize = 3;
const M_PAUSE: usize = 4;
const M_RESUME: usize = 5;
const M_EXIT: usize = 6;
const M_UPDATE: usize = 7;

const ACCENT: COLORREF = COLORREF(0x003A83E8); // BGR of #E8833A, the "active pad" orange.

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
            undo: false,
            just_saved: false,
            stable: None,
            next_sample: now,
            probed: None,
        }
    }
}

struct View {
    title: String,
    detail: String,
    name: Option<String>,
    actions: Vec<(String, Action)>,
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
}

#[derive(Default, Clone)]
struct Fonts {
    normal: HFONT,
    title: HFONT,
}

struct App {
    hwnd: HWND,
    dpi: u32,
    fonts: Fonts,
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
    list_ids: Vec<i32>,
    selected: Option<i32>,
    scope_choices: Vec<Scope>,
    tip: String,
    icon_small: HICON,
    load_error: Option<String>,
    updates: Updates,
}

/// What the monitor diagram draws; kept apart from `App` so WM_PAINT never needs the app borrow.
#[derive(Default, Clone)]
struct Diagram {
    monitors: Vec<display::Monitor>,
    accent: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static DIAGRAM: RefCell<Diagram> = RefCell::new(Diagram::default());
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut guard) => guard.as_mut().map(f),
        Err(_) => None,
    })
}

fn item(hwnd: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id).unwrap_or_default() }
}

fn set_text(h: HWND, s: &str) {
    unsafe {
        let w = Wide::new(s);
        let _ = SetWindowTextW(h, w.pcwstr());
    }
}

fn get_text(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn show(h: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(h, if visible { SW_SHOW } else { SW_HIDE });
    }
}

fn enable(h: HWND, on: bool) {
    unsafe {
        let _ = EnableWindow(h, on);
    }
}

fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

fn checked(h: HWND) -> bool {
    send(h, BM_GETCHECK, 0, 0) == 1
}

fn set_checked(h: HWND, on: bool) {
    send(h, BM_SETCHECK, on as usize, 0);
}

fn message(hwnd: HWND, text: &str) {
    unsafe {
        let t = Wide::new(text);
        MessageBoxW(Some(hwnd), t.pcwstr(), w!("IconHarbor"), MB_OK | MB_ICONINFORMATION);
    }
}

fn confirm(hwnd: HWND, text: &str) -> bool {
    unsafe {
        let t = Wide::new(text);
        MessageBoxW(Some(hwnd), t.pcwstr(), w!("IconHarbor"), MB_YESNO | MB_ICONQUESTION) == IDYES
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

/// Compact label for the list column.
fn scope_short(s: Scope) -> &'static str {
    match s {
        Scope::Exact => tr("Exact", "精确匹配"),
        Scope::Monitors => tr("Same monitors", "同样的显示器"),
        Scope::Count => tr("Screen count", "同样的屏幕数"),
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
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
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
        let key = format!(
            "{}|{:?}|{}|{}|{:?}",
            self.disp.key(),
            matched,
            self.disp.active,
            self.disp.client,
            self.disp.monitors.iter().map(|m| m.dpi).collect::<Vec<_>>()
        );
        if key != self.key {
            self.key = key;
            self.visit = Visit::new(matched);
            log(&format!("Change {}|{}", matched.unwrap_or(-1), self.disp.topology()));
        }
        self.drive();
        self.schedule_check();
        self.refresh();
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

    /// A child finished. Returns text to show in a message box, if any.
    fn finished(&mut self, job: Job, o: Outcome) -> Option<String> {
        self.busy = None;
        let manual = job.manual();
        let mut note = None;
        if !o.ok && o.fail == Some(Fail::Arrange) {
            self.visit.issue = Some(Issue::Arrange);
        }
        match job {
            Job::Apply(_) => {
                if o.ok {
                    self.visit.watching = true;
                    self.visit.issue = None;
                    self.visit.restored = o.moved;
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
                            self.fill_list();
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
                    self.key.clear();
                    self.tick_key_only(matched);
                    self.visit.watching = true;
                    self.visit.just_saved = true;
                    self.visit.next_sample = Instant::now() + Duration::from_secs(6);
                    self.fill_list();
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

    /// Re-key the visit right after a save so restore isn't attempted on positions just saved.
    fn tick_key_only(&mut self, matched: Option<i32>) {
        self.key = format!(
            "{}|{:?}|{}|{}|{:?}",
            self.disp.key(),
            matched,
            self.disp.active,
            self.disp.client,
            self.disp.monitors.iter().map(|m| m.dpi).collect::<Vec<_>>()
        );
        self.visit = Visit::new(matched);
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
        let mut acts: Vec<(String, Action)> = Vec::new();
        let none = |title: String, detail: String| View { title, detail, name: None, actions: Vec::new() };

        if let Some(e) = &self.load_error {
            return none(
                tr("profiles.json could not be read", "无法读取 profiles.json").into(),
                trf!("{} Fix or remove the file, then restart IconHarbor.", "{} 请修复或移走这个文件后重新启动 IconHarbor。", e),
            );
        }
        match self.pause {
            Pause::Until(_, at) => {
                return View {
                    title: trf!("Paused until {}", "已暂停到 {}", clock(at)),
                    detail: tr("Icons are not restored or saved while paused.", "暂停期间不会恢复或保存图标。").into(),
                    name: None,
                    actions: vec![(tr("Resume", "继续运行").into(), Action::Resume)],
                }
            }
            Pause::Forever => {
                return View {
                    title: tr("Paused", "已暂停").into(),
                    detail: tr("Icons are not restored or saved while paused.", "暂停期间不会恢复或保存图标。").into(),
                    name: None,
                    actions: vec![(tr("Resume", "继续运行").into(), Action::Resume)],
                }
            }
            Pause::Off => {}
        }
        if !d.active {
            return none(tr("Session not active", "当前会话未激活").into(), tr("Icons will not be moved.", "图标不会被移动。").into());
        }
        if !d.supported() {
            return none(
                tr("This kind of session is not supported", "不支持这种会话").into(),
                tr("IconHarbor works in local and Remote Desktop sessions. Icons will not be moved.", "IconHarbor 只在本地和远程桌面会话中工作，图标不会被移动。").into(),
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
                name: None,
                actions: vec![
                    (tr("Turn off auto arrange", "关闭自动排列").into(), Action::ArrangeOff),
                    (tr("Check again", "重新检查").into(), Action::Recheck),
                ],
            };
        }

        if let Some(r) = self.matched() {
            let n = q(&r.label());
            let settle = Duration::from_secs(r.settle_seconds.clamp(2, 300) as u64);
            if v.held {
                return View {
                    title: trf!("Restore undone · {}", "已撤销恢复 · {}", n),
                    detail: tr("Until the screens change, icons are not restored or saved automatically.", "在屏幕再次变化之前，不会自动恢复或保存图标。").into(),
                    name: None,
                    actions: vec![(trf!("Restore {}", "恢复{}", n), Action::Restore)],
                };
            }
            match &v.issue {
                Some(Issue::Grid) => {
                    return View {
                        title: trf!("The icon grid for {} changed", "{}的图标网格变了", n),
                        detail: tr(
                            "Resolution, scaling or icon size changed, so the saved positions can't be used as they are. Your desktop was not changed.",
                            "可能是分辨率、缩放或图标大小变了，保存的位置无法直接套用。桌面没有被改动。",
                        )
                        .into(),
                        name: None,
                        actions: vec![(trf!("Update {} with current positions…", "用当前位置更新{}…", n), Action::Overwrite)],
                    }
                }
                Some(Issue::ManyMoved) => {
                    return View {
                        title: tr("Many icons moved at once", "很多图标同时移动了").into(),
                        detail: tr("IconHarbor did not save this change.", "IconHarbor 没有保存这次变化。").into(),
                        name: None,
                        actions: vec![
                            (trf!("Restore {}", "恢复{}", n), Action::Restore),
                            (tr("Keep current positions…", "保留当前位置…").into(), Action::Overwrite),
                        ],
                    }
                }
                Some(Issue::Failed(why)) => {
                    return View {
                        title: trf!("Could not restore {}", "恢复{}失败", n),
                        detail: why.clone(),
                        name: None,
                        actions: vec![
                            (tr("Try again", "重试").into(), Action::Retry),
                            (trf!("Update {} with current positions…", "用当前位置更新{}…", n), Action::Overwrite),
                        ],
                    }
                }
                _ => {}
            }
            let has_snapshot = r.snapshot_path().exists();
            if !has_snapshot && !r.first_capture && !r.grid_fallback {
                return View {
                    title: trf!("{} has no saved positions yet", "{}还没有保存图标位置", n),
                    detail: tr("Arrange your icons, then save them for these screens.", "摆好图标后，为这套屏幕保存一次。").into(),
                    name: None,
                    actions: vec![(tr("Save current positions", "保存当前位置").into(), Action::Overwrite)],
                };
            }
            if !v.watching {
                let waiting = v.since.elapsed() < settle && v.tries == 0;
                return none(
                    if waiting {
                        tr("Waiting for the screens to settle…", "等待屏幕稳定…").into()
                    } else {
                        trf!("Restoring {}…", "正在恢复{}…", n)
                    },
                    trf!("Recognised as {}. Icons are not moved until the screens are stable.", "已识别为{}。屏幕稳定前不会移动图标。", n),
                );
            }
            let mut lines = Vec::new();
            if v.just_saved {
                lines.push(tr("Protected. Small changes are saved automatically.", "已开启保护。日常的小调整会自动保存。").to_string());
            }
            let mut facts = Vec::new();
            if let Some(n) = profiles::load_snapshot(r).map(|s| s.items.len()) {
                facts.push(trf!("{} icons", "{} 个图标", n));
            }
            if let Some(t) = saved_time(r) {
                facts.push(trf!("saved {}", "{}保存", ago(t)));
            }
            if !facts.is_empty() {
                lines.push(facts.join(" · "));
            }
            if v.restored > 0 {
                lines.push(trf!("Just put {} icons back.", "刚把 {} 个图标放回了原位。", v.restored));
            }
            acts.push((tr("Restore icons", "恢复图标位置").into(), Action::Restore));
            acts.push((tr("Overwrite with current…", "用当前位置覆盖…").into(), Action::Overwrite));
            if v.undo {
                acts.push((tr("Undo restore", "撤销恢复").into(), Action::UndoRestore));
            }
            return View { title: trf!("{} · auto-save on", "{} · 自动保存已开启", n), detail: lines.join("\n"), name: None, actions: acts };
        }

        // Not registered.
        if v.since.elapsed() < Duration::from_secs(3) {
            return none(tr("Waiting for the screens to settle…", "等待屏幕稳定…").into(), tr("Icons are not moved.", "图标不会被移动。").into());
        }
        if self.ignored() {
            return View {
                title: tr("These screens are ignored", "已忽略这套屏幕").into(),
                detail: trf!("{} · IconHarbor won't move icons here.", "{} · IconHarbor 不会在这里移动图标。", d.describe()),
                name: None,
                actions: vec![(tr("Stop ignoring", "取消忽略").into(), Action::Unignore)],
            };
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
                title: trf!("These screens look like {}", "这套屏幕和{}很像", n),
                detail: trf!("{} {} is unchanged and no icons were moved.", "{}{}没有被改动，图标也没有被移动。", diff, n),
                name: Some(self.default_name()),
                actions: vec![
                    (trf!("Update {} with current positions…", "用当前位置更新{}…", n), Action::Adopt(r.id)),
                    (tr("Save as a new setup", "另存为新布局").into(), Action::SaveNew),
                    (tr("Ignore", "忽略").into(), Action::Ignore),
                ],
            };
        }
        let default_name = self.default_name();
        if self.rules.is_empty() {
            return View {
                title: tr("Save your first screen setup", "保存你的第一个屏幕布局").into(),
                detail: tr(
                    "Arrange your desktop icons the way you like on these screens, name the setup and save. When you come back to these screens, IconHarbor puts the icons back. Setups you haven't saved are never touched.",
                    "先在这套屏幕上把桌面图标摆好，起个名字再保存。以后接回这套屏幕时，IconHarbor 会自动把图标放回原位。没保存过的屏幕组合不会被改动。",
                )
                .into(),
                name: Some(default_name),
                actions: vec![(tr("Save this setup", "保存这个布局").into(), Action::SaveNew)],
            };
        }
        View {
            title: tr("New screen setup, not saved", "新的屏幕组合，还没有保存").into(),
            detail: trf!(
                "{} · Icons were not moved. Arrange your icons and save to have them restored next time.",
                "{} · 图标没有被改动。摆好图标后保存，下次接回这套屏幕时会自动恢复。",
                d.describe()
            ),
            name: Some(default_name),
            actions: vec![
                (tr("Save as a new setup", "保存为新布局").into(), Action::SaveNew),
                (tr("Ignore", "忽略").into(), Action::Ignore),
            ],
        }
    }

    /// Push the current state to the window and tray.
    fn refresh(&mut self) {
        let view = self.view();
        let h = self.hwnd;
        let busy = self.busy.as_ref().is_some_and(|j| j.manual());
        let key = format!("{}|{}|{:?}|{:?}|{}", view.title, view.detail, view.name.is_some(), view.actions, self.update_key());
        if key != self.view_key {
            let name_changed = self.view_key.split('|').nth(0) != Some(view.title.as_str());
            self.view_key = key;
            set_text(item(h, ID_TITLE), &view.title);
            set_text(item(h, ID_DETAIL), &view.detail);
            let name = item(h, ID_NAME);
            show(name, view.name.is_some());
            if let Some(n) = &view.name {
                if name_changed || get_text(name).trim().is_empty() {
                    set_text(name, n);
                }
            }
            self.actions = view.actions.iter().map(|a| a.1.clone()).collect();
            self.refresh_updates();
            for i in 0..3 {
                let b = item(h, ID_ACT + i);
                match view.actions.get(i as usize) {
                    Some((label, _)) => {
                        set_text(b, label);
                        show(b, true);
                    }
                    None => show(b, false),
                }
            }
            self.layout();
            let accent = self.matched().is_some();
            DIAGRAM.with(|dg| {
                *dg.borrow_mut() = Diagram {
                    monitors: self.disp.monitors.clone(),
                    accent,
                }
            });
            unsafe {
                let _ = InvalidateRect(Some(h), None, true);
            }
        }
        for i in 0..3 {
            enable(item(h, ID_ACT + i), !busy);
        }
        enable(item(h, ID_E_APPLY), self.busy.is_none() && self.selected.is_some());
        enable(item(h, ID_E_DELETE), self.busy.is_none() && self.selected.is_some());
        let pre = std::path::Path::new(&crate::util::data("Before.json")).exists() && self.matched().is_some_and(|r| r.allow_undo);
        show(item(h, ID_PREINSTALL), pre);

        let tip = format!("IconHarbor · {}", crate::util::clip(&view.title, 100));
        if tip != self.tip {
            self.tip = tip;
            self.tray(NIM_MODIFY);
        }
    }

    fn px(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }

    fn text_width(&self, s: &str) -> i32 {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let old = SelectObject(dc, self.fonts.normal.into());
            let w: Vec<u16> = s.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &w, &mut size);
            SelectObject(dc, old);
            ReleaseDC(Some(self.hwnd), dc);
            size.cx
        }
    }

    /// Position every control. Logical width is 560.
    fn layout(&self) {
        let h = self.hwnd;
        let m = 20;
        let width = 560;
        let inner = width - 2 * m;
        let place = |id: i32, x: i32, y: i32, w: i32, hh: i32| unsafe {
            let _ = MoveWindow(item(h, id), self.px(x), self.px(y), self.px(w), self.px(hh), true);
        };
        let mut y = 160;
        place(ID_TITLE, m, y, inner, 28);
        y += 30;
        let detail = get_text(item(h, ID_DETAIL));
        let lines = detail.lines().count().max(1) as i32;
        let wrap = (self.text_width(&detail) / self.px(inner).max(1)) as i32;
        let dh = 20 * (lines + wrap).clamp(1, 5);
        place(ID_DETAIL, m, y, inner, dh);
        y += dh + 10;
        if unsafe { IsWindowVisible(item(h, ID_NAME)).as_bool() } || self.actions.iter().any(|a| *a == Action::SaveNew) {
            place(ID_NAME, m, y, 300, 26);
            y += 34;
        }
        let mut x = m;
        for i in 0..3 {
            if let Some(_) = self.actions.get(i as usize) {
                let label = get_text(item(h, ID_ACT + i));
                let w = (self.text_width(&label) * 96 / self.dpi as i32 + 28).max(96);
                place(ID_ACT + i, x, y, w, 30);
                x += w + 8;
            }
        }
        y += 48;
        place(ID_LIST_HEAD, m, y, inner, 22);
        y += 24;
        place(ID_LIST, m, y, inner, 120);
        place(ID_EMPTY, m + 12, y + 40, inner - 24, 40);
        y += 128;
        if self.selected.is_some() {
            place(ID_L_NAME, m, y, 200, 18);
            place(ID_L_SCOPE, m + 210, y, 230, 18);
            place(ID_L_SETTLE, m + 450, y, 70, 18);
            y += 20;
            place(ID_E_NAME, m, y, 200, 26);
            place(ID_E_SCOPE, m + 210, y, 230, 300);
            place(ID_E_SETTLE, m + 450, y, 70, 26);
            y += 32;
            place(ID_E_CLIENT, m, y, 250, 26);
            place(ID_E_APPLY, m + 290, y, 110, 30);
            place(ID_E_DELETE, m + 410, y, 110, 30);
            y += 46;
        } else if !self.rules.is_empty() {
            place(ID_HINT, m, y, inner, 20);
            y += 32;
        } else {
            y += 8;
        }
        if self.offered().is_some() {
            place(ID_UPD_TEXT, m, y, inner, 20);
            y += 24;
            let mut x = m;
            for id in [ID_UPD_GO, ID_UPD_NOTES, ID_UPD_SKIP] {
                let w = (self.text_width(&get_text(item(h, id))) * 96 / self.dpi as i32 + 28).max(96);
                place(id, x, y, w, 30);
                x += w + 8;
            }
            y += 46;
        }
        place(ID_STARTUP, m, y, 170, 26);
        place(ID_FOLDER, m + 176, y, 120, 28);
        place(ID_LOG, m + 302, y, 90, 28);
        place(ID_PREINSTALL, m + 398, y, 122, 28);
        y += 36;
        place(ID_AUTO_CHECK, m, y, 290, 26);
        place(ID_CHECK_NOW, m + 302, y, 120, 28);
        place(ID_VERSION, m + 428, y + 5, inner - 428, 20);
        y += 44;
        let total = y;
        unsafe {
            let mut rc = RECT { left: 0, top: 0, right: self.px(width), bottom: self.px(total) };
            let style = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), self.dpi);
            let _ = SetWindowPos(h, None, 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = RedrawWindow(Some(h), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
        }
    }

    fn fill_list(&mut self) {
        let list = item(self.hwnd, ID_LIST);
        send(list, LVM_DELETEALLITEMS, 0, 0);
        self.list_ids.clear();
        let current = self.visit.matched;
        for (i, r) in self.rules.iter().enumerate() {
            let name = if Some(r.id) == current { format!("● {}", r.name) } else { r.name.clone() };
            let kind = if r.protocol == 2 { tr("Remote", "远程") } else { tr("Local", "本地") };
            let screens = format!("{kind} · {}", display::screens(r.count));
            let saved = saved_time(r).map(ago).unwrap_or_else(|| tr("not yet", "尚未保存").into());
            lv_insert(list, i as i32, &[&name, &screens, scope_short(r.scope()), &saved]);
            self.list_ids.push(r.id);
        }
        show(item(self.hwnd, ID_EMPTY), self.rules.is_empty());
        let sel = self.selected.and_then(|id| self.list_ids.iter().position(|x| *x == id));
        match sel {
            Some(i) => lv_select(list, i as i32),
            None => self.selected = None,
        }
        self.fill_editor();
    }

    fn fill_editor(&mut self) {
        let h = self.hwnd;
        let rule = self.selected.and_then(|id| self.rule(id)).cloned();
        let combo = item(h, ID_E_SCOPE);
        send(combo, CB_RESETCONTENT, 0, 0);
        self.scope_choices.clear();
        let has = rule.is_some();
        for id in EDITOR {
            show(item(h, id), has);
        }
        show(item(h, ID_HINT), !has && !self.rules.is_empty());
        self.layout();
        let Some(r) = rule else {
            return;
        };
        set_text(item(h, ID_E_NAME), &r.name);
        set_text(item(h, ID_E_SETTLE), &r.settle_seconds.to_string());
        self.scope_choices = if r.protocol == 2 { vec![Scope::Exact, Scope::Count] } else { vec![Scope::Exact, Scope::Monitors, Scope::Count] };
        for s in &self.scope_choices {
            let w = wide(scope_label(*s));
            send(combo, CB_ADDSTRING, 0, w.as_ptr() as isize);
        }
        let cur = self.scope_choices.iter().position(|s| *s == r.scope()).unwrap_or(0);
        send(combo, CB_SETCURSEL, cur, 0);
        let client = item(h, ID_E_CLIENT);
        show(client, r.protocol == 2);
        set_checked(client, r.client.as_deref().is_some_and(|c| !c.is_empty()));
    }

    fn select_row(&mut self) {
        let list = item(self.hwnd, ID_LIST);
        let i = send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize);
        let id = if i >= 0 { self.list_ids.get(i as usize).copied() } else { None };
        if id != self.selected {
            self.selected = id;
            self.fill_editor();
            self.refresh();
        }
    }

    /// Apply the edit panel. Returns a message for the user, if any.
    fn apply_edit(&mut self) -> Option<String> {
        let h = self.hwnd;
        let id = self.selected?;
        let name = get_text(item(h, ID_E_NAME)).trim().to_string();
        if name.is_empty() {
            return Some(tr("Enter a name.", "请输入名称。").into());
        }
        let settle: u32 = match get_text(item(h, ID_E_SETTLE)).trim().parse() {
            Ok(n) if (2..=300).contains(&n) => n,
            _ => return Some(tr("Wait time must be 2–300 seconds.", "等待时间需为 2–300 秒。").into()),
        };
        let pick = send(item(h, ID_E_SCOPE), CB_GETCURSEL, 0, 0);
        let scope = self.scope_choices.get(pick.max(0) as usize).copied().unwrap_or(Scope::Exact);
        let is_current = self.visit.matched == Some(id);
        let topo = self.disp.topology();
        let client_on = checked(item(h, ID_E_CLIENT));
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
        self.fill_list();
        self.tick();
        None
    }

    fn delete_selected(&mut self) {
        let Some(id) = self.selected else { return };
        let Some(pos) = self.rules.iter().position(|r| r.id == id) else { return };
        let r = self.rules.remove(pos);
        if self.save_rules() {
            let snap = r.snapshot_path();
            let _ = std::fs::rename(&snap, format!("{}.bak", snap.display()));
            log(&format!("Deleted setup {} {}", r.id, r.name));
        } else {
            self.rules.insert(pos, r);
        }
        self.selected = None;
        self.fill_list();
        self.tick();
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
        if u.checking.is_some() || u.downloading {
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

    /// Handles a worker result. Returns a message, and whether to offer the release page with it.
    fn release_done(&mut self, msg: ReleaseMsg) -> Option<(String, bool)> {
        let now = Instant::now();
        let current = crate::update::show(crate::update::current());
        match msg {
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
        }
    }

    /// State of the update row and the check button, for change detection.
    fn update_key(&self) -> String {
        let u = &self.updates;
        format!(
            "{:?}|{:?}|{}|{}",
            self.offered().map(|r| r.version),
            u.checking,
            u.downloading,
            u.installing.is_some()
        )
    }

    fn refresh_updates(&self) {
        let h = self.hwnd;
        let u = &self.updates;
        let offered = self.offered();
        for id in UPDATE_ROW {
            show(item(h, id), offered.is_some());
        }
        if let Some(r) = offered {
            let v = crate::update::show(r.version);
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
            set_text(item(h, ID_UPD_TEXT), &text);
            let idle = !u.downloading && u.installing.is_none();
            enable(item(h, ID_UPD_GO), idle && u.checking.is_none());
            enable(item(h, ID_UPD_SKIP), idle);
        }
        let check = item(h, ID_CHECK_NOW);
        set_text(check, if u.checking.is_some() { tr("Checking…", "正在检查…") } else { tr("Check now", "立即检查") });
        enable(check, u.checking.is_none() && !u.downloading && u.installing.is_none());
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

    fn balloon(&self, title: &str, text: &str) {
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

    /// Decide what a card button does. Confirmations happen outside the app borrow.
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
                    Plan::Start(Job::Apply(id))
                }
                None => Plan::None,
            },
            Action::Overwrite => match id {
                Some(id) => Plan::Confirm(
                    trf!(
                        "Save the current icon positions as {}? The previous positions are kept as a backup.",
                        "用当前的图标位置覆盖{}？原来的位置会保留一份备份。",
                        n
                    ),
                    Job::Save(id),
                ),
                None => Plan::None,
            },
            Action::UndoRestore => id.map_or(Plan::None, |id| Plan::Start(Job::Revert(id))),
            Action::SaveNew => {
                let name = get_text(item(self.hwnd, ID_NAME)).trim().to_string();
                if name.is_empty() {
                    unsafe {
                        let _ = SetFocus(Some(item(self.hwnd, ID_NAME)));
                    }
                    return Plan::Message(tr("Enter a name for this setup.", "请给这个布局起个名字。").into());
                }
                Plan::Start(Job::Register(name))
            }
            Action::Adopt(rid) => {
                let rn = self.rule(*rid).map(|r| q(&r.label())).unwrap_or_default();
                Plan::Confirm(
                    trf!(
                        "Use {} for these screens and save the current icon positions for it? It will stop matching its previous screens.",
                        "让{}改用这套屏幕，并保存当前的图标位置？它将不再匹配原来的屏幕。",
                        rn
                    ),
                    Job::Adopt(*rid),
                )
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

    fn tray_menu(&mut self) -> (HMENU, Vec<usize>) {
        unsafe {
            let menu = CreatePopupMenu().unwrap_or_default();
            let status = Wide::new(&crate::util::clip(&self.view().title, 60));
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
            let mut keep = vec![];
            if let Some(r) = self.matched() {
                if !self.paused() && (r.snapshot_path().exists() || r.grid_fallback) {
                    let t = Wide::new(&trf!("Restore {}", "恢复{}", q(&r.label())));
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
            keep.push(0);
            (menu, keep)
        }
    }
}

enum Plan {
    None,
    Start(Job),
    Confirm(String, Job),
    Message(String),
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

#[repr(C)]
struct LvColumn {
    mask: u32,
    fmt: i32,
    cx: i32,
    text: *const u16,
    text_max: i32,
    sub_item: i32,
    image: i32,
    order: i32,
    cx_min: i32,
    cx_default: i32,
    cx_ideal: i32,
}

#[repr(C)]
struct LvItem {
    mask: u32,
    item: i32,
    sub_item: i32,
    state: u32,
    state_mask: u32,
    text: *const u16,
    text_max: i32,
    image: i32,
    lparam: isize,
    indent: i32,
    group_id: i32,
    columns: u32,
    pu_columns: *mut u32,
    col_fmt: *mut i32,
    group: i32,
}

#[repr(C)]
struct NmListView {
    hwnd_from: HWND,
    id_from: usize,
    code: u32,
    _pad: u32,
    item: i32,
    sub_item: i32,
    new_state: u32,
    old_state: u32,
    changed: u32,
    action: POINT,
    lparam: isize,
}

const LVM_FIRST: u32 = 0x1000;
const LVM_DELETEALLITEMS: u32 = LVM_FIRST + 9;
const LVM_GETNEXTITEM: u32 = LVM_FIRST + 12;
const LVM_SETITEMSTATE: u32 = LVM_FIRST + 43;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = LVM_FIRST + 54;
const LVM_INSERTITEMW: u32 = LVM_FIRST + 77;
const LVM_INSERTCOLUMNW: u32 = LVM_FIRST + 97;
const LVM_SETITEMTEXTW: u32 = LVM_FIRST + 116;
const LVNI_SELECTED: u32 = 2;
const LVN_ITEMCHANGED: u32 = (-101i32) as u32;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_RESETCONTENT: u32 = 0x14B;
const CB_SETCURSEL: u32 = 0x14E;
const EM_SETCUEBANNER: u32 = 0x1501;

fn lv_insert(list: HWND, row: i32, cols: &[&str]) {
    let first = wide(cols[0]);
    let it = LvItem {
        mask: 1, // LVIF_TEXT
        item: row,
        sub_item: 0,
        state: 0,
        state_mask: 0,
        text: first.as_ptr(),
        text_max: 0,
        image: 0,
        lparam: 0,
        indent: 0,
        group_id: 0,
        columns: 0,
        pu_columns: std::ptr::null_mut(),
        col_fmt: std::ptr::null_mut(),
        group: 0,
    };
    let index = send(list, LVM_INSERTITEMW, 0, &it as *const _ as isize);
    for (c, text) in cols.iter().enumerate().skip(1) {
        let w = wide(text);
        let sub = LvItem { sub_item: c as i32, text: w.as_ptr(), item: index as i32, ..it };
        send(list, LVM_SETITEMTEXTW, index as usize, &sub as *const _ as isize);
    }
}

fn lv_select(list: HWND, row: i32) {
    let it = LvItem {
        mask: 8, // LVIF_STATE
        item: row,
        sub_item: 0,
        state: 3, // focused | selected
        state_mask: 3,
        text: std::ptr::null(),
        text_max: 0,
        image: 0,
        lparam: 0,
        indent: 0,
        group_id: 0,
        columns: 0,
        pu_columns: std::ptr::null_mut(),
        col_fmt: std::ptr::null_mut(),
        group: 0,
    };
    send(list, LVM_SETITEMSTATE, row as usize, &it as *const _ as isize);
}

fn make_fonts(dpi: u32) -> Fonts {
    unsafe {
        let mut ncm = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let _ = SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, ncm.cbSize, Some(&mut ncm as *mut _ as *mut c_void), 0, dpi);
        let normal = CreateFontIndirectW(&ncm.lfMessageFont);
        let mut big = ncm.lfMessageFont;
        big.lfHeight = big.lfHeight * 4 / 3;
        big.lfWeight = 600;
        Fonts { normal, title: CreateFontIndirectW(&big) }
    }
}

fn create_controls(hwnd: HWND, inst: HINSTANCE) {
    let mk = |class: PCWSTR, text: &str, style: u32, ex: u32, id: i32| unsafe {
        let t = Wide::new(text);
        let _ = CreateWindowExW(
            WINDOW_EX_STYLE(ex),
            class,
            t.pcwstr(),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
            0,
            0,
            10,
            10,
            Some(hwnd),
            Some(HMENU(id as isize as *mut c_void)),
            Some(inst),
            None,
        );
    };
    let tab = WS_TABSTOP.0;
    mk(w!("STATIC"), "", 0x80 | 0x4000, 0, ID_TITLE);
    mk(w!("STATIC"), "", 0x80, 0, ID_DETAIL);
    mk(w!("EDIT"), "", tab | 0x80, 0x200, ID_NAME);
    for i in 0..3 {
        mk(w!("BUTTON"), "", tab | if i == 0 { 1 } else { 0 }, 0, ID_ACT + i);
    }
    mk(w!("STATIC"), tr("Saved setups", "已保存的布局"), 0x80, 0, ID_LIST_HEAD);
    mk(w!("SysListView32"), "", tab | 1 | 4 | 8 | 0x8000, 0x200, ID_LIST);
    mk(
        w!("STATIC"),
        tr("No setups yet. Saved setups appear here.", "还没有保存的布局。保存后会显示在这里。"),
        0x80 | 1,
        0,
        ID_EMPTY,
    );
    mk(
        w!("STATIC"),
        tr("Select a setup to rename it or change how it is recognised.", "选中一个布局，可以改名或调整识别范围。"),
        0x80,
        0,
        ID_HINT,
    );
    mk(w!("STATIC"), tr("Name", "名称"), 0x80, 0, ID_L_NAME);
    mk(w!("STATIC"), tr("Recognise when", "识别范围"), 0x80, 0, ID_L_SCOPE);
    mk(w!("STATIC"), tr("Wait (s)", "等待（秒）"), 0x80, 0, ID_L_SETTLE);
    mk(w!("EDIT"), "", tab | 0x80, 0x200, ID_E_NAME);
    mk(w!("COMBOBOX"), "", tab | 3 | WS_VSCROLL.0, 0, ID_E_SCOPE);
    mk(w!("EDIT"), "", tab | 0x2000, 0x200, ID_E_SETTLE);
    mk(w!("BUTTON"), tr("Only from this remote computer", "仅限当前这台远程电脑"), tab | 3, 0, ID_E_CLIENT);
    mk(w!("BUTTON"), tr("Save changes", "保存修改"), tab, 0, ID_E_APPLY);
    mk(w!("BUTTON"), tr("Delete…", "删除…"), tab, 0, ID_E_DELETE);
    mk(w!("BUTTON"), tr("Start at sign-in", "开机时启动"), tab | 3, 0, ID_STARTUP);
    mk(w!("BUTTON"), tr("Data folder", "数据文件夹"), tab, 0, ID_FOLDER);
    mk(w!("BUTTON"), tr("Log", "日志"), tab, 0, ID_LOG);
    mk(w!("BUTTON"), tr("Pre-install layout", "恢复安装前布局"), tab, 0, ID_PREINSTALL);
    mk(w!("STATIC"), "", 0x80, 0, ID_UPD_TEXT);
    mk(w!("BUTTON"), tr("Update now", "立即更新"), tab, 0, ID_UPD_GO);
    mk(w!("BUTTON"), tr("What's new", "更新内容"), tab, 0, ID_UPD_NOTES);
    mk(w!("BUTTON"), tr("Skip this version", "跳过这个版本"), tab, 0, ID_UPD_SKIP);
    mk(w!("BUTTON"), tr("Check for updates automatically", "自动检查更新"), tab | 3, 0, ID_AUTO_CHECK);
    mk(w!("BUTTON"), tr("Check now", "立即检查"), tab, 0, ID_CHECK_NOW);
    mk(
        w!("STATIC"),
        &trf!("Version {}", "版本 {}", env!("CARGO_PKG_VERSION")),
        0x80 | 2,
        0,
        ID_VERSION,
    );

    let list = item(hwnd, ID_LIST);
    send(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, 0x20 | 0x10000);
    let cue = wide(tr("Setup name", "布局名称"));
    send(item(hwnd, ID_NAME), EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
}

fn set_columns(hwnd: HWND, dpi: u32) {
    let list = item(hwnd, ID_LIST);
    // Remove and re-add so widths follow DPI.
    for _ in 0..4 {
        send(list, LVM_FIRST + 28, 0, 0); // LVM_DELETECOLUMN
    }
    let cols = [
        (tr("Name", "名称"), 170),
        (tr("Screens", "屏幕"), 100),
        (tr("Recognise when", "识别范围"), 150),
        (tr("Saved", "保存时间"), 92),
    ];
    for (i, (t, w)) in cols.iter().enumerate() {
        let text = wide(t);
        let c = LvColumn {
            mask: 0x2 | 0x4, // LVCF_WIDTH | LVCF_TEXT
            fmt: 0,
            cx: w * dpi as i32 / 96,
            text: text.as_ptr(),
            text_max: 0,
            sub_item: 0,
            image: 0,
            order: 0,
            cx_min: 0,
            cx_default: 0,
            cx_ideal: 0,
        };
        send(list, LVM_INSERTCOLUMNW, i, &c as *const _ as isize);
    }
}

fn apply_fonts(hwnd: HWND, f: &Fonts) {
    unsafe extern "system" fn each(child: HWND, l: LPARAM) -> windows::core::BOOL {
        let f = &*(l.0 as *const Fonts);
        let id = GetDlgCtrlID(child);
        let font = if id == ID_TITLE { f.title } else { f.normal };
        SendMessageW(child, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        windows::core::BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(Some(hwnd), Some(each), LPARAM(f as *const _ as isize));
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let px = |v: i32| v * dpi / 96;
        let d = DIAGRAM.with(|d| d.borrow().clone());
        let area = RECT { left: px(20), top: px(16), right: px(540), bottom: px(148) };
        let bg = CreateSolidBrush(COLORREF(GetSysColor(COLOR_BTNFACE)));
        FillRect(dc, &area, bg);
        let _ = DeleteObject(bg.into());
        if !d.monitors.is_empty() {
            let minx = d.monitors.iter().map(|m| m.bounds.x).min().unwrap();
            let miny = d.monitors.iter().map(|m| m.bounds.y).min().unwrap();
            let maxx = d.monitors.iter().map(|m| m.bounds.x + m.bounds.w).max().unwrap();
            let maxy = d.monitors.iter().map(|m| m.bounds.y + m.bounds.h).max().unwrap();
            let (bw, bh) = ((maxx - minx).max(1) as f64, (maxy - miny).max(1) as f64);
            let (aw, ah) = ((area.right - area.left - px(24)) as f64, (area.bottom - area.top - px(24)) as f64);
            let s = (aw / bw).min(ah / bh);
            let ox = area.left as f64 + (area.right - area.left) as f64 / 2.0 - bw * s / 2.0;
            let oy = area.top as f64 + (area.bottom - area.top) as f64 / 2.0 - bh * s / 2.0;
            let fill = CreateSolidBrush(if d.accent { ACCENT } else { COLORREF(GetSysColor(COLOR_WINDOW)) });
            let pen = CreatePen(PS_SOLID, px(1), COLORREF(GetSysColor(COLOR_GRAYTEXT)));
            let old_b = SelectObject(dc, fill.into());
            let old_p = SelectObject(dc, pen.into());
            let font = make_fonts(dpi as u32).normal;
            let old_f = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, if d.accent { COLORREF(0x00FFFFFF) } else { COLORREF(GetSysColor(COLOR_WINDOWTEXT)) });
            for (i, m) in d.monitors.iter().enumerate() {
                let l = (ox + (m.bounds.x - minx) as f64 * s) as i32 + px(2);
                let t = (oy + (m.bounds.y - miny) as f64 * s) as i32 + px(2);
                let r = (ox + (m.bounds.x - minx + m.bounds.w) as f64 * s) as i32 - px(2);
                let b = (oy + (m.bounds.y - miny + m.bounds.h) as f64 * s) as i32 - px(2);
                let _ = RoundRect(dc, l, t, r, b, px(8), px(8));
                let mut label = format!("{}\n{}×{}", i + 1, m.bounds.w, m.bounds.h);
                if m.dpi != 96 {
                    label.push_str(&format!("
{}%", m.dpi * 100 / 96));
                }
                if m.primary {
                    label.push('\n');
                    label.push_str(tr("main", "主显示器"));
                }
                let mut text: Vec<u16> = label.encode_utf16().collect();
                let mut calc = RECT { left: l, top: t, right: r, bottom: b };
                DrawTextW(dc, &mut text, &mut calc, DT_CENTER | DT_WORDBREAK | DT_CALCRECT);
                let th = calc.bottom - calc.top;
                let mut rc = RECT { left: l, top: t + ((b - t) - th) / 2, right: r, bottom: b };
                DrawTextW(dc, &mut text, &mut rc, DT_CENTER | DT_WORDBREAK);
            }
            SelectObject(dc, old_b);
            SelectObject(dc, old_p);
            SelectObject(dc, old_f);
            let _ = DeleteObject(fill.into());
            let _ = DeleteObject(pen.into());
            let _ = DeleteObject(font.into());
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

fn open_window(hwnd: HWND) {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            // Centre on the primary work area.
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            let mut work = RECT::default();
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut _ as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
            let _ = SetWindowPos(hwnd, None, work.left + (work.right - work.left - w) / 2, work.top + (work.bottom - work.top - h) / 2, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
    }
    with_app(|a| {
        a.fill_list();
        a.visit.probed = None;
        a.tick();
    });
}

fn run_plan(hwnd: HWND, plan: Option<Plan>) {
    match plan {
        Some(Plan::Start(job)) => {
            with_app(|a| a.start(job));
        }
        Some(Plan::Confirm(text, job)) => {
            if confirm(hwnd, &text) {
                with_app(|a| a.start(job));
            }
        }
        Some(Plan::Message(text)) => message(hwnd, &text),
        _ => {}
    }
    with_app(|a| a.refresh());
}

fn command(hwnd: HWND, id: i32, code: u32) {
    match id {
        ID_ACT..=112 if code == 0 => {
            let plan = with_app(|a| {
                let act = a.actions.get((id - ID_ACT) as usize).cloned();
                act.map(|act| a.plan(&act))
            })
            .flatten();
            run_plan(hwnd, plan);
            with_app(|a| a.tick());
        }
        ID_E_APPLY if code == 0 => {
            if let Some(Some(msg)) = with_app(|a| a.apply_edit()) {
                message(hwnd, &msg);
            }
        }
        ID_E_DELETE if code == 0 => {
            let name = with_app(|a| a.selected.and_then(|id| a.rule(id)).map(|r| q(&r.label()))).flatten();
            if let Some(n) = name {
                if confirm(
                    hwnd,
                    &trf!(
                        "Delete {}? Its saved icon positions are removed too (a .bak copy is kept).",
                        "删除{}？它保存的图标位置也会一起删除（会保留 .bak 备份）。",
                        n
                    ),
                ) {
                    with_app(|a| a.delete_selected());
                }
            }
        }
        ID_STARTUP if code == 0 => {
            let want = checked(item(hwnd, ID_STARTUP));
            let other = match crate::startup::state() {
                crate::startup::State::Other(p) if want => Some(p),
                _ => None,
            };
            let ok = match other {
                Some(p) => confirm(
                    hwnd,
                    &trf!(
                        "Another copy starts at sign-in ({}). Use this copy instead?",
                        "开机时启动的是另一份 IconHarbor（{}）。改为启动这一份吗？",
                        p.display()
                    ),
                ),
                None => true,
            };
            if ok {
                if let Err(e) = crate::startup::set(want) {
                    message(hwnd, &e);
                }
            }
            set_checked(item(hwnd, ID_STARTUP), matches!(crate::startup::state(), crate::startup::State::On));
        }
        ID_UPD_GO if code == 0 => {
            with_app(|a| {
                a.download_release();
                a.refresh();
            });
        }
        ID_UPD_NOTES if code == 0 => {
            let page = with_app(|a| a.updates.found.as_ref().map(|r| r.page.clone())).flatten();
            shell_open(&page.unwrap_or_else(|| release::RELEASES.into()));
        }
        ID_UPD_SKIP if code == 0 => {
            with_app(|a| {
                if let Some(r) = &a.updates.found {
                    a.settings.skipped_update = crate::update::show(r.version);
                    log(&format!("Skipped version {}", a.settings.skipped_update));
                    profiles::save_settings(&a.settings);
                }
                a.refresh();
            });
        }
        ID_AUTO_CHECK if code == 0 => {
            let on = checked(item(hwnd, ID_AUTO_CHECK));
            with_app(|a| {
                a.settings.check_for_updates = on;
                profiles::save_settings(&a.settings);
                if on {
                    a.updates.next_check = Instant::now();
                }
            });
        }
        ID_CHECK_NOW if code == 0 => {
            with_app(|a| {
                a.check_release(true);
                a.refresh();
            });
        }
        ID_FOLDER if code == 0 => shell_open(crate::util::root().to_string_lossy().as_ref()),
        ID_LOG if code == 0 => shell_open(&crate::util::data("IconHarbor.log").to_string_lossy()),
        ID_PREINSTALL if code == 0 => {
            let id = with_app(|a| a.visit.matched).flatten();
            if let Some(id) = id {
                if confirm(
                    hwnd,
                    tr(
                        "Move icons back to where they were before IconHarbor was installed? Automatic restore and saving stop until the screens change.",
                        "把图标移回安装 IconHarbor 之前的位置？在屏幕再次变化之前，会停止自动恢复和保存。",
                    ),
                ) {
                    with_app(|a| a.start(Job::PreInstall(id)));
                }
            }
        }
        _ => {}
    }
}

fn shell_open(path: &str) {
    unsafe {
        let p = Wide::new(path);
        ShellExecuteW(None, w!("open"), p.pcwstr(), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

fn menu_command(hwnd: HWND, cmd: usize) {
    match cmd {
        M_OPEN => open_window(hwnd),
        M_RESTORE => {
            let plan = with_app(|a| a.plan(&Action::Restore));
            run_plan(hwnd, plan);
        }
        M_PAUSE_HOUR | M_PAUSE => {
            with_app(|a| {
                a.pause = if cmd == M_PAUSE {
                    Pause::Forever
                } else {
                    Pause::Until(Instant::now() + Duration::from_secs(3600), SystemTime::now() + Duration::from_secs(3600))
                };
                log("Paused");
                a.refresh();
            });
        }
        M_RESUME => {
            with_app(|a| {
                a.pause = Pause::Off;
                a.key.clear();
                a.tick();
            });
        }
        M_UPDATE => {
            open_window(hwnd);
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

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar = with_app(|a| a.taskbar_created).unwrap_or(0);
    match msg {
        WM_TIMER if wp.0 == TIMER_TICK => {
            with_app(|a| a.tick());
            LRESULT(0)
        }
        WM_CHILD_DONE => {
            loop {
                let next = with_app(|a| a.runner.rx.try_recv().ok()).flatten();
                let Some((job, outcome)) = next else { break };
                if let Some(Some(text)) = with_app(|a| a.finished(job, outcome)) {
                    message(hwnd, &text);
                }
            }
            with_app(|a| a.drive());
            LRESULT(0)
        }
        WM_TRAY => {
            let event = (lp.0 & 0xffff) as u32;
            match event {
                x if x == NIN_SELECT || x == NIN_SELECT + 1 || x == NIN_BALLOONUSERCLICK => open_window(hwnd),
                WM_CONTEXTMENU => {
                    let built = with_app(|a| a.tray_menu());
                    if let Some((menu, _)) = built {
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
            open_window(hwnd);
            LRESULT(0)
        }
        WM_RELEASE => {
            loop {
                let next = with_app(|a| a.updates.rx.try_recv().ok()).flatten();
                let Some(m) = next else { break };
                let reply = with_app(|a| {
                    let reply = a.release_done(m);
                    a.refresh();
                    reply
                })
                .flatten();
                if let Some((text, offer_page)) = reply {
                    if !offer_page {
                        message(hwnd, &text);
                    } else {
                        let ask = format!("{text}\n\n{}", tr("Open the release page to download it yourself?", "要打开发布页面手动下载吗？"));
                        if confirm(hwnd, &ask) {
                            let page = with_app(|a| a.updates.found.as_ref().map(|r| r.page.clone())).flatten();
                            shell_open(&page.unwrap_or_else(|| release::RELEASES.into()));
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_EXIT_FOR_UPDATE => {
            log("Exiting for an update");
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as i32;
            let code = ((wp.0 >> 16) & 0xffff) as u32;
            command(hwnd, id, code);
            LRESULT(0)
        }
        WM_NOTIFY => {
            let nm = &*(lp.0 as *const NmListView);
            if nm.id_from == ID_LIST as usize && nm.code == LVN_ITEMCHANGED && nm.changed & 8 != 0 {
                with_app(|a| a.select_row());
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let dc = HDC(wp.0 as *mut c_void);
            SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
            let id = GetDlgCtrlID(HWND(lp.0 as *mut c_void));
            let grey = id == ID_EMPTY || id == ID_HINT || id == ID_VERSION;
            SetTextColor(dc, COLORREF(GetSysColor(if grey { COLOR_GRAYTEXT } else { COLOR_WINDOWTEXT })));
            LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
        }
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xffff) as u32;
            let rc = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            with_app(|a| {
                a.dpi = dpi;
                a.fonts = make_fonts(dpi);
                apply_fonts(hwnd, &a.fonts);
                set_columns(hwnd, dpi);
                a.view_key.clear();
                a.fill_list();
                a.refresh();
            });
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            with_app(|a| a.tick());
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            with_app(|_| {
                let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            });
            log("Exited");
            PostQuitMessage(0);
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
                let _ = PostMessageW(Some(h), WM_SHOW_MAIN, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // Only the tray instance may remove the download; a second launch could race the installer.
        release::cleanup();
        crate::shell::init_com();
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_STANDARD_CLASSES | ICC_LISTVIEW_CLASSES };
        let _ = InitCommonControlsEx(&icc);
        let inst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let res = PCWSTR(1 as *const u16);
        let big = LoadIconMetric(Some(inst), res, LIM_LARGE).unwrap_or_default();
        let small = LoadIconMetric(Some(inst), res, LIM_SMALL).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hIcon: big,
            hIconSm: small,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut c_void),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let title = Wide::new("IconHarbor");
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, title.pcwstr(), style, CW_USEDEFAULT, CW_USEDEFAULT, 600, 700, None, None, Some(inst), None) else {
            return;
        };
        create_controls(hwnd, inst);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let fonts = make_fonts(dpi);
        apply_fonts(hwnd, &fonts);
        set_columns(hwnd, dpi);

        let mut app = App {
            hwnd,
            dpi,
            fonts,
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
            list_ids: Vec::new(),
            selected: None,
            scope_choices: Vec::new(),
            tip: "IconHarbor".into(),
            icon_small: small,
            load_error: None,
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
                }
            },
        };
        app.reload_rules();
        app.tray(NIM_ADD);
        let first = app.rules.is_empty();
        APP.with(|c| *c.borrow_mut() = Some(app));
        with_app(|a| {
            a.tick();
            a.fill_list();
        });
        set_checked(item(hwnd, ID_STARTUP), matches!(crate::startup::state(), crate::startup::State::On));
        let auto = with_app(|a| a.settings.check_for_updates).unwrap_or(true);
        set_checked(item(hwnd, ID_AUTO_CHECK), auto);
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
        log(&format!("Started {}", env!("CARGO_PKG_VERSION")));
        if let Some((title, text)) = crate::update::notice() {
            with_app(|a| a.balloon(&title, &text));
        }
        if first {
            open_window(hwnd);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        APP.with(|c| *c.borrow_mut() = None);
        let _ = mutex;
    }
}
