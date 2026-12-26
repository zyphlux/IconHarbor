//! The display fingerprint. The topology string matches the format written by the C# version
//! (`{X=..,Y=..,Width=..,Height=..}True<MODEL>;...`) so existing profiles keep matching.

use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::RemoteDesktop::{
    WTSClientName, WTSClientProtocolType, WTSConnectState, WTSFreeMemory,
    WTSQuerySessionInformationW, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_INFO_CLASS,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

use crate::util::from_wide;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn from(r: RECT) -> Self {
        Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
    /// .NET `Rectangle.ToString()`.
    pub fn legacy(&self) -> String {
        format!("{{X={},Y={},Width={},Height={}}}", self.x, self.y, self.w, self.h)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub bounds: Rect,
    pub work: Rect,
    pub primary: bool,
    pub model: String,
    pub dpi: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    /// Session is connected and active (WTSActive).
    pub active: bool,
    /// 0 = local console, 2 = RDP, anything else is unsupported.
    pub protocol: i32,
    pub client: String,
    /// Sorted by bounds X, then Y.
    pub monitors: Vec<Monitor>,
}

impl Display {
    pub fn read() -> Display {
        let mut monitors = enum_monitors();
        monitors.sort_by_key(|m| (m.bounds.x, m.bounds.y));
        let protocol = query_int(WTSClientProtocolType).unwrap_or(-1);
        Display {
            active: query_int(WTSConnectState) == Some(0),
            protocol,
            client: if protocol == 2 { query_string(WTSClientName) } else { String::new() },
            monitors,
        }
    }

    pub fn supported(&self) -> bool {
        self.active && (self.protocol == 0 || self.protocol == 2) && self.primary().is_some()
    }

    pub fn primary(&self) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.primary)
    }

    pub fn count(&self) -> usize {
        self.monitors.len()
    }

    pub fn topology(&self) -> String {
        topology_of(&self.monitors)
    }

    /// Sorted monitor models.
    pub fn models(&self) -> Vec<String> {
        let mut v: Vec<String> = self.monitors.iter().map(|m| m.model.clone()).collect();
        v.sort();
        v
    }

    /// Key that identifies an unregistered setup, e.g. for "ignore".
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.protocol, self.count(), self.topology())
    }

    /// Short human description: "2 screens · 3840×2160 + 1600×2560".
    pub fn describe(&self) -> String {
        let sizes: Vec<String> =
            self.monitors.iter().map(|m| format!("{}×{}", m.bounds.w, m.bounds.h)).collect();
        let kind = if self.protocol == 2 { crate::i18n::tr("Remote", "远程") } else { "" };
        let count = screens(self.count());
        let lead = if kind.is_empty() { count } else { format!("{kind} · {count}") };
        format!("{lead} · {}", sizes.join(" + "))
    }
}

/// "1 screen", "2 screens", "2 块屏幕".
pub fn screens(n: usize) -> String {
    if crate::i18n::is_zh() {
        format!("{n} 块屏幕")
    } else if n == 1 {
        "1 screen".to_string()
    } else {
        format!("{n} screens")
    }
}

pub fn topology_of(monitors: &[Monitor]) -> String {
    monitors
        .iter()
        .map(|m| format!("{}{}{}", m.work.legacy(), if m.primary { "True" } else { "False" }, m.model))
        .collect::<Vec<_>>()
        .join(";")
}

/// One monitor entry parsed back from a legacy topology string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopoEntry {
    pub work: Rect,
    pub primary: bool,
    pub model: String,
}

pub fn parse_topology(s: &str) -> Option<Vec<TopoEntry>> {
    let mut out = Vec::new();
    for part in s.split(';') {
        let close = part.find('}')?;
        let inner = part.get(1..close)?;
        let mut nums = [0i32; 4];
        for (i, field) in inner.split(',').enumerate() {
            nums[i] = field.split('=').nth(1)?.parse().ok()?;
            if i >= 3 {
                break;
            }
        }
        let rest = &part[close + 1..];
        let (primary, model) = if let Some(m) = rest.strip_prefix("True") {
            (true, m)
        } else if let Some(m) = rest.strip_prefix("False") {
            (false, m)
        } else {
            return None;
        };
        out.push(TopoEntry {
            work: Rect { x: nums[0], y: nums[1], w: nums[2], h: nums[3] },
            primary,
            model: model.to_string(),
        });
    }
    Some(out)
}

fn enum_monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = &mut *(data.0 as *mut Vec<HMONITOR>);
        list.push(h);
        BOOL(1)
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut handles as *mut _ as isize));
    }
    handles
        .into_iter()
        .filter_map(|h| unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(h, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
                return None;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            Some(Monitor {
                bounds: Rect::from(info.monitorInfo.rcMonitor),
                work: Rect::from(info.monitorInfo.rcWork),
                primary: info.monitorInfo.dwFlags & 1 != 0,
                model: model_of(&info.szDevice),
                dpi: dx,
            })
        })
        .collect()
}

/// Monitor model from the PnP id, e.g. `MONITOR\DEL4321\{...}` → `DEL4321`. `?` when unknown.
fn model_of(device: &[u16]) -> String {
    unsafe {
        let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        let mut i = 0;
        while EnumDisplayDevicesW(PCWSTR(device.as_ptr()), i, &mut dd, 0).as_bool() {
            let id = from_wide(&dd.DeviceID);
            if dd.StateFlags.0 & 1 != 0 && id.contains('\\') {
                return id.split('\\').nth(1).unwrap_or("?").to_uppercase();
            }
            i += 1;
        }
    }
    "?".to_string()
}

fn query_raw(class: WTS_INFO_CLASS) -> Option<Vec<u8>> {
    unsafe {
        let mut buf = PWSTR::null();
        let mut bytes = 0u32;
        WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), WTS_CURRENT_SESSION, class, &mut buf, &mut bytes).ok()?;
        let data = std::slice::from_raw_parts(buf.0 as *const u8, bytes as usize).to_vec();
        WTSFreeMemory(buf.0 as _);
        Some(data)
    }
}

fn query_int(class: WTS_INFO_CLASS) -> Option<i32> {
    let d = query_raw(class)?;
    match d.len() {
        2 => Some(i16::from_le_bytes([d[0], d[1]]) as i32),
        n if n >= 4 => Some(i32::from_le_bytes([d[0], d[1], d[2], d[3]])),
        _ => None,
    }
}

fn query_string(class: WTS_INFO_CLASS) -> String {
    let Some(d) = query_raw(class) else { return String::new() };
    let units: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    from_wide(&units)
}

/// How a new setup differs from a saved rule's topology, for the "looks like" card.
pub fn difference(saved: &[TopoEntry], now: &[Monitor]) -> String {
    use crate::i18n::tr;
    if saved.len() != now.len() {
        return tr("The number of screens changed.", "屏幕数量变了。").to_string();
    }
    let saved_primary = saved.iter().position(|e| e.primary);
    let now_primary = now.iter().position(|m| m.primary);
    let mut models_saved: Vec<&str> = saved.iter().map(|e| e.model.as_str()).collect();
    let mut models_now: Vec<&str> = now.iter().map(|m| m.model.as_str()).collect();
    let same_order = models_saved == models_now;
    models_saved.sort();
    models_now.sort();
    if saved_primary.map(|i| &saved[i].model) != now_primary.map(|i| &now[i].model) {
        return tr("The main display changed.", "主显示器换了。").to_string();
    }
    if !same_order {
        return tr("The screens are arranged in a different order.", "屏幕的排列顺序变了。").to_string();
    }
    let n = now.len();
    for (i, (e, m)) in saved.iter().zip(now).enumerate() {
        if e.work != m.work {
            let which = screen_name(i, n);
            if e.work.w != m.work.w || e.work.h != m.work.h {
                return crate::trf!(
                    "{} changed from {}×{} to {}×{} (resolution, scaling or taskbar).",
                    "{}从 {}×{} 变成了 {}×{}（分辨率、缩放或任务栏变了）。",
                    which, e.work.w, e.work.h, m.work.w, m.work.h
                );
            }
            return crate::trf!("{} moved to a different position.", "{}的位置变了。", which);
        }
    }
    tr("Some display details changed.", "显示设置有些变化。").to_string()
}

fn screen_name(i: usize, n: usize) -> String {
    use crate::i18n::tr;
    match (n, i) {
        (1, _) => tr("The screen", "屏幕").to_string(),
        (2, 0) => tr("The left screen", "左侧屏幕").to_string(),
        (2, _) => tr("The right screen", "右侧屏幕").to_string(),
        _ => crate::trf!("Screen {}", "第 {} 块屏幕", i + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_topology_round_trip() {
        let s = "{X=-1200,Y=-100,Width=1200,Height=1872}FalseABC0001;{X=0,Y=0,Width=2560,Height=1392}TrueDEL4321";
        let parsed = parse_topology(s).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].work, Rect { x: -1200, y: -100, w: 1200, h: 1872 });
        assert!(parsed[1].primary);
        let monitors: Vec<Monitor> = parsed
            .iter()
            .map(|e| Monitor { bounds: e.work.clone(), work: e.work.clone(), primary: e.primary, model: e.model.clone(), dpi: 96 })
            .collect();
        assert_eq!(topology_of(&monitors), s);
    }
}
