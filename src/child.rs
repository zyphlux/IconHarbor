//! Runs engine commands in a child copy of this executable, off the UI thread.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::engine::{Fail, Outcome};

pub const WM_CHILD_DONE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Apply(i32),
    Save(i32),
    Register(String),
    Adopt(i32),
    Revert(i32),
    PreInstall(i32),
    Sample(i32, Option<u64>),
    Probe,
    ArrangeOff,
}

impl Job {
    fn args(&self) -> Vec<String> {
        match self {
            Job::Apply(id) => vec!["apply".into(), id.to_string()],
            Job::Save(id) => vec!["save".into(), id.to_string()],
            Job::Register(name) => vec!["register".into(), name.clone()],
            Job::Adopt(id) => vec!["adopt".into(), id.to_string()],
            Job::Revert(id) => vec!["revert".into(), id.to_string()],
            Job::PreInstall(id) => vec!["undo".into(), id.to_string()],
            Job::Sample(id, None) => vec!["sample".into(), id.to_string()],
            Job::Sample(id, Some(h)) => vec!["sample".into(), id.to_string(), h.to_string()],
            Job::Probe => vec!["probe".into()],
            Job::ArrangeOff => vec!["arrange-off".into()],
        }
    }

    /// Jobs the user asked for, as opposed to background checks.
    pub fn manual(&self) -> bool {
        !matches!(self, Job::Sample(..) | Job::Probe)
    }
}

pub struct Runner {
    tx: Sender<(Job, Outcome)>,
    pub rx: Receiver<(Job, Outcome)>,
}

impl Runner {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Runner { tx, rx }
    }

    /// Start `job` and post `WM_CHILD_DONE` to `hwnd` when it finishes.
    pub fn start(&self, job: Job, hwnd: HWND) {
        let tx = self.tx.clone();
        let hwnd_raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            let outcome = run(&job);
            let _ = tx.send((job, outcome));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd_raw as _)), WM_CHILD_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }
}

fn failed(f: Fail, detail: &str) -> Outcome {
    Outcome { ok: false, fail: Some(f), detail: detail.into(), ..Default::default() }
}

fn run(job: &Job) -> Outcome {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return failed(Fail::Other, &e.to_string()),
    };
    let mut child = match Command::new(exe)
        .args(job.args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return failed(Fail::Other, &e.to_string()),
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > Duration::from_secs(20) => {
                let _ = child.kill();
                let _ = child.wait();
                crate::util::log(&format!("{:?} timed out", job));
                return failed(Fail::Timeout, "timed out");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return failed(Fail::Other, &e.to_string()),
        }
    }
    let mut out = String::new();
    if let Some(mut s) = child.stdout.take() {
        let _ = s.read_to_string(&mut out);
    }
    serde_json::from_str(out.trim()).unwrap_or_else(|_| failed(Fail::Other, "no result"))
}
