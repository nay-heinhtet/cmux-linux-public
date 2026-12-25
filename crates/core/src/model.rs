//! Lenient mirror of the cmux-tui `list-workspaces` tree.
//!
//! Every field has a default so a newer server that adds or drops optional
//! fields does not break the app. The server stays the authority: the app
//! rebuilds this model from a fresh snapshot after every tree event.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Tree {
    pub generation: Option<String>,
    pub registry_id: Option<String>,
    pub workspace_revision: Option<u64>,
    pub workspaces: Vec<Workspace>,
    /// The hidden Dock workspace (there is normally one) and where the server
    /// lists it. It is never in `workspaces`, so nothing shows it.
    #[serde(skip)]
    pub dock: Vec<(usize, Workspace)>,
}

/// Name of the server workspace that holds every window's Dock shell. A name,
/// not a key, because the server never accepts a used key again.
pub const DOCK_WORKSPACE: &str = "cmux-linux:dock";

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Workspace {
    pub id: u64,
    pub key: String,
    pub name: Option<String>,
    pub resource_id: Option<String>,
    pub active: bool,
    pub screens: Vec<Screen>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Screen {
    pub id: u64,
    pub name: Option<String>,
    pub active: bool,
    pub active_pane: Option<u64>,
    pub zoomed_pane: Option<u64>,
    pub layout: Option<Layout>,
    pub panes: Vec<Pane>,
    pub resource_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Layout {
    Leaf {
        pane: u64,
    },
    Split {
        a: Box<Layout>,
        b: Box<Layout>,
        dir: SplitDir,
        ratio: f64,
        #[serde(default)]
        split: Option<u64>,
    },
    Stack {
        expanded: u64,
        panes: Vec<u64>,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    Right,
    Down,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Pane {
    pub id: u64,
    pub name: Option<String>,
    pub active_tab: usize,
    pub resource_id: Option<String>,
    pub tabs: Vec<Tab>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Tab {
    pub surface: u64,
    pub kind: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub dead: bool,
    pub url: Option<String>,
    pub notification: Option<Value>,
    pub tab_resource_id: Option<String>,
    pub terminal_resource_id: Option<String>,
    /// 32-char terminal UUID, used by `close-terminal`.
    pub terminal_id: Option<String>,
    pub browser_status: Option<String>,
    /// The grid the server gives this terminal, shared by every view of it.
    pub size: Option<GridSize>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct GridSize {
    pub cols: i64,
    pub rows: i64,
}

impl Tab {
    /// Whether a view of this many cells shows the terminal's grid exactly.
    pub fn fits(&self, cols: i64, rows: i64) -> bool {
        self.size.is_none_or(|s| s.cols == cols && s.rows == rows)
    }
}

impl Tree {
    pub fn from_value(v: &Value) -> Result<Self, serde_json::Error> {
        let mut tree = Tree::deserialize(v)?;
        let mut at = 0;
        let mut dock = Vec::new();
        tree.workspaces.retain(|w| {
            let hidden = w.name.as_deref() == Some(DOCK_WORKSPACE);
            if hidden {
                dock.push((at, w.clone()));
            }
            at += 1;
            !hidden
        });
        tree.dock = dock;
        Ok(tree)
    }

    /// The server's index for the place at `index` of `workspaces`.
    pub fn server_index(&self, index: usize) -> usize {
        self.dock.iter().fold(index, |i, (at, _)| if *at <= i { i + 1 } else { i })
    }

    /// Every tab of the Dock shells.
    pub fn dock_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.dock.iter().flat_map(|(_, w)| w.all_tabs().map(|(_, t)| t))
    }

    pub fn workspace(&self, key: &str) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.key == key)
    }

    /// Finds the workspace, screen and pane holding a surface.
    pub fn locate_surface(&self, surface: u64) -> Option<(&Workspace, &Screen, &Pane, usize)> {
        for w in &self.workspaces {
            for s in &w.screens {
                for p in &s.panes {
                    if let Some(i) = p.tabs.iter().position(|t| t.surface == surface) {
                        return Some((w, s, p, i));
                    }
                }
            }
        }
        None
    }

    pub fn locate_pane(&self, pane: u64) -> Option<(&Workspace, &Screen, &Pane)> {
        for w in &self.workspaces {
            for s in &w.screens {
                if let Some(p) = s.panes.iter().find(|p| p.id == pane) {
                    return Some((w, s, p));
                }
            }
        }
        None
    }
}

impl Workspace {
    /// The name shown in the sidebar. The server defaults unnamed workspaces
    /// to their zero-based count, so a bare name is kept as is.
    pub fn display_name(&self) -> String {
        match &self.name {
            Some(n) if !n.is_empty() => n.clone(),
            _ => format!("Workspace {}", self.id),
        }
    }

    /// The screen this frontend shows. Screens are not exposed as a separate
    /// UI concept in the Mac app; the server's default-active screen is used.
    pub fn main_screen(&self) -> Option<&Screen> {
        self.screens.iter().find(|s| s.active).or(self.screens.first())
    }

    pub fn all_tabs(&self) -> impl Iterator<Item = (&Pane, &Tab)> {
        self.screens.iter().flat_map(|s| s.panes.iter().flat_map(|p| p.tabs.iter().map(move |t| (p, t))))
    }

    pub fn terminal_ids(&self) -> Vec<String> {
        self.all_tabs().filter_map(|(_, t)| t.terminal_resource_id.clone()).collect()
    }
}

impl Screen {
    pub fn pane(&self, id: u64) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    /// A structural signature of the split tree. Ratios are left out so a
    /// divider drag does not rebuild the widgets; zoom is included.
    pub fn layout_signature(&self) -> String {
        fn walk(l: &Layout, out: &mut String) {
            match l {
                Layout::Leaf { pane } => out.push_str(&format!("L{pane}")),
                Layout::Split { a, b, dir, .. } => {
                    out.push_str(if *dir == SplitDir::Right { "(R " } else { "(D " });
                    walk(a, out);
                    out.push(' ');
                    walk(b, out);
                    out.push(')');
                }
                Layout::Stack { expanded, panes } => out.push_str(&format!("S{expanded}{panes:?}")),
            }
        }
        let mut s = String::new();
        if let Some(l) = &self.layout {
            walk(l, &mut s);
        }
        if let Some(z) = self.zoomed_pane {
            s.push_str(&format!(" Z{z}"));
        }
        s
    }

    /// Pane ids in reading order (left to right, top to bottom).
    pub fn pane_order(&self) -> Vec<u64> {
        fn walk(l: &Layout, out: &mut Vec<u64>) {
            match l {
                Layout::Leaf { pane } => out.push(*pane),
                Layout::Split { a, b, .. } => {
                    walk(a, out);
                    walk(b, out);
                }
                Layout::Stack { panes, .. } => out.extend(panes),
            }
        }
        let mut v = Vec::new();
        if let Some(l) = &self.layout {
            walk(l, &mut v);
        }
        v
    }
}

impl Tab {
    pub fn is_browser(&self) -> bool {
        self.kind == "browser"
    }

    pub fn label(&self) -> String {
        if let Some(n) = self.name.as_ref().filter(|n| !n.is_empty()) {
            return n.clone();
        }
        if let Some(t) = self.title.as_ref().filter(|t| !t.is_empty()) {
            return t.clone();
        }
        if self.is_browser() {
            return self.url.clone().unwrap_or_else(|| "Browser".into());
        }
        "Terminal".into()
    }

    pub fn has_notification(&self) -> bool {
        matches!(&self.notification, Some(v) if !v.is_null())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> Value {
        json!({"workspace_revision":3,"generation":"g","workspaces":[
            {"id":1,"key":"k1","name":"alpha","active":true,"screens":[{"id":4,"active":true,"active_pane":3,
              "layout":{"type":"split","dir":"right","ratio":0.5,"split":7,
                        "a":{"type":"leaf","pane":3},"b":{"type":"leaf","pane":6}},
              "panes":[{"id":3,"active_tab":0,"tabs":[{"surface":2,"kind":"pty","title":"sh","terminal_resource_id":"term_a","new_field":1}]},
                       {"id":6,"active_tab":0,"tabs":[{"surface":8,"kind":"browser","url":"https://x"}]}]}]},
            {"id":9,"key":"k2","name":"","screens":[]}]})
    }

    #[test]
    fn parses_and_ignores_unknown_fields() {
        let t = Tree::from_value(&sample()).unwrap();
        assert_eq!(t.workspaces.len(), 2);
        assert_eq!(t.workspaces[1].display_name(), "Workspace 9");
        let s = t.workspaces[0].main_screen().unwrap();
        assert_eq!(s.pane_order(), vec![3, 6]);
        assert_eq!(s.layout_signature(), "(R L3 L6)");
        assert_eq!(t.workspaces[0].terminal_ids(), vec!["term_a"]);
    }

    #[test]
    fn a_grid_of_another_size_does_not_fit() {
        let tab: Tab = serde_json::from_value(json!({"surface":1,"size":{"cols":80,"rows":24}})).unwrap();
        assert!(tab.fits(80, 24));
        assert!(!tab.fits(120, 24));
        assert!(!tab.fits(80, 40));
        // A server that reports no size gives nothing to correct.
        assert!(Tab::default().fits(80, 24));
    }

    #[test]
    fn locates_surfaces() {
        let t = Tree::from_value(&sample()).unwrap();
        let (w, _, p, i) = t.locate_surface(8).unwrap();
        assert_eq!((w.key.as_str(), p.id, i), ("k1", 6, 0));
        assert!(t.locate_surface(99).is_none());
    }

    #[test]
    fn fraction_target_picks_side() {
        let t = Tree::from_value(&sample()).unwrap();
        let l = t.workspaces[0].main_screen().unwrap().layout.clone().unwrap();
        assert_eq!(l.fraction_target(3, true, 0.3), Some((7, 0.3)));
        assert_eq!(l.fraction_target(6, true, 0.7), Some((7, 0.3)));
        assert_eq!(l.fraction_target(6, false, 0.5), None);
    }

    #[test]
    fn tab_labels_fall_back() {
        let t = Tree::from_value(&sample()).unwrap();
        let s = t.workspaces[0].main_screen().unwrap();
        assert_eq!(s.panes[0].tabs[0].label(), "sh");
        assert_eq!(s.panes[1].tabs[0].label(), "https://x");
    }
}

/// Direction of a keyboard pane resize (Mac `resizePane*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeDir {
    Left,
    Right,
    Up,
    Down,
}

impl Layout {
    fn leaves(&self) -> usize {
        match self {
            Layout::Leaf { .. } | Layout::Stack { .. } => 1,
            Layout::Split { a, b, .. } => a.leaves() + b.leaves(),
        }
    }

    fn contains(&self, pane: u64) -> bool {
        match self {
            Layout::Leaf { pane: p } => *p == pane,
            Layout::Stack { panes, .. } => panes.contains(&pane),
            Layout::Split { a, b, .. } => a.contains(pane) || b.contains(pane),
        }
    }

    /// Splits from the root down to `pane`: (split id, dir, ratio).
    fn path_to(&self, pane: u64) -> Vec<(u64, SplitDir, f64)> {
        let mut out = Vec::new();
        let mut cur = self;
        while let Layout::Split { a, b, dir, ratio, split } = cur {
            if let Some(id) = split {
                out.push((*id, *dir, *ratio));
            }
            cur = if a.contains(pane) { a } else if b.contains(pane) { b } else { break };
        }
        out
    }

    /// Moves the nearest divider on the matching axis by `step`.
    /// Returns (split id, new ratio), clamped like the server (0.05..0.95).
    pub fn resize_target(&self, pane: u64, dir: ResizeDir, step: f64) -> Option<(u64, f64)> {
        let axis = match dir {
            ResizeDir::Left | ResizeDir::Right => SplitDir::Right,
            ResizeDir::Up | ResizeDir::Down => SplitDir::Down,
        };
        let (id, _, ratio) = self.path_to(pane).into_iter().rev().find(|(_, d, _)| *d == axis)?;
        let delta = match dir {
            ResizeDir::Left | ResizeDir::Up => -step,
            ResizeDir::Right | ResizeDir::Down => step,
        };
        Some((id, ((ratio + delta).clamp(0.05, 0.95) * 10_000.0).round() / 10_000.0))
    }

    /// The divider that makes `pane` take `fraction` of its nearest
    /// ancestor split on the axis (tmux `resize-pane -x 30%`, `split -l 70%`).
    pub fn fraction_target(&self, pane: u64, horizontal: bool, fraction: f64) -> Option<(u64, f64)> {
        let axis = if horizontal { SplitDir::Right } else { SplitDir::Down };
        let mut found = None;
        let mut cur = self;
        while let Layout::Split { a, b, dir, split, .. } = cur {
            let in_a = a.contains(pane);
            if !in_a && !b.contains(pane) {
                break;
            }
            if *dir == axis
                && let Some(id) = split
            {
                found = Some((*id, in_a));
            }
            cur = if in_a { a } else { b };
        }
        let (id, in_a) = found?;
        let r = if in_a { fraction } else { 1.0 - fraction };
        Some((id, (r.clamp(0.05, 0.95) * 10_000.0).round() / 10_000.0))
    }

    /// Ratios that give every pane the same share along each axis.
    pub fn equalized(&self) -> Vec<(u64, f64)> {
        fn same_axis_leaves(l: &Layout, axis: SplitDir) -> usize {
            match l {
                Layout::Split { a, b, dir, .. } if *dir == axis => same_axis_leaves(a, axis) + same_axis_leaves(b, axis),
                _ => 1,
            }
        }
        let mut out = Vec::new();
        fn walk(l: &Layout, out: &mut Vec<(u64, f64)>) {
            if let Layout::Split { a, b, dir, split, .. } = l {
                let (na, nb) = (same_axis_leaves(a, *dir), same_axis_leaves(b, *dir));
                if let Some(id) = split {
                    out.push((*id, na as f64 / (na + nb) as f64));
                }
                walk(a, out);
                walk(b, out);
            }
        }
        let _ = self.leaves();
        walk(self, &mut out);
        out
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn grid() -> Layout {
        // (R (D 1 2) (D 3 4)) with split ids 10, 11, 12
        let leaf = |p| Box::new(Layout::Leaf { pane: p });
        Layout::Split {
            dir: SplitDir::Right,
            ratio: 0.5,
            split: Some(10),
            a: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.5, split: Some(11), a: leaf(1), b: leaf(2) }),
            b: Box::new(Layout::Split { dir: SplitDir::Down, ratio: 0.7, split: Some(12), a: leaf(3), b: leaf(4) }),
        }
    }

    #[test]
    fn resize_picks_the_nearest_matching_axis() {
        let g = grid();
        assert_eq!(g.resize_target(4, ResizeDir::Up, 0.05), Some((12, 0.65)));
        assert_eq!(g.resize_target(4, ResizeDir::Left, 0.05), Some((10, 0.45)));
        assert_eq!(g.resize_target(1, ResizeDir::Right, 0.6), Some((10, 0.95)));
        assert_eq!(Layout::Leaf { pane: 1 }.resize_target(1, ResizeDir::Left, 0.1), None);
    }

    #[test]
    fn equalize_counts_same_axis_panes() {
        // (R 1 (R 2 3)) -> outer 1/3, inner 1/2
        let leaf = |p| Box::new(Layout::Leaf { pane: p });
        let l = Layout::Split {
            dir: SplitDir::Right,
            ratio: 0.5,
            split: Some(1),
            a: leaf(1),
            b: Box::new(Layout::Split { dir: SplitDir::Right, ratio: 0.9, split: Some(2), a: leaf(2), b: leaf(3) }),
        };
        let e = l.equalized();
        assert_eq!(e[1], (2, 0.5));
        assert!((e[0].1 - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(grid().equalized(), vec![(10, 0.5), (11, 0.5), (12, 0.5)]);
    }

    #[test]
    fn the_dock_workspace_is_hidden_but_keeps_its_place() {
        let tree = Tree::from_value(&serde_json::json!({"workspaces": [
            {"key": "a"},
            {"key": "d", "name": DOCK_WORKSPACE, "screens": [{"panes": [{"tabs": [{"surface": 7, "name": "dock:w1"}]}]}]},
            {"key": "b"},
        ]}))
        .unwrap();
        assert_eq!(tree.workspaces.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(tree.dock_tabs().map(|t| t.surface).collect::<Vec<_>>(), [7]);
        assert_eq!((tree.server_index(0), tree.server_index(1)), (0, 2));
    }
}
