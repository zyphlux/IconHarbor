//! Looks up the latest GitHub release and downloads its executable.
//!
//! Uses WinHTTP, so the system proxy and TLS settings apply and no HTTP library is bundled. The
//! download is checked against the size and SHA-256 digest GitHub reports and against the file
//! version embedded in the executable before it is run. Running it hands over to
//! `update::take_over`, which replaces the installed copy in place.

use std::ffi::c_void;
use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

use crate::i18n::tr;
use crate::update::{self, Version};
use crate::util::{data, Wide};

const HOST: &str = "api.github.com";
const LATEST: &str = "/repos/zyphlux/IconHarbor/releases/latest";
const DOWNLOADS: &str = "https://github.com/zyphlux/IconHarbor/releases/download/";
pub const RELEASES: &str = "https://github.com/zyphlux/IconHarbor/releases/latest";
const ASSET: &str = "IconHarbor.exe";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The release page, for "What's new".
    pub page: String,
    /// The executable asset; `None` when the release has no `IconHarbor.exe`.
    pub asset: Option<Asset>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

/// Owns a WinHTTP handle.
struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void, what: &str) -> Result<Handle, String> {
        if h.is_null() {
            Err(format!("{what}: {}", windows::core::Error::from_thread().message()))
        } else {
            Ok(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn os_error(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {}", e.message())
}

/// GET an HTTPS URL and return the body, following redirects. Bodies over `limit` bytes fail.
fn get(url: &str, accept: &str, limit: usize) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("Only HTTPS is allowed")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let agent = Wide::new(&format!("IconHarbor/{}", env!("CARGO_PKG_VERSION")));
    let host = Wide::new(host);
    let path = Wide::new(path);
    let verb = Wide::new("GET");
    unsafe {
        let session = Handle::new(
            WinHttpOpen(agent.pcwstr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0),
            "WinHttpOpen",
        )?;
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 30_000).map_err(|e| os_error("WinHttpSetTimeouts", e))?;
        let connect = Handle::new(WinHttpConnect(session.0, host.pcwstr(), INTERNET_DEFAULT_HTTPS_PORT, 0), "WinHttpConnect")?;
        let request = Handle::new(
            WinHttpOpenRequest(connect.0, verb.pcwstr(), path.pcwstr(), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE),
            "WinHttpOpenRequest",
        )?;
        let headers: Vec<u16> = format!("Accept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28").encode_utf16().collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(|e| os_error("WinHttpSendRequest", e))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| os_error("WinHttpReceiveResponse", e))?;

        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|e| os_error("WinHttpQueryHeaders", e))?;
        match status {
            200 => {}
            403 | 429 => return Err(tr("GitHub is limiting requests. Try again later.", "GitHub 暂时限制了访问次数，请稍后再试。").into()),
            404 => return Err(tr("No release was found on GitHub.", "GitHub 上没有找到发布的版本。").into()),
            s => return Err(format!("HTTP {s}")),
        }

        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0u32;
            WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read)
                .map_err(|e| os_error("WinHttpReadData", e))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            if body.len() > limit {
                return Err(tr("The download is larger than expected.", "下载的文件比预期的大。").into());
            }
        }
        Ok(body)
    }
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Reads the JSON of `GET /releases/latest`.
fn parse_release(text: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("The release has no tag")?;
    let version = update::parse(tag.trim().trim_start_matches(['v', 'V']));
    if version == (0, 0, 0) {
        return Err(format!("Unrecognised release tag {tag}"));
    }
    let page = v["html_url"].as_str().filter(|u| u.starts_with("https://github.com/")).unwrap_or(RELEASES).to_string();
    let asset = v["assets"].as_array().into_iter().flatten().find_map(|a| {
        let name = a["name"].as_str()?;
        let url = a["browser_download_url"].as_str()?;
        // Only accept this repository's own release downloads.
        if !name.eq_ignore_ascii_case(ASSET) || !url.starts_with(DOWNLOADS) {
            return None;
        }
        let sha256 = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).and_then(hex32);
        Some(Asset { url: url.to_string(), size: a["size"].as_u64()?, sha256 })
    });
    Ok(Release { version, page, asset })
}

/// The latest release, if it is newer than this copy.
pub fn check() -> Result<Option<Release>, String> {
    let body = get(&format!("https://{HOST}{LATEST}"), "application/vnd.github+json", 2 << 20)?;
    let r = parse_release(&String::from_utf8_lossy(&body))?;
    Ok((r.version > update::current()).then_some(r))
}

/// Folder the new version is downloaded to; removed once an updated copy has started.
fn folder() -> PathBuf {
    data("Update")
}

fn sha256(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut out) };
    status.is_ok().then_some(out)
}

/// Downloads and verifies the release executable. Returns its path.
pub fn download(r: &Release) -> Result<PathBuf, String> {
    let asset = r.asset.as_ref().ok_or(tr("This release has no IconHarbor.exe to download.", "这个版本没有可下载的 IconHarbor.exe。"))?;
    let bytes = get(&asset.url, "application/octet-stream", (asset.size as usize).max(1) + 1)?;
    let damaged = || tr("The downloaded file is damaged. Try again later.", "下载的文件已损坏，请稍后再试。").to_string();
    if bytes.len() as u64 != asset.size {
        return Err(damaged());
    }
    if let Some(want) = asset.sha256 {
        if sha256(&bytes) != Some(want) {
            return Err(damaged());
        }
    }
    let dir = folder();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(ASSET);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let got = update::file_version(&path);
    if got != r.version {
        let _ = std::fs::remove_file(&path);
        crate::util::log(&format!("Downloaded file reports version {}, expected {}", update::show(got), update::show(r.version)));
        return Err(damaged());
    }
    Ok(path)
}

/// Removes a finished download, unless this copy is running from it.
pub fn cleanup() {
    let dir = folder();
    if !dir.exists() {
        return;
    }
    let me = std::env::current_exe().unwrap_or_default();
    if me.starts_with(&dir) {
        return;
    }
    if std::fs::remove_dir_all(&dir).is_ok() {
        crate::util::log("Removed the downloaded update");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"tag_name":"v2.3.1","html_url":"https://github.com/zyphlux/IconHarbor/releases/tag/v2.3.1",
        "assets":[{"name":"notes.txt","size":3,"browser_download_url":"https://github.com/zyphlux/IconHarbor/releases/download/v2.3.1/notes.txt"},
        {"name":"IconHarbor.exe","size":650240,"digest":"sha256:adc05673aa12b924233c5e09cfbaca9032461b0b7d758de2ab1de63f69a61b9b",
         "browser_download_url":"https://github.com/zyphlux/IconHarbor/releases/download/v2.3.1/IconHarbor.exe"}]}"#;

    #[test]
    fn reads_release() {
        let r = parse_release(SAMPLE).unwrap();
        assert_eq!(r.version, (2, 3, 1));
        let a = r.asset.unwrap();
        assert_eq!(a.size, 650240);
        assert!(a.url.ends_with("/v2.3.1/IconHarbor.exe"));
        assert_eq!(a.sha256.unwrap()[0], 0xad);
    }

    #[test]
    fn rejects_foreign_downloads() {
        let text = SAMPLE.replace("https://github.com/zyphlux/IconHarbor/releases/download/v2.3.1/IconHarbor.exe", "https://example.com/IconHarbor.exe");
        assert!(parse_release(&text).unwrap().asset.is_none());
        assert!(parse_release(r#"{"tag_name":"latest"}"#).is_err());
    }

    #[test]
    fn hashes() {
        let empty = hex32("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855").unwrap();
        assert_eq!(sha256(b""), Some(empty));
        assert!(hex32("zz").is_none());
    }

    /// Talks to GitHub. Run with `ICONHARBOR_HOME` set to a scratch folder and `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_latest() {
        let body = get(&format!("https://{HOST}{LATEST}"), "application/vnd.github+json", 2 << 20).unwrap();
        let r = parse_release(&String::from_utf8_lossy(&body)).unwrap();
        assert!(r.version >= (2, 0, 0));
        let path = download(&r).unwrap();
        assert_eq!(update::file_version(&path), r.version);
        let _ = std::fs::remove_dir_all(folder());
    }
}
