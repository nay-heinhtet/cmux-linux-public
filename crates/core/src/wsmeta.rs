//! Per-workspace sidebar state the server does not keep (Mac sidebar row
//! menu, `WorkspaceTaskStatus`, `WorkspaceTabColorSettings`, workspace
//! groups, pins, todos). Shared by every window and the CLI through the
//! `workspace-meta` frontend projection.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WsMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A manual status lane; None follows the inferred one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<Todo>,
    /// Marked unread by hand (Mac "Mark as Unread").
    #[serde(default)]
    pub unread: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub workspaces: BTreeMap<String, WsMeta>,
    #[serde(default)]
    pub collapsed: Vec<String>,
    /// Folder order set by dragging; folders not listed follow, by first member.
    #[serde(default)]
    pub group_order: Vec<String>,
}

/// Mac `WorkspaceTaskStatus` lanes, in cycle order.
pub const STATUSES: &[&str] = &["todo", "working", "needs-attention", "review", "done"];

pub fn status_label(s: &str) -> &'static str {
    match s {
        "working" => "Working",
        "needs-attention" => "Needs Attention",
        "review" => "Review",
        "done" => "Done",
        _ => "Todo",
    }
}

/// Mac `WorkspaceTaskStatus.inferred`: needs input > running > open PR >
/// all PRs merged/closed > todo (the dirty-tree signal is not sampled here).
pub fn inferred_status(agent_blocked: bool, agent_working: bool, open_pr: bool, all_prs_closed: bool) -> &'static str {
    if agent_blocked {
        "needs-attention"
    } else if agent_working {
        "working"
    } else if open_pr {
        "review"
    } else if all_prs_closed {
        "done"
    } else {
        "todo"
    }
}

pub fn next_status(cur: &str) -> &'static str {
    let i = STATUSES.iter().position(|s| *s == cur).unwrap_or(STATUSES.len() - 1);
    STATUSES[(i + 1) % STATUSES.len()]
}

/// Mac default workspace colors.
pub const COLORS: &[(&str, &str)] = &[
    ("Red", "#C0392B"),
    ("Crimson", "#922B21"),
    ("Orange", "#A04000"),
    ("Amber", "#7D6608"),
    ("Olive", "#4A5C18"),
    ("Green", "#196F3D"),
    ("Teal", "#006B6B"),
    ("Aqua", "#0E6B8C"),
    ("Blue", "#1565C0"),
    ("Navy", "#1A5276"),
    ("Indigo", "#283593"),
    ("Purple", "#6A1B9A"),
    ("Magenta", "#AD1457"),
    ("Rose", "#880E4F"),
    ("Brown", "#7B3F00"),
    ("Charcoal", "#3E4B5E"),
];

/// `#rgb`/`#rrggbb` (with or without `#`) → `#RRGGBB`, or a preset name.
pub fn normalize_color(s: &str) -> Option<String> {
    let t = s.trim();
    if let Some((_, hex)) = COLORS.iter().find(|(n, _)| n.eq_ignore_ascii_case(t)) {
        return Some(hex.to_string());
    }
    let h = t.trim_start_matches('#');
    let full = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => h.to_string(),
        _ => return None,
    };
    full.chars().all(|c| c.is_ascii_hexdigit()).then(|| format!("#{}", full.to_ascii_uppercase()))
}

/// One sidebar line: a group header or a workspace row.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Header { name: String, count: usize, collapsed: bool },
    Row(String),
}

/// The workspace order shown in the sidebar: pinned first, then the rest in
/// server order, then each group gathered under a header, then the ungrouped rest.
/// Returns (lines, keys in display order including collapsed ones).
pub fn display(order: &[String], store: &Store) -> (Vec<Line>, Vec<String>) {
    let meta = |k: &String| store.workspaces.get(k);
    let pinned: Vec<&String> = order.iter().filter(|k| meta(k).is_some_and(|m| m.pinned)).collect();
    let rest: Vec<&String> = order.iter().filter(|k| !meta(k).is_some_and(|m| m.pinned)).collect();
    let mut lines: Vec<Line> = pinned.iter().map(|k| Line::Row((*k).clone())).collect();
    let mut keys: Vec<String> = pinned.iter().map(|k| (*k).clone()).collect();
    let mut seen_groups: Vec<String> = Vec::new();
    // Groups come first: dragged order, then by first member.
    for k in &rest {
        let Some(g) = meta(k).and_then(|m| m.group.clone()) else { continue };
        if !seen_groups.contains(&g) {
            seen_groups.push(g);
        }
    }
    seen_groups.sort_by_key(|g| store.group_order.iter().position(|x| x == g).unwrap_or(usize::MAX));
    for g in seen_groups.clone() {
        let members: Vec<&String> = rest.iter().copied().filter(|x| meta(x).and_then(|m| m.group.as_ref()) == Some(&g)).collect();
        let collapsed = store.collapsed.contains(&g);
        lines.push(Line::Header { name: g.clone(), count: members.len(), collapsed });
        for m in members {
            if !collapsed {
                lines.push(Line::Row(m.clone()));
            }
            keys.push(m.clone());
        }
    }
    // Then the workspaces that are neither pinned nor in a group.
    for k in &rest {
        if meta(k).and_then(|m| m.group.as_ref()).is_none() {
            lines.push(Line::Row((*k).clone()));
            keys.push((*k).clone());
        }
    }
    (lines, keys)
}

impl Store {
    pub fn get(&self, key: &str) -> WsMeta {
        self.workspaces.get(key).cloned().unwrap_or_default()
    }

    /// Edits one workspace's entry, dropping it when it is back to default.
    pub fn edit(&mut self, key: &str, f: impl FnOnce(&mut WsMeta)) {
        let mut m = self.get(key);
        f(&mut m);
        if m == WsMeta::default() {
            self.workspaces.remove(key);
        } else {
            self.workspaces.insert(key.to_string(), m);
        }
    }

    /// Forgets workspaces that no longer exist and groups nobody is in.
    pub fn prune(&mut self, live: &[String]) {
        self.workspaces.retain(|k, _| live.contains(k));
        let groups: Vec<String> = self.workspaces.values().filter_map(|m| m.group.clone()).collect();
        self.collapsed.retain(|g| groups.contains(g));
        self.group_order.retain(|g| groups.contains(g));
    }

    /// Puts folder `src` before (or after) folder `target` in the folder order.
    pub fn move_group(&mut self, all: &[String], src: &str, target: &str, after: bool) {
        if src == target {
            return;
        }
        let mut order: Vec<String> = self.group_order.iter().filter(|g| all.contains(g)).cloned().collect();
        for g in all {
            if !order.contains(g) {
                order.push(g.clone());
            }
        }
        order.retain(|g| g != src);
        let i = order.iter().position(|g| g == target).map_or(order.len(), |i| i + after as usize);
        order.insert(i, src.to_string());
        self.group_order = order;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn pins_and_groups_order_the_sidebar() {
        let mut st = Store::default();
        st.edit("d", |m| m.pinned = true);
        st.edit("b", |m| m.group = Some("api".into()));
        st.edit("e", |m| m.group = Some("api".into()));
        let (lines, keys) = display(&s(&["a", "b", "c", "d", "e"]), &st);
        assert_eq!(keys, s(&["d", "b", "e", "a", "c"]), "pinned, then groups, then the rest");
        assert_eq!(lines[1], Line::Header { name: "api".into(), count: 2, collapsed: false });
        st.collapsed.push("api".into());
        let (lines, keys) = display(&s(&["a", "b", "c", "d", "e"]), &st);
        assert_eq!(lines.len(), 4, "collapsed members are hidden");
        assert_eq!(keys.len(), 5, "but still in the keyboard order");
    }

    #[test]
    fn folders_can_be_reordered() {
        let mut st = Store::default();
        st.edit("a", |m| m.group = Some("one".into()));
        st.edit("b", |m| m.group = Some("two".into()));
        let all = s(&["one", "two"]);
        st.move_group(&all, "two", "one", false);
        let (lines, _) = display(&s(&["a", "b"]), &st);
        assert_eq!(lines[0], Line::Header { name: "two".into(), count: 1, collapsed: false });
        st.move_group(&all, "two", "one", true);
        let (lines, _) = display(&s(&["a", "b"]), &st);
        assert_eq!(lines[0], Line::Header { name: "one".into(), count: 1, collapsed: false });
    }

    #[test]
    fn statuses_and_colors() {
        assert_eq!(next_status("done"), "todo");
        assert_eq!(next_status("todo"), "working");
        assert_eq!(inferred_status(true, true, true, false), "needs-attention");
        assert_eq!(inferred_status(false, false, false, true), "done");
        assert_eq!(normalize_color("teal").as_deref(), Some("#006B6B"));
        assert_eq!(normalize_color("#a1b").as_deref(), Some("#AA11BB"));
        assert_eq!(normalize_color("zz"), None);
    }

    #[test]
    fn edits_drop_defaults_and_prune() {
        let mut st = Store::default();
        st.edit("a", |m| m.description = Some("x".into()));
        st.edit("a", |m| m.description = None);
        assert!(st.workspaces.is_empty());
        st.edit("a", |m| m.group = Some("g".into()));
        st.collapsed.push("g".into());
        st.prune(&s(&["b"]));
        assert!(st.workspaces.is_empty() && st.collapsed.is_empty());
    }
}
