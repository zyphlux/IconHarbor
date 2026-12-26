//! "Start at sign-in" through a shortcut in the Startup folder (same file the C# version used).

use std::path::PathBuf;

use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

pub fn link_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    appdata.join(r"Microsoft\Windows\Start Menu\Programs\Startup\IconHarbor.lnk")
}

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// Target of the existing shortcut, if any.
fn target() -> Option<PathBuf> {
    let path = link_path();
    if !path.exists() {
        return None;
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        Some(PathBuf::from(crate::util::from_wide(&buf)))
    }
}

pub enum State {
    Off,
    /// Points at this executable.
    On,
    /// Points at another copy that still exists.
    Other(PathBuf),
}

pub fn state() -> State {
    match target() {
        None if !link_path().exists() => State::Off,
        None => State::Other(PathBuf::new()),
        Some(t) if same(&t, &exe()) => State::On,
        // The old copy was moved or deleted: take the shortcut over.
        Some(t) if !t.exists() => {
            if write().is_ok() {
                crate::util::log("Repaired sign-in shortcut");
                State::On
            } else {
                State::Other(t)
            }
        }
        Some(t) => State::Other(t),
    }
}

fn same(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn write() -> windows::core::Result<()> {
    let exe = exe();
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        if let Some(dir) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
        }
        link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(link_path().as_os_str()), true)
    }
}

pub fn set(on: bool) -> Result<(), String> {
    if on {
        write().map_err(|e| e.message())
    } else {
        std::fs::remove_file(link_path()).map_err(|e| e.to_string())
    }
}
