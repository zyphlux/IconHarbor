//! Running a newer download updates the installed copy instead of starting a second one.
//!
//! The installed copy is the one already running (any version, including the C# build), or else
//! the target of the "Start at sign-in" shortcut. When this executable is newer, the old process
//! is stopped, its file is replaced in place (so the path and the shortcut stay the same) and the
//! updated copy is started. Saved layouts live in the data folder and are not touched.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, PostMessageW};

use crate::i18n::tr;
use crate::util::{from_wide, log, Wide};

/// Environment variable that tells the restarted copy which version it replaced.
pub const UPDATED_FROM: &str = "ICONHARBOR_UPDATED_FROM";

pub type Version = (u16, u16, u16);

pub fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION"))
}

pub fn parse(s: &str) -> Version {
    let mut it = s.split('.').map(|p| p.trim().parse::<u16>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

pub fn show(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// File version of an executable; `0.0.0` when it has none (the C# build and early Rust builds).
pub fn file_version(path: &Path) -> Version {
    let p = Wide::new(&path.to_string_lossy());
    unsafe {
        let size = GetFileVersionInfoSizeW(p.pcwstr(), None);
        if size == 0 {
            return (0, 0, 0);
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(p.pcwstr(), None, size, buf.as_mut_ptr() as *mut _).is_err() {
            return (0, 0, 0);
        }
        let mut info: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let root = Wide::new("\\");
        if !VerQueryValueW(buf.as_ptr() as *const _, root.pcwstr(), &mut info, &mut len).as_bool()
            || info.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return (0, 0, 0);
        }
        let fixed = &*(info as *const VS_FIXEDFILEINFO);
        ((fixed.dwFileVersionMS >> 16) as u16, (fixed.dwFileVersionMS & 0xffff) as u16, (fixed.dwFileVersionLS >> 16) as u16)
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

struct Running {
    pid: u32,
    path: PathBuf,
}

fn session_of(pid: u32) -> Option<u32> {
    let mut s = 0u32;
    unsafe { ProcessIdToSessionId(pid, &mut s).ok()? };
    Some(s)
}

fn image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

/// Tray instances of IconHarbor in this session, excluding this process. Child processes (which
/// run one engine command for a tray instance) are skipped.
fn running(me: &Path) -> Vec<Running> {
    let name = me.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let own = unsafe { GetCurrentProcessId() };
    let Some(session) = session_of(own) else { return Vec::new() };
    let mut all: Vec<(u32, u32)> = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return Vec::new() };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let exe = from_wide(&e.szExeFile);
            if exe.eq_ignore_ascii_case(&name) || exe.eq_ignore_ascii_case("IconHarbor.exe") {
                all.push((e.th32ProcessID, e.th32ParentProcessID));
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    let pids: Vec<u32> = all.iter().map(|a| a.0).collect();
    all.iter()
        .filter(|(pid, parent)| *pid != own && !pids.contains(parent) && session_of(*pid) == Some(session))
        .filter_map(|(pid, _)| Some(Running { pid: *pid, path: image_path(*pid)? }))
        .collect()
}

/// The tray window of a Rust instance, if `pid` has one.
fn window_of(pid: u32) -> Option<HWND> {
    unsafe {
        let mut prev: Option<HWND> = None;
        loop {
            let h = FindWindowExW(None, prev, crate::app::CLASS, PCWSTR::null()).ok()?;
            let mut owner = 0u32;
            GetWindowThreadProcessId(h, Some(&mut owner));
            if owner == pid {
                return Some(h);
            }
            prev = Some(h);
        }
    }
}

fn wait(h: HANDLE, ms: u32) -> bool {
    unsafe { WaitForSingleObject(h, ms) == WAIT_OBJECT_0 }
}

/// Asks an instance to exit and stops it if it does not.
fn stop(p: &Running) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, p.pid).map_err(|e| e.message())?;
        let window = window_of(p.pid);
        if let Some(w) = window {
            let _ = PostMessageW(Some(w), crate::app::WM_EXIT_FOR_UPDATE, WPARAM(0), LPARAM(0));
        }
        let mut done = window.is_some() && wait(h, 5000);
        if !done {
            // Older builds have no exit message. Remove the tray icon first so no ghost remains.
            if let Some(w) = window {
                let nid = NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: w, uID: 1, ..Default::default() };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            let _ = TerminateProcess(h, 0);
            done = wait(h, 5000);
        }
        let _ = CloseHandle(h);
        if done {
            Ok(())
        } else {
            Err(tr("The running copy did not exit.", "正在运行的旧版没有退出。").to_string())
        }
    }
}

fn old_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// Replaces `target` with `me`. A running executable can be renamed but not overwritten, so the
/// old file moves aside first (child processes may still be using it) and is put back on failure.
fn replace(target: &Path, me: &Path) -> Result<(), String> {
    let old = old_path(target);
    let _ = std::fs::remove_file(&old);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match std::fs::rename(target, &old) {
            Ok(()) => break,
            Err(e) if Instant::now() > deadline => return Err(e.to_string()),
            Err(_) => std::thread::sleep(Duration::from_millis(300)),
        }
    }
    if let Err(e) = std::fs::copy(me, target) {
        let _ = std::fs::remove_file(target);
        let _ = std::fs::rename(&old, target);
        return Err(e.to_string());
    }
    // The old file is deleted now, or by the updated copy once nothing uses it any more.
    let _ = std::fs::remove_file(&old);
    Ok(())
}

/// Deletes a leftover `.old` file next to this executable.
pub fn cleanup() {
    if let Ok(me) = std::env::current_exe() {
        let old = old_path(&me);
        if old.exists() && std::fs::remove_file(&old).is_ok() {
            log("Removed the previous version");
        }
    }
}

pub enum Outcome {
    /// Nothing to update; start normally.
    None,
    /// The installed copy was updated and started; this process should exit.
    Updated,
    /// The update failed; the reason is shown to the user and this copy starts normally.
    Failed(String),
}

/// Checks for an older installed copy and updates it.
pub fn take_over() -> Outcome {
    if std::env::var_os("ICONHARBOR_HOME").is_some() {
        return Outcome::None;
    }
    let Ok(me) = std::env::current_exe() else { return Outcome::None };
    let mine = current();
    let instances = running(&me);
    let target = match instances.first() {
        Some(r) => r.path.clone(),
        None => match crate::startup::state() {
            crate::startup::State::Other(t) if t.exists() => t,
            _ => return Outcome::None,
        },
    };
    if same(&target, &me) {
        return Outcome::None;
    }
    let installed = file_version(&target);
    if installed >= mine {
        return Outcome::None;
    }
    log(&format!("Updating {} from {} to {}", target.display(), show(installed), show(mine)));
    for r in &instances {
        if let Err(e) = stop(r) {
            log(&format!("Update failed: {e}"));
            return Outcome::Failed(e);
        }
    }
    if let Err(e) = replace(&target, &me) {
        log(&format!("Update failed: {e}"));
        return Outcome::Failed(crate::trf!(
            "Could not replace {}: {}\n\nThis copy will run from its current folder instead.",
            "无法替换 {}：{}\n\n这一份会改为从当前文件夹运行。",
            target.display(),
            e
        ));
    }
    let started = std::process::Command::new(&target)
        .current_dir(target.parent().unwrap_or(Path::new(".")))
        .env(UPDATED_FROM, show(installed))
        .spawn();
    match started {
        Ok(_) => Outcome::Updated,
        Err(e) => {
            log(&format!("Could not start the updated copy: {e}"));
            Outcome::None
        }
    }
}

/// Balloon text for the restarted copy, if it was just updated.
pub fn notice() -> Option<(String, String)> {
    let from = std::env::var(UPDATED_FROM).ok()?;
    std::env::remove_var(UPDATED_FROM);
    let to = show(current());
    let title = tr("IconHarbor updated", "IconHarbor 已更新").to_string();
    let text = if parse(&from) == (0, 0, 0) {
        crate::trf!("Now running version {}. Your saved setups are unchanged.", "现在运行的是 {} 版。保存的布局都还在。", to)
    } else {
        crate::trf!("Updated from {} to {}. Your saved setups are unchanged.", "已从 {} 更新到 {}。保存的布局都还在。", from, to)
    };
    Some((title, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse("2.0.0"), (2, 0, 0));
        assert!(parse("2.0.1") > parse("2.0.0"));
        assert!(parse("10.0.0") > parse("9.9.9"));
        assert!(parse("") < current());
        assert_eq!(show(parse("2.1.3")), "2.1.3");
    }
}
