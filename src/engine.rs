//! Commands that touch Explorer. Each runs in a short-lived child process started by the tray
//! app, prints one JSON `Outcome` line and exits, so a hung Explorer cannot freeze the tray.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::display::Display;
use crate::profiles::{self, load_snapshot, Row, Rule, Snapshot};
use crate::shell::{match_rows, Desktop};
use crate::util::{data, log, now_stamp, write_json};

/// Why a command failed. The tray app turns these into guidance.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Fail {
    /// The display setup is not (or no longer) the one the command was for.
    Display,
    /// "Auto arrange icons" is on, or Explorer reports no grid.
    Arrange,
    /// No usable snapshot: the icon grid or work area changed since it was saved.
    Grid,
    /// Icons or screens changed while working, or nothing matched.
    Layout,
    /// Explorer did not put some icons where asked.
    Mismatch,
    /// Explorer could not be reached.
    Explorer,
    /// No earlier positions to go back to.
    Undo,
    /// The child process did not answer in time (set by the tray app).
    Timeout,
    Other,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Outcome {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail: Option<Fail>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Icons moved by a restore.
    #[serde(default)]
    pub moved: usize,
    /// Icons on the desktop.
    #[serde(default)]
    pub items: usize,
    /// A snapshot was written.
    #[serde(default)]
    pub saved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrange_off: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Sample>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sample {
    /// "same", "changed", "unsafe", "skip" or "saved".
    pub kind: String,
    pub hash: u64,
    pub moved: usize,
    pub added: usize,
    pub missing: usize,
}

type Res<T> = Result<T, (Fail, String)>;

fn fail<T>(f: Fail, msg: impl Into<String>) -> Res<T> {
    Err((f, msg.into()))
}

fn com<T>(r: windows::core::Result<T>) -> Res<T> {
    r.map_err(|e| (Fail::Explorer, format!("Explorer: {e}")))
}

/// Entry point for `IconHarbor.exe <command> [args]`.
pub fn run(args: &[String]) -> i32 {
    crate::shell::init_com();
    let result = dispatch(args);
    let outcome = match result {
        Ok(o) => o,
        Err((f, msg)) => {
            log(&format!("{} failed: {msg}", args.join(" ")));
            Outcome { ok: false, fail: Some(f), detail: msg, ..Default::default() }
        }
    };
    println!("{}", serde_json::to_string(&outcome).unwrap_or_default());
    if outcome.ok {
        0
    } else {
        1
    }
}

fn dispatch(args: &[String]) -> Res<Outcome> {
    let rules = profiles::load_rules().map_err(|e| (Fail::Other, e))?;
    let id = || -> Res<i32> {
        args.get(1).and_then(|s| s.parse().ok()).ok_or((Fail::Other, "missing id".to_string()))
    };
    match args[0].as_str() {
        "apply" => apply(&rules, id()?, false),
        "undo" => apply(&rules, id()?, true),
        "revert" => revert(&rules, id()?),
        "save" => save(&rules, id()?),
        "register" => register(rules, args.get(1).map(String::as_str).unwrap_or("")),
        "adopt" => adopt(rules, id()?),
        "sample" => sample(&rules, id()?, args.get(2).and_then(|s| s.parse().ok())),
        "probe" => probe(),
        "arrange-off" => arrange_off(),
        "test" => {
            let d = Display::read();
            let m = profiles::find_match(&rules, &d).ok_or((Fail::Display, "No matching profile".to_string()))?;
            Ok(Outcome { ok: true, id: Some(m.id), detail: d.topology(), ..Default::default() })
        }
        other => fail(Fail::Other, format!("unknown command {other}")),
    }
}

/// Current rule id (or -1) and topology, as in the old `State()`.
fn state(rules: &[Rule], d: &Display) -> String {
    let mode = profiles::find_match(rules, d).map_or(-1, |r| r.id);
    format!("{mode}|{}", d.topology())
}

fn pt(p: (i32, i32)) -> String {
    format!("{{X={},Y={}}}", p.0, p.1)
}

/// What a snapshot must have been taken under to be reused: setup, icon spacing and desktop origin.
fn signature(rules: &[Rule], d: &Display, desk: &Desktop) -> String {
    format!("{}{}{}", state(rules, d), pt(desk.step), pt(desk.origin))
}

fn rule(rules: &[Rule], id: i32) -> Res<&Rule> {
    rules.iter().find(|r| r.id == id).ok_or((Fail::Other, format!("no profile {id}")))
}

/// The rule must still be the active one.
fn expect_mode(rules: &[Rule], id: i32) -> Res<Display> {
    let d = Display::read();
    match profiles::find_match(rules, &d) {
        Some(r) if r.id == id => Ok(d),
        _ => fail(Fail::Display, "Waiting for expected screens"),
    }
}

fn open_ready(require_items: bool) -> Res<Desktop> {
    let desk = com(Desktop::open())?;
    if !desk.arrange_off() || desk.step.0 <= 0 || desk.step.1 <= 0 {
        return fail(Fail::Arrange, "Check grid or auto arrange");
    }
    if require_items && desk.items.is_empty() {
        return fail(Fail::Layout, "No desktop items");
    }
    Ok(desk)
}

fn rows_of(desk: &Desktop) -> Vec<Row> {
    desk.items
        .iter()
        .map(|i| Row { name: i.name.clone(), x: i.pos.0, y: i.pos.1, path: Some(i.path.clone()) })
        .collect()
}

fn capture(rules: &[Rule], id: i32, desk: &Desktop) -> Res<()> {
    let d = expect_mode(rules, id)?;
    if desk.items.is_empty() || !desk.arrange_off() {
        return fail(Fail::Arrange, "Wait for the desktop to settle");
    }
    let snap = Snapshot { state: signature(rules, &d, desk), items: rows_of(desk), saved: Some(now_stamp()) };
    write_json(&rule(rules, id)?.snapshot_path(), &snap).map_err(|e| (Fail::Other, e.to_string()))?;
    log(&format!("Saved {} {}", id, desk.items.len()));
    Ok(())
}

fn keys(desk: &Desktop) -> Vec<(String, String)> {
    desk.items.iter().map(|i| (i.name.clone(), i.path.clone())).collect()
}

#[derive(Serialize, Deserialize)]
struct UndoFile {
    id: i32,
    signature: String,
    items: Vec<Row>,
}

fn undo_path() -> PathBuf {
    data("undo.json")
}

fn apply(rules: &[Rule], id: i32, preinstall: bool) -> Res<Outcome> {
    let r = rule(rules, id)?;
    let d = expect_mode(rules, id)?;
    let st = state(rules, &d);
    let mut desk = open_ready(false)?;
    let sig = signature(rules, &d, &desk);
    let main = d.primary().ok_or((Fail::Display, "no primary".to_string()))?.work.clone();
    let (sx, sy) = desk.step;
    let cols = main.w / sx;
    let rows_n = main.h / sy;
    let snap = load_snapshot(r);
    let live = keys(&desk);
    let mut targets: Vec<(usize, (i32, i32))> = Vec::new();

    if preinstall {
        if !r.allow_undo {
            return fail(Fail::Undo, "Undo unavailable");
        }
        let text = fs::read_to_string(data("Before.json")).map_err(|_| (Fail::Undo, "No pre-install layout".to_string()))?;
        let rows: Vec<Row> = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| (Fail::Undo, e.to_string()))?;
        for (row, m) in rows.iter().zip(match_rows(&rows, &live)) {
            if let Some(i) = m {
                targets.push((i, (row.x, row.y)));
            }
        }
    } else if let Some(s) = snap.as_ref().filter(|s| s.state == sig) {
        for (row, m) in s.items.iter().zip(match_rows(&s.items, &live)) {
            if let Some(i) = m {
                targets.push((i, (row.x, row.y)));
            }
        }
    } else if r.grid_fallback && d.count() == 1 && grid_path(r).exists() {
        targets = grid_targets(r, &desk, &live, &main, cols, rows_n)?;
    } else if snap.is_none() && r.first_capture {
        capture(rules, id, &desk)?;
        return Ok(Outcome { ok: true, saved: true, items: desk.items.len(), ..Default::default() });
    } else {
        return fail(Fail::Grid, "Geometry changed or no snapshot");
    }

    if targets.is_empty() || st != state(rules, &Display::read()) {
        return fail(Fail::Layout, "Layout changed or too few matches");
    }
    let diff = targets.iter().filter(|(i, p)| desk.items[*i].pos != *p).count();
    log(&format!("Mode={id} matched={} live={} changes={diff}", targets.len(), live.len()));
    if diff == 0 {
        let mut saved = false;
        if !preinstall && snap.is_none() {
            capture(rules, id, &desk)?;
            saved = true;
        }
        return Ok(Outcome { ok: true, saved, items: live.len(), ..Default::default() });
    }

    // Remember where everything was, for "Undo restore".
    let before = UndoFile { id, signature: sig.clone(), items: rows_of(&desk) };
    let _ = write_json(&undo_path(), &before);

    com(desk.move_items(&targets))?;
    std::thread::sleep(Duration::from_millis(1200));
    let mut bad = 0;
    for (i, want) in &targets {
        let actual = com(desk.position(*i))?;
        if actual != *want {
            bad += 1;
            if bad <= 5 {
                log(&format!("Expected {} actual {}", pt(*want), pt(actual)));
            }
        }
    }
    log(&format!("Position mismatches={bad}"));
    let mut saved = false;
    if !preinstall && snap.is_none() && st == state(rules, &Display::read()) && (bad == 0 || r.grid_fallback) {
        com(desk.reload())?;
        capture(rules, id, &desk)?;
        saved = true;
    }
    if bad > 0 && !r.grid_fallback {
        return fail(Fail::Mismatch, format!("{bad} icons did not move"));
    }
    Ok(Outcome { ok: true, moved: diff, saved, items: live.len(), ..Default::default() })
}

fn grid_path(r: &Rule) -> PathBuf {
    PathBuf::from(format!("{}.grid", r.snapshot_path().display()))
}

/// Single-screen fallback that places icons by grid cell (used for Remote Desktop).
fn grid_targets(
    r: &Rule,
    desk: &Desktop,
    live: &[(String, String)],
    main: &crate::display::Rect,
    cols: i32,
    rows: i32,
) -> Res<Vec<(usize, (i32, i32))>> {
    let text = fs::read_to_string(grid_path(r)).map_err(|e| (Fail::Grid, e.to_string()))?;
    let mut plan: Vec<Row> = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| (Fail::Grid, e.to_string()))?;
    plan.sort_by_key(|p| (p.x, p.y));
    if (cols * rows) < live.len() as i32 || plan.is_empty() || cols < 1 || rows < 1 {
        return fail(Fail::Grid, "Insufficient grid space");
    }
    let max_y = plan.iter().map(|p| p.y).max().unwrap_or(0);
    let cells: HashSet<(i32, i32)> = plan.iter().map(|p| (p.x.min(cols - 1), p.y)).collect();
    let fit = max_y < rows && cells.len() == plan.len();
    let (sx, sy) = desk.step;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (p, m) in plan.iter().zip(match_rows(&plan, live)) {
        let Some(i) = m else { continue };
        if !seen.insert(i) {
            continue;
        }
        let n = out.len() as i32;
        let x = if fit { p.x.min(cols - 1) } else { n / rows };
        let y = if fit { p.y } else { n % rows };
        let px = main.x - desk.origin.0 + (sx as f64 * 0.205).round_ties_even() as i32 + sx * x;
        let py = main.y - desk.origin.1 + 2 + sy * y;
        out.push((i, (px, py)));
    }
    Ok(out)
}

/// Put icons back where they were before the last restore.
fn revert(rules: &[Rule], id: i32) -> Res<Outcome> {
    let d = expect_mode(rules, id)?;
    let text = fs::read_to_string(undo_path()).map_err(|_| (Fail::Undo, "Nothing to undo".to_string()))?;
    let undo: UndoFile = serde_json::from_str(&text).map_err(|e| (Fail::Undo, e.to_string()))?;
    let desk = open_ready(true)?;
    if undo.id != id || undo.signature != signature(rules, &d, &desk) {
        return fail(Fail::Undo, "Screens changed since the restore");
    }
    let live = keys(&desk);
    let targets: Vec<(usize, (i32, i32))> = undo
        .items
        .iter()
        .zip(match_rows(&undo.items, &live))
        .filter_map(|(row, m)| m.map(|i| (i, (row.x, row.y))))
        .collect();
    com(desk.move_items(&targets))?;
    let _ = fs::remove_file(undo_path());
    log(&format!("Reverted restore of {id}, {} icons", targets.len()));
    Ok(Outcome { ok: true, moved: targets.len(), items: live.len(), ..Default::default() })
}

fn save(rules: &[Rule], id: i32) -> Res<Outcome> {
    expect_mode(rules, id)?;
    let desk = open_ready(true)?;
    capture(rules, id, &desk)?;
    Ok(Outcome { ok: true, saved: true, items: desk.items.len(), ..Default::default() })
}

fn register(mut rules: Vec<Rule>, name: &str) -> Res<Outcome> {
    let d = Display::read();
    if !d.supported() || profiles::find_match(&rules, &d).is_some() {
        return fail(Fail::Display, "Display setup changed");
    }
    let shape = d.topology();
    let desk = open_ready(true)?;
    let name = name.trim();
    let name = if name.is_empty() { d.describe() } else { name.to_string() };
    let id = rules.iter().map(|r| r.id).max().unwrap_or(0) + 1;
    rules.push(Rule {
        id,
        protocol: d.protocol,
        count: d.count(),
        name: crate::util::clip(&name, 60),
        topology: Some(shape.clone()),
        file: profiles::new_stem(),
        models: None,
        client: None,
        first_capture: false,
        grid_fallback: false,
        allow_undo: false,
        settle_seconds: 10,
        scope: None,
        extra: Default::default(),
    });
    if Display::read().topology() != shape || profiles::find_match(&rules, &Display::read()).map(|r| r.id) != Some(id) {
        return fail(Fail::Display, "Display setup changed while saving");
    }
    capture(&rules, id, &desk)?;
    profiles::save_rules(&rules).map_err(|e| (Fail::Other, e))?;
    log(&format!("Registered {id} {shape}"));
    Ok(Outcome { ok: true, saved: true, id: Some(id), items: desk.items.len(), ..Default::default() })
}

/// Point an existing setup at the current screens and save the current positions for it.
fn adopt(mut rules: Vec<Rule>, id: i32) -> Res<Outcome> {
    let d = Display::read();
    if !d.supported() {
        return fail(Fail::Display, "Unsupported session");
    }
    if let Some(m) = profiles::find_match(&rules, &d) {
        if m.id != id {
            return fail(Fail::Display, "Another setup matches");
        }
    }
    let desk = open_ready(true)?;
    let r = rules.iter_mut().find(|r| r.id == id).ok_or((Fail::Other, "no profile".to_string()))?;
    r.count = d.count();
    if r.topology.as_deref().is_some_and(|t| !t.is_empty()) {
        r.topology = Some(d.topology());
    }
    if profiles::find_match(&rules, &d).map(|r| r.id) != Some(id) {
        return fail(Fail::Display, "Setup cannot match these screens");
    }
    capture(&rules, id, &desk)?;
    profiles::save_rules(&rules).map_err(|e| (Fail::Other, e))?;
    log(&format!("Adopted {id} for {}", d.topology()));
    Ok(Outcome { ok: true, saved: true, id: Some(id), items: desk.items.len(), ..Default::default() })
}

pub fn safe_delta(moved: usize, missing: usize, added: usize) -> bool {
    moved <= 12 && missing <= 12 && added <= 12
}

/// One auto-save observation. With `commit`, saves when the layout still hashes to it.
fn sample(rules: &[Rule], id: i32, commit: Option<u64>) -> Res<Outcome> {
    let d = expect_mode(rules, id)?;
    let r = rule(rules, id)?;
    let desk = com(Desktop::open())?;
    let skip = |kind: &str| Outcome {
        ok: true,
        items: desk.items.len(),
        sample: Some(Sample { kind: kind.into(), hash: 0, moved: 0, added: 0, missing: 0 }),
        ..Default::default()
    };
    let sig = signature(rules, &d, &desk);
    let Some(snap) = load_snapshot(r).filter(|s| s.state == sig) else { return Ok(skip("skip")) };
    if !desk.arrange_off() || mouse_down() {
        return Ok(skip("skip"));
    }
    let live = keys(&desk);
    let m = match_rows(&snap.items, &live);
    let mut used = vec![false; live.len()];
    let (mut moved, mut missing) = (0, 0);
    for (row, mi) in snap.items.iter().zip(&m) {
        match mi {
            Some(i) => {
                used[*i] = true;
                if desk.items[*i].pos != (row.x, row.y) {
                    moved += 1;
                }
            }
            None => missing += 1,
        }
    }
    let added = used.iter().filter(|u| !**u).count();
    let known = snap.items.len();
    let mut s = Sample { kind: "same".into(), hash: 0, moved, added, missing };
    if moved + added + missing == 0 {
        return Ok(Outcome { ok: true, items: live.len(), sample: Some(s), ..Default::default() });
    }
    let positions: HashSet<(i32, i32)> = desk.items.iter().map(|i| i.pos).collect();
    if !safe_delta(moved, missing, added) || live.is_empty() || (known >= 3 && (moved + missing) * 2 > known) || positions.len() != live.len() {
        s.kind = "unsafe".into();
        return Ok(Outcome { ok: true, items: live.len(), sample: Some(s), ..Default::default() });
    }
    let mut h = DefaultHasher::new();
    sig.hash(&mut h);
    let mut sorted: Vec<(&str, (i32, i32))> = desk.items.iter().map(|i| (i.path.as_str(), i.pos)).collect();
    sorted.sort();
    sorted.hash(&mut h);
    s.hash = h.finish();
    s.kind = "changed".into();
    if commit == Some(s.hash) {
        capture(rules, id, &desk)?;
        log(&format!("Auto-saved {} moved={moved} added={added} removed={missing}", r.label()));
        s.kind = "saved".into();
        return Ok(Outcome { ok: true, saved: true, items: live.len(), sample: Some(s), ..Default::default() });
    }
    Ok(Outcome { ok: true, items: live.len(), sample: Some(s), ..Default::default() })
}

fn mouse_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    unsafe { [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0) }
}

fn probe() -> Res<Outcome> {
    let desk = com(Desktop::open())?;
    Ok(Outcome { ok: true, arrange_off: Some(desk.arrange_off()), items: desk.items.len(), ..Default::default() })
}

fn arrange_off() -> Res<Outcome> {
    let desk = com(Desktop::open())?;
    if !desk.arrange_off() {
        com(desk.turn_auto_arrange_off())?;
        std::thread::sleep(Duration::from_millis(600));
    }
    let desk = com(Desktop::open())?;
    let off = desk.arrange_off();
    if !off {
        return fail(Fail::Arrange, "Explorer kept auto arrange on");
    }
    log("Turned off auto arrange");
    Ok(Outcome { ok: true, arrange_off: Some(true), items: desk.items.len(), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard() {
        assert!(safe_delta(1, 0, 1));
        assert!(!safe_delta(66, 0, 0));
        assert!(!safe_delta(0, 20, 0));
        assert!(!safe_delta(0, 0, 20));
    }

    #[test]
    fn outcome_round_trip() {
        let o = Outcome { ok: false, fail: Some(Fail::Arrange), detail: "x".into(), ..Default::default() };
        let s = serde_json::to_string(&o).unwrap();
        assert!(s.contains("\"fail\":\"arrange\""));
        let back: Outcome = serde_json::from_str(&s).unwrap();
        assert_eq!(back.fail, Some(Fail::Arrange));
    }
}
