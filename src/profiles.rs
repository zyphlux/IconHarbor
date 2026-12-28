//! `profiles.json` (registered setups), snapshots and app settings. The field names match the
//! files written by the C# version; unknown fields are preserved on save.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::display::Display;
use crate::util::{data, write_json};

fn settle_default() -> u32 {
    10
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct Rule {
    pub id: i32,
    #[serde(default)]
    pub protocol: i32,
    pub count: usize,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<String>,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<String>>,
    /// RDP only: match a single client computer name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_capture: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub grid_fallback: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_undo: bool,
    #[serde(default = "settle_default")]
    pub settle_seconds: u32,
    /// How broadly the setup is recognised. Absent = exact (the C# behaviour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Scope>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Same monitors, resolution, position and taskbar.
    Exact,
    /// Same set of monitor models in any resolution, scaling or arrangement.
    Monitors,
    /// Any screens of the same session kind and count.
    Count,
}

impl Rule {
    fn has_topology(&self) -> bool {
        self.topology.as_deref().is_some_and(|t| !t.is_empty())
    }

    /// Effective scope; legacy rules without a topology are count-wide.
    pub fn scope(&self) -> Scope {
        match self.scope {
            Some(Scope::Exact) | None if self.has_topology() => Scope::Exact,
            Some(Scope::Monitors) if self.has_topology() => Scope::Monitors,
            _ => Scope::Count,
        }
    }

    /// Sorted monitor models recorded in the topology.
    pub fn saved_models(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .topology
            .as_deref()
            .and_then(crate::display::parse_topology)
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.model)
            .collect();
        v.sort();
        v
    }

    pub fn matches(&self, protocol: i32, count: usize, topology: &str, primary: &str, client: &str, models: &[String]) -> bool {
        let shape = match self.scope() {
            Scope::Exact => self.topology.as_deref() == Some(topology),
            Scope::Monitors => self.saved_models() == models,
            Scope::Count => true,
        };
        self.protocol == protocol
            && self.count == count
            && shape
            && self.models.as_ref().map_or(true, |m| m.iter().any(|x| x.eq_ignore_ascii_case(primary)))
            && self.client.as_deref().map_or(true, |c| c.is_empty() || c.eq_ignore_ascii_case(client))
    }

    pub fn matches_display(&self, d: &Display) -> bool {
        let Some(p) = d.primary() else { return false };
        self.matches(d.protocol, d.count(), &d.topology(), &p.model, &d.client, &d.models())
    }

    /// Higher is more specific; the most specific matching rule wins.
    fn rank(&self) -> u8 {
        let base = match self.scope() {
            Scope::Exact => 3,
            Scope::Monitors => 2,
            Scope::Count => 0,
        };
        base * 2 + u8::from(self.models.is_some() || self.client.as_deref().is_some_and(|c| !c.is_empty()))
    }

    pub fn snapshot_path(&self) -> PathBuf {
        data(&format!("{}.json", self.file))
    }

    pub fn label(&self) -> String {
        crate::util::clip(&self.name, 40)
    }
}

const RESERVED: [&str; 6] = ["profiles", "before", "positions", "settings", "undo", "iconharbor"];

pub fn valid_stem(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !RESERVED.contains(&s.to_ascii_lowercase().as_str())
}

pub fn validate(rules: &[Rule]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    let mut files = std::collections::HashSet::new();
    for r in rules {
        if r.id < 1 || r.count < 1 || r.name.trim().is_empty() || !valid_stem(&r.file) {
            return Err(format!("Invalid profile {}", r.id));
        }
        if !ids.insert(r.id) || !files.insert(r.file.to_ascii_lowercase()) {
            return Err(format!("Duplicate profile id or file {}", r.id));
        }
    }
    Ok(())
}

pub fn profiles_path() -> PathBuf {
    data("profiles.json")
}

pub fn load_rules() -> Result<Vec<Rule>, String> {
    let path = profiles_path();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let rules: Vec<Rule> = serde_json::from_str(text).map_err(|e| format!("profiles.json: {e}"))?;
    validate(&rules)?;
    Ok(rules)
}

pub fn save_rules(rules: &[Rule]) -> Result<(), String> {
    validate(rules)?;
    write_json(&profiles_path(), &rules).map_err(|e| e.to_string())
}

/// The most specific matching rule wins; ties go to the earlier rule.
pub fn find_match<'a>(rules: &'a [Rule], d: &Display) -> Option<&'a Rule> {
    if !d.supported() {
        return None;
    }
    let mut best: Option<&Rule> = None;
    for r in rules.iter().filter(|r| r.matches_display(d)) {
        if best.map_or(true, |b| r.rank() > b.rank()) {
            best = Some(r);
        }
    }
    best
}

/// A registered setup that looks like the current, unmatched one: same session kind and the same
/// set of monitor models (RDP: same session kind and screen count).
pub fn find_similar<'a>(rules: &'a [Rule], d: &Display) -> Option<&'a Rule> {
    if !d.supported() {
        return None;
    }
    let now = d.models();
    rules.iter().find(|r| {
        if r.protocol != d.protocol {
            return false;
        }
        if d.protocol == 2 {
            return r.count == d.count();
        }
        r.has_topology() && r.saved_models() == now
    })
}

pub fn new_stem() -> String {
    let mut guid = windows::core::GUID::zeroed();
    if let Ok(g) = unsafe { windows::Win32::System::Com::CoCreateGuid() } {
        guid = g;
    }
    format!("Layout-{:032x}", guid.to_u128())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Row {
    pub name: String,
    pub x: i32,
    pub y: i32,
    /// Full Shell parsing name. Absent in snapshots written by the C# version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub state: String,
    pub items: Vec<Row>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<String>,
}

pub fn load_snapshot(rule: &Rule) -> Option<Snapshot> {
    let text = fs::read_to_string(rule.snapshot_path()).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Settings owned by the tray process.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Settings {
    /// Display keys (see `Display::key`) the user chose to ignore.
    #[serde(default)]
    pub ignored: Vec<String>,
    /// Look for a new release on GitHub once a day.
    #[serde(default = "yes")]
    pub check_for_updates: bool,
    /// A release the user chose to skip, such as `2.1.0`. It is not announced again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skipped_update: String,
    /// The "still running in the notification area" hint was shown after the first close.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tray_hint_shown: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings { ignored: Vec::new(), check_for_updates: true, skipped_update: String::new(), tray_hint_shown: false, extra: BTreeMap::new() }
    }
}

pub fn load_settings() -> Settings {
    fs::read_to_string(data("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

pub fn save_settings(s: &Settings) {
    if let Err(e) = write_json(&data("settings.json"), s) {
        crate::util::log(&format!("Could not save settings: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_legacy_profiles_and_keeps_unknown_fields() {
        let text = r#"[{"Count":2,"Name":"Office","File":"Office","AllowUndo":true,"Protocol":0,
            "Topology":"abc","Id":2,"Custom":5},
            {"Count":1,"Name":"Remote Desktop","File":"Remote","GridFallback":true,"Protocol":2,"Id":3},
            {"File":"Studio","Protocol":0,"Models":["DEL1111","DEL2222"],"Count":1,"FirstCapture":true,
             "Id":4,"Name":"Studio","SettleSeconds":20}]"#;
        let rules: Vec<Rule> = serde_json::from_str(text).unwrap();
        validate(&rules).unwrap();
        assert_eq!(rules[0].settle_seconds, 10);
        assert_eq!(rules[2].settle_seconds, 20);
        assert!(rules[1].grid_fallback && rules[0].allow_undo && rules[2].first_capture);
        let out = serde_json::to_string(&rules).unwrap();
        assert!(out.contains("\"Custom\":5"));
        assert!(!out.contains("Client"));
    }

    #[test]
    fn routing() {
        let r = Rule {
            id: 1,
            protocol: 0,
            count: 3,
            name: "x".into(),
            topology: Some("abc".into()),
            file: "x".into(),
            models: None,
            client: None,
            first_capture: false,
            grid_fallback: false,
            allow_undo: false,
            settle_seconds: 10,
            scope: None,
            extra: Default::default(),
        };
        let none: Vec<String> = vec![];
        assert!(r.matches(0, 3, "abc", "", "", &none));
        assert!(!r.matches(2, 3, "abc", "", "", &none));
        assert!(!r.matches(0, 2, "abc", "", "", &none));
        assert!(!r.matches(0, 3, "xyz", "", "", &none));
        let models = Rule { topology: None, models: Some(vec!["DEL1111".into()]), ..r.clone() };
        assert!(models.matches(0, 3, "zzz", "del1111", "", &none));
        assert!(!models.matches(0, 3, "zzz", "DEL1", "", &none));
        let client = Rule { protocol: 2, client: Some("LAPTOP".into()), ..models };
        assert!(client.matches(2, 3, "q", "DEL1111", "laptop", &none));
        assert!(!client.matches(2, 3, "q", "DEL1111", "desk", &none));
        let topo = "{X=0,Y=0,Width=10,Height=10}TrueAAA;{X=10,Y=0,Width=10,Height=10}FalseBBB";
        let mon = Rule { count: 2, topology: Some(topo.into()), scope: Some(Scope::Monitors), ..r.clone() };
        let ab = vec!["AAA".to_string(), "BBB".to_string()];
        assert!(mon.matches(0, 2, "other", "BBB", "", &ab));
        assert!(!mon.matches(0, 2, "other", "BBB", "", &vec!["AAA".to_string(), "CCC".to_string()]));
        let exact = Rule { scope: None, ..mon.clone() };
        assert!(!exact.matches(0, 2, "other", "BBB", "", &ab));
        assert_eq!(Rule { topology: None, ..mon.clone() }.scope(), Scope::Count);
    }

    #[test]
    fn stems() {
        assert!(valid_stem("Layout-abc_1"));
        assert!(!valid_stem("profiles"));
        assert!(!valid_stem("Settings"));
        assert!(!valid_stem("a b"));
        assert!(!valid_stem(""));
    }
}
