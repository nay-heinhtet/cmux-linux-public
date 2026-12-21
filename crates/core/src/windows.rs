//! Which window shows which workspace.
//!
//! Each window keeps its own `frontend_projection` holding the workspace keys
//! it owns. The server's workspace order stays the single order, so
//! `cmux workspace list` matches what the window shows.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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

/// Assigns every live workspace to exactly one window.
///
/// `claims[i]` lists the keys window `i` says it owns. A key goes to the
/// first window claiming it; unclaimed keys go to window 0 (the primary).
/// The result keeps the server's order inside each window.
pub fn assign(server_order: &[String], claims: &[Vec<String>]) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new(); claims.len().max(1)];
    let sets: Vec<HashSet<&String>> = claims.iter().map(|c| c.iter().collect()).collect();
    for key in server_order {
        let owner = sets.iter().position(|s| s.contains(key)).unwrap_or(0);
        out[owner].push(key.clone());
    }
    out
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

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn unclaimed_go_to_primary_and_order_is_kept() {
        let order = s(&["a", "b", "c", "d"]);
        let got = assign(&order, &[s(&["c"]), s(&["d", "b"])]);
        assert_eq!(got, vec![s(&["a", "c"]), s(&["b", "d"])]);
    }

    #[test]
    fn first_claim_wins() {
        let got = assign(&s(&["a"]), &[s(&["a"]), s(&["a"])]);
        assert_eq!(got, vec![s(&["a"]), s(&[])]);
    }

    #[test]
    fn no_windows_means_one_primary() {
        assert_eq!(assign(&s(&["a"]), &[]), vec![s(&["a"])]);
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
