//! Rolling on-disk backups of window layouts and scrollback, so a power cut
//! or a bad save never leaves the app with nothing to rebuild from.
//!
//! Each snapshot is a folder `<root>/<YYYYMMDD-HHMMSS>` holding
//! `windows.json` (window id -> projection) and `scrollback/*.ansi`. It is
//! written to a temp folder, synced to disk, then renamed into place, so a
//! snapshot either exists whole or not at all.

use crate::windows::{SYNCED, WindowProjection};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub type Snapshot = BTreeMap<String, WindowProjection>;

/// Newest snapshots always kept.
pub const KEEP_RECENT: usize = 12;
/// Older days that keep their last snapshot.
pub const KEEP_DAYS: usize = 7;

pub fn root(session: &str) -> PathBuf {
    crate::state::state_dir().join("backups").join(session)
}

/// UTC "YYYYMMDD-HHMMSS" for a Unix time.
pub fn stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn is_snapshot_name(n: &str) -> bool {
    n.len() == 15 && n.as_bytes()[8] == b'-' && n.chars().enumerate().all(|(i, c)| i == 8 || c.is_ascii_digit())
}

fn sync_dir(p: &Path) {
    if let Ok(f) = fs::File::open(p) {
        let _ = f.sync_all();
    }
}

fn write_synced(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(p)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Writes one snapshot named `name`, then prunes old ones.
pub fn write(root: &Path, name: &str, snap: &Snapshot, scrollback: &Path) -> std::io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let tmp = root.join(format!(".tmp-{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("scrollback"))?;
    write_synced(&tmp.join("windows.json"), &serde_json::to_vec_pretty(snap).unwrap_or_default())?;
    for t in referenced_terminals(snap) {
        let src = scrollback.join(format!("{t}.ansi"));
        if let Ok(bytes) = fs::read(&src) {
            write_synced(&tmp.join("scrollback").join(format!("{t}.ansi")), &bytes)?;
        }
    }
    sync_dir(&tmp.join("scrollback"));
    sync_dir(&tmp);
    let dest = root.join(name);
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&tmp, &dest)?;
    sync_dir(root);
    prune(root);
    Ok(dest)
}

fn referenced_terminals(snap: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    for p in snap.values() {
        for l in p.layouts.values() {
            for pane in &l.panes {
                for t in &pane.tabs {
                    if let Some(id) = &t.terminal {
                        out.push(id.clone());
                    }
                }
            }
        }
    }
    out
}

/// Snapshot names, newest first.
pub fn list(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| is_snapshot_name(n)).collect())
        .unwrap_or_default();
    names.sort_unstable_by(|a, b| b.cmp(a));
    names
}

/// Names to keep: the newest few, plus the newest of each of the last days.
pub fn keep(names_newest_first: &[String]) -> Vec<String> {
    let mut keep: Vec<String> = names_newest_first.iter().take(KEEP_RECENT).cloned().collect();
    let mut days: Vec<&str> = Vec::new();
    for n in names_newest_first {
        let day = &n[..8];
        if !days.contains(&day) {
            days.push(day);
            if days.len() > KEEP_DAYS {
                break;
            }
            if !keep.contains(n) {
                keep.push(n.clone());
            }
        }
    }
    keep
}

fn prune(root: &Path) {
    let names = list(root);
    let keep = keep(&names);
    for n in names.iter().filter(|n| !keep.contains(n)) {
        let _ = fs::remove_dir_all(root.join(n));
    }
}

/// The newest readable snapshot that holds at least one layout.
pub fn latest(root: &Path) -> Option<(PathBuf, Snapshot)> {
    latest_before(root, None)
}

/// The same, among snapshots named before `stamp`.
pub fn latest_before(root: &Path, stamp: Option<&str>) -> Option<(PathBuf, Snapshot)> {
    list(root).into_iter().filter(|n| stamp.is_none_or(|s| n.as_str() < s)).find_map(|n| {
        let dir = root.join(&n);
        let snap: Snapshot = serde_json::from_slice(&fs::read(dir.join("windows.json")).ok()?).ok()?;
        snap.values().any(|p| !p.layouts.is_empty()).then_some((dir, snap))
    })
}

/// Layouts to fall back on for `subject`: its own, or, for the synced set,
/// the only entry of a single-entry backup (made before windows synced). A
/// blank window takes only its own, so it never claims synced workspaces.
pub fn layouts_for<'a>(snap: &'a Snapshot, subject: &str) -> Option<&'a WindowProjection> {
    snap.get(subject).or_else(|| (subject == SYNCED && snap.len() == 1).then(|| snap.values().next()).flatten())
}

/// Copies backed-up scrollback files into `dest` where they are missing.
pub fn restore_scrollback(snapshot_dir: &Path, dest: &Path) {
    let _ = fs::create_dir_all(dest);
    if let Ok(rd) = fs::read_dir(snapshot_dir.join("scrollback")) {
        for e in rd.flatten() {
            let to = dest.join(e.file_name());
            if !to.exists() {
                let _ = fs::copy(e.path(), to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::restore::{SavedLayout, SavedPane, SavedTab};

    fn snap_with(term: &str) -> Snapshot {
        let mut p = WindowProjection::default();
        let tab = SavedTab { kind: "terminal".into(), cwd: None, url: None, name: None, terminal: Some(term.into()), chat: None };
        let pane = SavedPane { id: 1, tabs: vec![tab], active: 0 };
        let layout = crate::model::Layout::Leaf { pane: 1 };
        p.layouts.insert("ws1".into(), SavedLayout { layout, panes: vec![pane], zoomed: None });
        BTreeMap::from([("w1".to_string(), p)])
    }

    #[test]
    fn stamp_formats_utc() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_796_300_000), "20261203-121320");
    }

    #[test]
    fn keep_recent_and_daily() {
        let mut names: Vec<String> = (0..20).map(|i| format!("20261203-{:06}", 235900 - i * 100)).collect();
        for d in (1..=9).rev() {
            names.push(format!("202611{:02}-120000", 20 + d));
        }
        let k = keep(&names);
        assert_eq!(k.len(), KEEP_RECENT + KEEP_DAYS - 1);
        assert!(k.contains(&"20261129-120000".to_string()));
        assert!(!k.contains(&"20261123-120000".to_string()));
    }

    #[test]
    fn write_then_latest_round_trips_with_scrollback() {
        let base = std::env::temp_dir().join(format!("cmux-backup-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sb = base.join("sb");
        fs::create_dir_all(&sb).unwrap();
        fs::write(sb.join("t1.ansi"), b"hello").unwrap();
        let root = base.join("root");
        write(&root, "20261203-010000", &snap_with("t1"), &sb).unwrap();
        // An empty snapshot written later must not win.
        write(&root, "20261203-020000", &Snapshot::new(), &sb).unwrap();
        let (dir, snap) = latest(&root).unwrap();
        assert!(dir.ends_with("20261203-010000"));
        assert!(layouts_for(&snap, SYNCED).is_some());
        assert!(layouts_for(&snap, "other-id").is_none());
        let out = base.join("out");
        restore_scrollback(&dir, &out);
        assert_eq!(fs::read(out.join("t1.ansi")).unwrap(), b"hello");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn latest_before_skips_newer_unreadable_and_empty() {
        let base = std::env::temp_dir().join(format!("cmux-backup-before-{}", std::process::id()));
        let scrollback = base.join("sb");
        fs::create_dir_all(&scrollback).unwrap();
        let root = base.join("root");
        write(&root, "20261201-000000", &snap_with("old"), &scrollback).unwrap();
        write(&root, "20261202-000000", &Snapshot::new(), &scrollback).unwrap();
        write(&root, "20261203-000000", &snap_with("new"), &scrollback).unwrap();
        fs::create_dir_all(root.join("20261201-120000")).unwrap();
        let found = |before| latest_before(&root, before).map(|(d, _)| d.file_name().unwrap().to_string_lossy().into_owned());
        assert_eq!(found(Some("20261202-120000")).as_deref(), Some("20261201-000000"));
        assert_eq!(found(None).as_deref(), Some("20261203-000000"));
        assert_eq!(found(Some("20261101-000000")), None);
        let _ = fs::remove_dir_all(&base);
    }
}
