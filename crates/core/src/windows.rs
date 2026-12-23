//! Which window shows which workspace.
//!
//! Synced windows show the same workspaces. A blank window claims its own in
//! its `frontend_projection`. The server's workspace order stays the single order, so
//! `cmux workspace list` matches what the window shows.

use crate::backup::Snapshot;
use crate::restore::SavedLayout;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// The projection document a window stores on the server.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct WindowProjection {
    pub workspaces: Vec<String>,
    pub selected: Option<String>,
    /// Workspace key -> focused pane id, a saved focus preference.
    pub focused_panes: std::collections::BTreeMap<String, u64>,
    /// Workspace key -> saved split tree and tabs, for rebuilding after a reboot.
    pub layouts: std::collections::BTreeMap<String, crate::restore::SavedLayout>,
}

pub const PROJECTION_SCHEMA: u32 = 1;
pub const FRONTEND: &str = "cmux-linux";

/// Which workspaces each window shows. `wins[i]` is (blank, claimed keys).
///
/// A blank window shows the keys it claims (the first blank claim wins);
/// every synced window shows all the others. The result keeps the server's
/// order inside each window.
pub fn assign(server_order: &[String], wins: &[(bool, Vec<String>)]) -> Vec<Vec<String>> {
    let mut owner: HashMap<&String, usize> = HashMap::new();
    for (i, (blank, claims)) in wins.iter().enumerate() {
        if *blank {
            for k in claims {
                owner.entry(k).or_insert(i);
            }
        }
    }
    wins.iter()
        .enumerate()
        .map(|(i, (blank, _))| {
            server_order.iter().filter(|k| if *blank { owner.get(k) == Some(&i) } else { !owner.contains_key(k) }).cloned().collect()
        })
        .collect()
}

/// Projection subject holding the saved layouts of the synced windows.
pub const SYNCED: &str = "synced";

/// Adds the layouts `into` lacks; entries already there win.
pub fn merge_layouts(into: &mut BTreeMap<String, SavedLayout>, from: BTreeMap<String, SavedLayout>) {
    for (k, l) in from {
        into.entry(k).or_insert(l);
    }
}

/// The workspaces each layout store looks after: the synced set first, then
/// one per blank window. No key is in two stores.
pub fn store_keys(server_order: &[String], blank_claims: &[Vec<String>]) -> Vec<Vec<String>> {
    let mut wins = vec![(false, Vec::new())];
    wins.extend(blank_claims.iter().map(|c| (true, c.clone())));
    assign(server_order, &wins)
}

/// Which window gets the one live widget of a browser tab, out of the windows
/// showing it: the active one, else whoever had it, else the first.
pub fn holder(current: Option<&str>, showing: &[&str], active: Option<&str>) -> Option<String> {
    active
        .filter(|a| showing.contains(a))
        .or_else(|| current.filter(|c| showing.contains(c)))
        .or_else(|| showing.first().copied())
        .map(str::to_string)
}

/// Adds the layouts `proj` lacks from its backup; returns how many. The
/// backup's claims count only when the server had nothing for the window,
/// so a workspace moved out since the backup stays out.
pub fn fill(proj: &mut WindowProjection, backup: &WindowProjection) -> usize {
    let forgotten = *proj == WindowProjection::default();
    let mut added = 0;
    for (k, l) in &backup.layouts {
        if !proj.layouts.contains_key(k) {
            proj.layouts.insert(k.clone(), l.clone());
            if forgotten {
                proj.workspaces.push(k.clone());
            }
            added += 1;
        }
    }
    added
}

/// The synced set's layouts from what was read: every projection first, in
/// order (earlier wins), and only then the backup for what none of them has.
pub fn gather_synced(loaded: &[(String, WindowProjection)], backup: Option<&Snapshot>) -> BTreeMap<String, SavedLayout> {
    let mut all = WindowProjection::default();
    for (_, p) in loaded {
        merge_layouts(&mut all.layouts, p.layouts.clone());
    }
    if let Some(snap) = backup {
        for (subject, _) in loaded {
            if let Some(b) = crate::backup::layouts_for(snap, subject) {
                merge_layouts(&mut all.layouts, b.layouts.clone());
            }
        }
    }
    all.layouts
}

/// Removes the layouts of `keys` from a store, to hand them to another.
pub fn take_layouts(from: &mut BTreeMap<String, SavedLayout>, keys: &[String]) -> BTreeMap<String, SavedLayout> {
    keys.iter().filter_map(|k| from.remove_entry(k)).collect()
}

/// Which window a jump should use; `wins[i]` is (shows the workspace, is
/// active). None when no window shows it.
pub fn jump_target(wins: &[(bool, bool)]) -> Option<usize> {
    wins.iter().position(|w| *w == (true, true)).or_else(|| wins.iter().position(|w| w.0))
}

/// The pane a window zooms: its own choice (`Some(None)` = unzoomed), else
/// the server's. A choice naming a closed pane is ignored.
pub fn zoom(local: Option<Option<u64>>, server: Option<u64>, panes: &[u64]) -> Option<u64> {
    match local {
        Some(Some(p)) if !panes.contains(&p) => server,
        Some(choice) => choice,
        None => server,
    }
}

/// Index to pass to `move-workspace` so that `key` lands just before
/// `before` (or at the end of the list when `before` is None).
///
/// The server reads the index against the list before the move (index 12
/// puts the workspace in front of the one now at 12) and clamps, so the
/// target's current index is the answer in both directions.
pub fn move_index(order: &[String], key: &str, before: Option<&str>) -> Option<usize> {
    order.iter().position(|k| k == key)?;
    match before {
        Some(b) => order.iter().position(|k| k == b),
        None => Some(order.len()),
    }
}

/// Picks the workspace to select after `closed` goes away: the next one
/// below, else the one above (the Mac sidebar behavior).
pub fn next_selection(visible: &[String], closed: &str) -> Option<String> {
    let i = visible.iter().position(|k| k == closed)?;
    visible.get(i + 1).or_else(|| if i > 0 { visible.get(i - 1) } else { None }).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Layout;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn synced_windows_all_show_unclaimed() {
        let got = assign(&s(&["a", "b", "c"]), &[(false, s(&[])), (true, s(&["b"])), (false, s(&["b"]))]);
        assert_eq!(got, vec![s(&["a", "c"]), s(&["b"]), s(&["a", "c"])]);
    }

    #[test]
    fn unclaimed_never_go_to_blank() {
        assert_eq!(assign(&s(&["a", "b"]), &[(true, s(&["b"]))]), vec![s(&["b"])]);
    }

    #[test]
    fn first_blank_claim_wins() {
        assert_eq!(assign(&s(&["a"]), &[(true, s(&["a"])), (true, s(&["a"]))]), vec![s(&["a"]), s(&[])]);
    }

    #[test]
    fn no_windows_gives_nothing() {
        assert_eq!(assign(&s(&["a"]), &[]), Vec::<Vec<String>>::new());
    }

    #[test]
    fn merge_keeps_every_layout() {
        let l = |p| SavedLayout { layout: Layout::Leaf { pane: p }, panes: vec![], zoomed: None };
        let mut into = BTreeMap::from([("a".to_string(), l(1))]);
        merge_layouts(&mut into, BTreeMap::from([("a".to_string(), l(2)), ("b".to_string(), l(3))]));
        assert_eq!(into.len(), 2);
        assert!(matches!(into["a"].layout, Layout::Leaf { pane: 1 }));
    }

    #[test]
    fn stores_never_share_a_key() {
        let got = store_keys(&s(&["a", "b", "c"]), &[s(&["b"]), s(&["b", "c"])]);
        assert_eq!(got, vec![s(&["a"]), s(&["b"]), s(&["c"])]);
    }

    #[test]
    fn holder_is_stable() {
        assert_eq!(holder(Some("a"), &["a", "b"], None).as_deref(), Some("a"));
        assert_eq!(holder(Some("a"), &["a", "b"], Some("b")).as_deref(), Some("b"));
        assert_eq!(holder(Some("a"), &["a", "b"], Some("c")).as_deref(), Some("a"));
        assert_eq!(holder(Some("a"), &["b"], None).as_deref(), Some("b"));
        assert_eq!(holder(Some("a"), &[], None), None);
    }

    fn saved(pane: u64) -> SavedLayout {
        SavedLayout { layout: Layout::Leaf { pane }, panes: vec![], zoomed: None }
    }

    fn proj(workspaces: &[&str], layouts: &[(&str, u64)]) -> WindowProjection {
        WindowProjection {
            workspaces: s(workspaces),
            layouts: layouts.iter().map(|(k, p)| (k.to_string(), saved(*p))).collect(),
            ..Default::default()
        }
    }

    fn pane_of(l: &SavedLayout) -> u64 {
        match l.layout {
            Layout::Leaf { pane } => pane,
            _ => 0,
        }
    }

    #[test]
    fn projection_beats_backup() {
        // First launch after the upgrade: nothing synced yet, one old window.
        let loaded = [(SYNCED.to_string(), proj(&[], &[])), ("w1".to_string(), proj(&["a"], &[("a", 2)]))];
        let snap = BTreeMap::from([("w1".to_string(), proj(&["a", "b"], &[("a", 1), ("b", 3)]))]);
        let got = gather_synced(&loaded, Some(&snap));
        assert_eq!(pane_of(&got["a"]), 2);
        assert_eq!(pane_of(&got["b"]), 3);
    }

    #[test]
    fn backup_claims_only_a_window_the_server_forgot() {
        let backup = proj(&["x", "y"], &[("x", 1), ("y", 2)]);
        let mut kept = proj(&["y"], &[("y", 9)]);
        assert_eq!(fill(&mut kept, &backup), 1);
        assert_eq!(kept.workspaces, s(&["y"])); // x was moved out; stays out
        let mut lost = WindowProjection::default();
        assert_eq!(fill(&mut lost, &backup), 2);
        assert_eq!(lost.workspaces, s(&["x", "y"]));
    }

    #[test]
    fn moved_layouts_leave_their_old_store() {
        let mut from = proj(&[], &[("a", 1), ("b", 2)]).layouts;
        let got = take_layouts(&mut from, &s(&["b", "zz"]));
        assert_eq!(got.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(from.keys().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn jumps_prefer_the_window_in_use() {
        // (shows the workspace, is active)
        assert_eq!(jump_target(&[(true, false), (true, true)]), Some(1));
        assert_eq!(jump_target(&[(false, true), (true, false)]), Some(1));
        assert_eq!(jump_target(&[(false, true)]), None);
    }

    #[test]
    fn zoom_is_the_windows_own_when_it_has_one() {
        assert_eq!(zoom(None, Some(1), &[1, 2]), Some(1));
        assert_eq!(zoom(Some(None), Some(1), &[1, 2]), None);
        assert_eq!(zoom(Some(Some(2)), None, &[1, 2]), Some(2));
        assert_eq!(zoom(Some(Some(7)), Some(1), &[1, 2]), Some(1)); // that pane closed
    }

    #[test]
    fn move_index_uses_the_target_position() {
        // Server rule (checked on cmux-tui): index = the target's index before the move.
        let order = s(&["a", "b", "c"]);
        assert_eq!(move_index(&order, "a", Some("c")), Some(2)); // a lands before c
        assert_eq!(move_index(&order, "c", Some("a")), Some(0));
        assert_eq!(move_index(&order, "a", None), Some(3));
        assert_eq!(move_index(&order, "x", None), None);
    }

    #[test]
    fn selection_after_close() {
        let v = s(&["a", "b", "c"]);
        assert_eq!(next_selection(&v, "b").as_deref(), Some("c"));
        assert_eq!(next_selection(&v, "c").as_deref(), Some("b"));
        assert_eq!(next_selection(&s(&["a"]), "a"), None);
    }
}
