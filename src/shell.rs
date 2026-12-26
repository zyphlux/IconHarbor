//! Desktop icons through Explorer: IShellWindows → IShellBrowser → IFolderView.
//! Only used in short-lived child processes, on an STA thread.

use std::collections::HashMap;

use windows::core::Interface;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IServiceProvider, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IFolderView, IFolderView2, IShellBrowser, IShellWindows, SHGetNameFromIDList, ShellWindows,
    FWF_AUTOARRANGE, SID_STopLevelBrowser, SIGDN_DESKTOPABSOLUTEPARSING, SVGIO_ALLVIEW,
    SVSI_POSITIONITEM, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}

/// A child PIDL owned by us, freed on drop.
pub struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as _)) }
    }
}

pub struct Item {
    /// Legacy key: file name without `.lnk`/`.url`, or the `::{CLSID}` parsing name.
    pub name: String,
    /// Full parsing name, unique on the desktop.
    pub path: String,
    pub pos: (i32, i32),
    pidl: Pidl,
}

pub struct Desktop {
    view: IFolderView,
    pub items: Vec<Item>,
    pub step: (i32, i32),
    pub origin: (i32, i32),
}

pub fn legacy_name(path: &str) -> String {
    let mut name = if path.starts_with("::") {
        path.to_string()
    } else {
        path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
    };
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".url") {
        name.truncate(name.len() - 4);
    }
    name
}

impl Desktop {
    pub fn open() -> windows::core::Result<Desktop> {
        unsafe {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            let loc = VARIANT::from(0i32);
            let empty = VARIANT::default();
            let mut hwnd = 0i32;
            let disp = windows.FindWindowSW(&loc, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
            let provider: IServiceProvider = disp.cast()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser)?;
            let shell_view = browser.QueryActiveShellView()?;
            let view: IFolderView = shell_view.cast()?;
            let wnd: HWND = shell_view.GetWindow()?;
            let mut origin = POINT::default();
            let _ = ClientToScreen(wnd, &mut origin);
            let mut step = POINT::default();
            view.GetSpacing(&mut step)?;
            let mut desk = Desktop { view, items: Vec::new(), step: (step.x, step.y), origin: (origin.x, origin.y) };
            desk.reload()?;
            Ok(desk)
        }
    }

    pub fn reload(&mut self) -> windows::core::Result<()> {
        unsafe {
            self.items.clear();
            let count = self.view.ItemCount(SVGIO_ALLVIEW)?;
            for i in 0..count {
                let pidl = Pidl(self.view.Item(i)?);
                let name = SHGetNameFromIDList(pidl.0, SIGDN_DESKTOPABSOLUTEPARSING)?;
                let path = name.to_string().unwrap_or_default();
                CoTaskMemFree(Some(name.0 as _));
                let pt = self.view.GetItemPosition(pidl.0)?;
                self.items.push(Item { name: legacy_name(&path), path, pos: (pt.x, pt.y), pidl });
            }
        }
        Ok(())
    }

    /// True when "Auto arrange icons" is off (GetAutoArrange returns S_FALSE).
    pub fn arrange_off(&self) -> bool {
        unsafe {
            let hr = (Interface::vtable(&self.view).GetAutoArrange)(Interface::as_raw(&self.view));
            hr.0 == 1
        }
    }

    pub fn turn_auto_arrange_off(&self) -> windows::core::Result<()> {
        unsafe {
            let v2: IFolderView2 = self.view.cast()?;
            v2.SetCurrentFolderFlags(FWF_AUTOARRANGE.0 as u32, 0)
        }
    }

    pub fn position(&self, index: usize) -> windows::core::Result<(i32, i32)> {
        let pt = unsafe { self.view.GetItemPosition(self.items[index].pidl.0)? };
        Ok((pt.x, pt.y))
    }

    pub fn move_items(&self, moves: &[(usize, (i32, i32))]) -> windows::core::Result<()> {
        if moves.is_empty() {
            return Ok(());
        }
        let pidls: Vec<*const ITEMIDLIST> = moves.iter().map(|(i, _)| self.items[*i].pidl.0 as *const _).collect();
        let pts: Vec<POINT> = moves.iter().map(|(_, p)| POINT { x: p.0, y: p.1 }).collect();
        unsafe { self.view.SelectAndPositionItems(pidls.len() as u32, pidls.as_ptr(), Some(pts.as_ptr()), SVSI_POSITIONITEM.0 as u32) }
    }
}

/// Map saved rows to live items. Rows with a full path match by path; legacy rows match by name
/// only when exactly one live item has that name. Each live item is used at most once.
pub fn match_rows(rows: &[crate::profiles::Row], items: &[(String, String)]) -> Vec<Option<usize>> {
    let mut by_path: HashMap<String, usize> = HashMap::new();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (name, path)) in items.iter().enumerate() {
        by_path.insert(path.to_lowercase(), i);
        by_name.entry(name.to_lowercase()).or_default().push(i);
    }
    let mut used = vec![false; items.len()];
    let mut out = vec![None; rows.len()];
    // Paths first so legacy name matches cannot steal an item claimed by path.
    for (r, row) in rows.iter().enumerate() {
        if let Some(p) = &row.path {
            if let Some(&i) = by_path.get(&p.to_lowercase()) {
                if !used[i] {
                    used[i] = true;
                    out[r] = Some(i);
                }
            }
        }
    }
    for (r, row) in rows.iter().enumerate() {
        if out[r].is_some() || row.path.is_some() {
            continue;
        }
        if let Some(list) = by_name.get(&row.name.to_lowercase()) {
            if list.len() == 1 && !used[list[0]] {
                used[list[0]] = true;
                out[r] = Some(list[0]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::Row;

    fn row(name: &str, path: Option<&str>) -> Row {
        Row { name: name.into(), x: 0, y: 0, path: path.map(Into::into) }
    }

    #[test]
    fn names() {
        assert_eq!(legacy_name(r"C:\Users\a\Desktop\Chrome.lnk"), "Chrome");
        assert_eq!(legacy_name(r"C:\Users\a\Desktop\notes.txt"), "notes.txt");
        assert_eq!(legacy_name("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"), "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}");
    }

    #[test]
    fn matching() {
        let items = vec![
            ("Chrome".to_string(), r"C:\U\Desktop\Chrome.lnk".to_string()),
            ("Chrome".to_string(), r"C:\Public\Desktop\Chrome.lnk".to_string()),
            ("notes.txt".to_string(), r"C:\U\Desktop\notes.txt".to_string()),
        ];
        // Legacy duplicate names are ambiguous and skipped; unique names match.
        let m = match_rows(&[row("chrome", None), row("Notes.txt", None)], &items);
        assert_eq!(m, vec![None, Some(2)]);
        // Paths disambiguate.
        let m = match_rows(&[row("Chrome", Some(r"c:\public\desktop\chrome.lnk")), row("gone", Some("x"))], &items);
        assert_eq!(m, vec![Some(1), None]);
    }
}
