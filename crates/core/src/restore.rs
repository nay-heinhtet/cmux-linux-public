//! Rebuilding a workspace layout after its processes are gone (reboot).
//!
//! The server journal keeps workspaces, but panes whose terminals died are
//! dropped. The app saves each workspace's split tree and tabs in its window
//! projection and, when a workspace comes back empty, replays this plan:
//! fresh shells in the same folders, browser tabs at the same URLs, the same
//! split ratios. Old scrollback is replayed from files the app saved.

use crate::model::{Layout, Pane, Screen, SplitDir};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct SavedTab {
    /// "pty" or "browser".
    pub kind: String,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub name: Option<String>,
    /// `term_…` resource id of the terminal whose scrollback was saved.
    pub terminal: Option<String>,
    /// The agent chat last seen in this tab, offered again after a rebuild.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<Chat>,
}

/// The link from a tab to an agent chat the agent keeps on disk.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Chat {
    /// "claude".
    pub agent: String,
    /// The agent's own id for the chat.
    pub session: String,
    /// The folder it ran in.
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct SavedPane {
    pub id: u64,
    pub tabs: Vec<SavedTab>,
    pub active: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct SavedLayout {
    pub layout: Layout,
    pub panes: Vec<SavedPane>,
    #[serde(default)]
    pub zoomed: Option<u64>,
}

/// One step of a rebuild. Pane ids are the saved (old) ids; the executor
/// maps them to the new ids it gets back from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Create the workspace's first terminal; it becomes pane `pane`.
    Root { pane: u64, cwd: Option<String> },
    /// Split pane `target` in `dir`; the new pane becomes `pane`.
    Split { target: u64, dir: SplitDir, pane: u64, cwd: Option<String> },
}

impl SavedLayout {
    /// Captures a screen and the per-tab details the caller resolved.
    pub fn capture(screen: &Screen, mut tab: impl FnMut(&Pane, usize) -> SavedTab) -> Option<Self> {
        let layout = screen.layout.clone()?;
        let mut panes = Vec::new();
        for p in &screen.panes {
            let mut tabs = Vec::new();
            for i in 0..p.tabs.len() {
                tabs.push(tab(p, i));
            }
            panes.push(SavedPane { id: p.id, tabs, active: p.active_tab });
        }
        Some(Self { layout, panes, zoomed: screen.zoomed_pane })
    }

    /// The chat links held here, by terminal.
    pub fn chats(&self) -> HashMap<String, Chat> {
        self.panes
            .iter()
            .flat_map(|p| &p.tabs)
            .filter_map(|t| Some((t.terminal.clone()?, t.chat.clone()?)))
            .collect()
    }

    /// Links each tab to the chat known for its terminal.
    pub fn set_chats(&mut self, chats: &HashMap<String, Chat>) {
        for tab in self.panes.iter_mut().flat_map(|p| &mut p.tabs) {
            tab.chat = tab.terminal.as_ref().and_then(|t| chats.get(t)).cloned();
            if let Some(c) = &mut tab.chat
                && c.cwd.is_none()
            {
                c.cwd = tab.cwd.clone();
            }
        }
    }

    /// What a person would see: the splits and, per pane, each tab's kind,
    /// folder, address and name. Server ids are left out, so the same layout
    /// rebuilt with new ids compares equal.
    pub fn outline(&self) -> String {
        fn walk(s: &SavedLayout, l: &Layout, out: &mut String) {
            match l {
                Layout::Split { a, b, dir, .. } => {
                    out.push_str(&format!("({dir:?} "));
                    walk(s, a, out);
                    walk(s, b, out);
                    out.push(')');
                }
                Layout::Leaf { pane } | Layout::Stack { expanded: pane, .. } => {
                    let tabs = s.panes.iter().filter(|p| p.id == *pane).flat_map(|p| &p.tabs);
                    out.push_str(&format!("{:?}", tabs.map(|t| (&t.kind, &t.cwd, &t.url, &t.name)).collect::<Vec<_>>()));
                }
            }
        }
        let mut out = String::new();
        walk(self, &self.layout, &mut out);
        out
    }

    fn first_cwd(&self, pane: u64) -> Option<String> {
        self.panes.iter().find(|p| p.id == pane)?.tabs.iter().find_map(|t| t.cwd.clone())
    }

    /// Structural steps that recreate the split tree, root first.
    pub fn plan(&self) -> Vec<Step> {
        fn first_leaf(l: &Layout) -> u64 {
            match l {
                Layout::Leaf { pane } => *pane,
                Layout::Stack { expanded, .. } => *expanded,
                Layout::Split { a, .. } => first_leaf(a),
            }
        }
        fn walk(s: &SavedLayout, l: &Layout, out: &mut Vec<Step>) {
            if let Layout::Split { a, b, dir, .. } = l {
                // Splitting the pane that will become `a`'s first leaf puts
                // `b` beside the whole of `a`, preserving the tree shape.
                let target = first_leaf(a);
                let pane = first_leaf(b);
                out.push(Step::Split { target, dir: *dir, pane, cwd: s.first_cwd(pane) });
                walk(s, a, out);
                walk(s, b, out);
            }
        }
        let root = first_leaf(&self.layout);
        let mut out = vec![Step::Root { pane: root, cwd: self.first_cwd(root) }];
        walk(self, &self.layout, &mut out);
        out
    }

    /// Pairs saved split ratios with the rebuilt tree's split ids by shape.
    pub fn ratios_for(&self, rebuilt: &Layout) -> Vec<(u64, f64)> {
        fn walk(old: &Layout, new: &Layout, out: &mut Vec<(u64, f64)>) {
            if let (Layout::Split { a, b, ratio, .. }, Layout::Split { a: na, b: nb, split: Some(id), .. }) = (old, new) {
                out.push((*id, *ratio));
                walk(a, na, out);
                walk(b, nb, out);
            }
        }
        let mut out = Vec::new();
        walk(&self.layout, rebuilt, &mut out);
        out
    }
}

/// True when a workspace lost every terminal its saved layout had (after a
/// reboot only process-free browser tabs survive). The whole layout is then
/// rebuilt; surviving browser tabs are recreated from their saved URLs.
pub fn needs_rebuild(saved: &SavedLayout, current_pty_tabs: usize) -> bool {
    current_pty_tabs == 0 && saved.panes.iter().any(|p| p.tabs.iter().any(|t| t.kind != "browser"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(p: u64) -> Box<Layout> {
        Box::new(Layout::Leaf { pane: p })
    }

    fn grid() -> SavedLayout {
        // (R 0.35 (D 0.5 1 2) (D 0.7 3 4))
        let layout = Layout::Split {
            dir: SplitDir::Right,
            ratio: 0.35,
            split: Some(10),
            a: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.5, split: Some(11), a: leaf(1), b: leaf(2) }),
            b: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.7, split: Some(12), a: leaf(3), b: leaf(4) }),
        };
        let tab = |cwd: &str| SavedTab { kind: "pty".into(), cwd: Some(cwd.into()), ..Default::default() };
        SavedLayout {
            layout,
            panes: (1..=4).map(|i| SavedPane { id: i, tabs: vec![tab(&format!("/d{i}"))], active: 0 }).collect(),
            zoomed: None,
        }
    }

    #[test]
    fn plan_rebuilds_a_grid_root_first() {
        let p = grid().plan();
        assert_eq!(p[0], Step::Root { pane: 1, cwd: Some("/d1".into()) });
        assert_eq!(p[1], Step::Split { target: 1, dir: SplitDir::Right, pane: 3, cwd: Some("/d3".into()) });
        assert_eq!(p[2], Step::Split { target: 1, dir: SplitDir::Down, pane: 2, cwd: Some("/d2".into()) });
        assert_eq!(p[3], Step::Split { target: 3, dir: SplitDir::Down, pane: 4, cwd: Some("/d4".into()) });
        assert_eq!(p.len(), 4);
    }

    #[test]
    fn ratios_pair_by_shape() {
        let rebuilt = Layout::Split {
            dir: SplitDir::Right,
            ratio: 0.5,
            split: Some(90),
            a: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.5, split: Some(91), a: leaf(7), b: leaf(8) }),
            b: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.5, split: Some(92), a: leaf(9), b: leaf(6) }),
        };
        assert_eq!(grid().ratios_for(&rebuilt), vec![(90, 0.35), (91, 0.5), (92, 0.7)]);
    }

    #[test]
    fn rebuild_only_when_empty() {
        assert!(needs_rebuild(&grid(), 0));
        assert!(!needs_rebuild(&grid(), 2));
        let mut browsers_only = grid();
        browsers_only.panes.iter_mut().for_each(|p| p.tabs.iter_mut().for_each(|t| t.kind = "browser".into()));
        assert!(!needs_rebuild(&browsers_only, 0));
        let round: SavedLayout = serde_json::from_value(serde_json::to_value(grid()).unwrap()).unwrap();
        assert_eq!(round, grid());
    }

    fn one_tab(terminal: &str, cwd: &str) -> SavedLayout {
        let tab = SavedTab { kind: "pty".into(), cwd: Some(cwd.into()), terminal: Some(terminal.into()), ..Default::default() };
        SavedLayout { layout: Layout::Leaf { pane: 1 }, panes: vec![SavedPane { id: 1, tabs: vec![tab], active: 0 }], zoomed: None }
    }

    fn chat(id: &str, cwd: Option<&str>) -> Chat {
        Chat { agent: "claude".into(), session: id.into(), cwd: cwd.map(Into::into) }
    }

    #[test]
    fn chat_links_follow_their_terminal() {
        let mut l = one_tab("term_a", "/proj");
        l.set_chats(&HashMap::from([("term_a".into(), chat("s1", None))]));
        assert_eq!(l.panes[0].tabs[0].chat, Some(chat("s1", Some("/proj"))), "a new link takes the tab's folder");
        let known = l.chats();
        let mut later = one_tab("term_a", "/elsewhere");
        later.set_chats(&known);
        assert_eq!(later.panes[0].tabs[0].chat, Some(chat("s1", Some("/proj"))), "a kept link keeps its folder");
        let mut other = one_tab("term_b", "/proj");
        other.set_chats(&known);
        assert_eq!(other.panes[0].tabs[0].chat, None);
    }

    #[test]
    fn state_saved_without_chat_links_loads() {
        let t: SavedTab = serde_json::from_str(r#"{"kind":"pty","cwd":"/a","terminal":"term_a"}"#).unwrap();
        assert_eq!(t.chat, None);
        assert!(!serde_json::to_string(&t).unwrap().contains("chat"), "no link, no new key");
    }

    #[test]
    fn outline_ignores_ids_but_not_content() {
        let a = one_tab("term_a", "/proj");
        let mut b = one_tab("term_b", "/proj");
        b.layout = Layout::Leaf { pane: 7 };
        b.panes[0].id = 7;
        assert_eq!(a.outline(), b.outline());
        assert_ne!(a.outline(), one_tab("term_a", "/other").outline());
        let mut two = a.clone();
        let extra = two.panes[0].tabs[0].clone();
        two.panes[0].tabs.push(extra);
        assert_ne!(a.outline(), two.outline());
    }
}
