//! Paths, logging, atomic file replacement and string helpers.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACE_FILE_FLAGS};

/// `%LOCALAPPDATA%\IconHarbor`, shared by every copy of the program under this account.
pub fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        // Testing aid: run against a separate data folder.
        if let Some(home) = std::env::var_os("ICONHARBOR_HOME") {
            return PathBuf::from(home);
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir());
        base.join("IconHarbor")
    })
}

pub fn data(name: &str) -> PathBuf {
    root().join(name)
}

pub fn log(message: &str) {
    let path = data("IconHarbor.log");
    if fs::metadata(&path).map(|m| m.len() > 300_000).unwrap_or(false) {
        let _ = fs::copy(&path, data("IconHarbor.log.old"));
        let _ = fs::write(&path, "");
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {}", now_stamp(), message.trim());
    }
}

/// Local time as `YYYY-MM-DDTHH:MM:SS`, matching the old log format.
pub fn now_stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Write `text` through a temporary file. An existing file is kept as `<path>.bak`.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, text)?;
    if path.exists() {
        let bak = PathBuf::from(format!("{}.bak", path.display()));
        let ok = unsafe {
            ReplaceFileW(
                &HSTRING::from(path.as_os_str()),
                &HSTRING::from(tmp.as_os_str()),
                &HSTRING::from(bak.as_os_str()),
                REPLACE_FILE_FLAGS(0),
                None,
                None,
            )
        };
        if let Err(e) = ok {
            let _ = fs::remove_file(&tmp);
            return Err(std::io::Error::other(e.message()));
        }
        Ok(())
    } else {
        fs::rename(&tmp, path)
    }
}

pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    write_atomic(path, &text)
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Keeps a NUL-terminated UTF-16 buffer alive for the duration of a call.
pub struct Wide(Vec<u16>);
impl Wide {
    pub fn new(s: &str) -> Self {
        Wide(wide(s))
    }
    pub fn pcwstr(&self) -> PCWSTR {
        PCWSTR(self.0.as_ptr())
    }
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Truncate to at most `max` characters, adding an ellipsis.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
