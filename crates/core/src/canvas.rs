//! Canvas layout (Mac `Sources/Canvas`, `CmuxCanvas`): a workspace's panes
//! float at free frames instead of tiling. The split tree is left alone, so
//! switching back to splits restores it. Frames are canvas points and are
//! kept per workspace in the shared `canvas` projection.

use crate::model::{Layout, SplitDir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub const MIN_W: f64 = 240.0;
pub const MIN_H: f64 = 160.0;
const GAP: f64 = 24.0;

impl Frame {
    pub fn clamped(self) -> Frame {
        Frame { x: self.x.max(0.0), y: self.y.max(0.0), w: self.w.max(MIN_W), h: self.h.max(MIN_H) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasState {
    #[serde(default)]
    pub canvas: bool,
    /// Pane id (as a string, for JSON) -> frame.
    #[serde(default)]
    pub frames: BTreeMap<String, Frame>,
    /// Back-to-front order of pane ids.
    #[serde(default)]
    pub order: Vec<u64>,
}

impl CanvasState {
    pub fn frame(&self, pane: u64) -> Option<Frame> {
        self.frames.get(&pane.to_string()).copied()
    }

    pub fn set(&mut self, pane: u64, f: Frame) {
        self.frames.insert(pane.to_string(), f.clamped());
        self.raise(pane);
    }

    pub fn raise(&mut self, pane: u64) {
        self.order.retain(|p| *p != pane);
        self.order.push(pane);
    }

    /// Gives every live pane a frame (new panes are placed to the right of
    /// the others, first entry seeds from the split geometry) and drops
    /// frames of panes that are gone. Returns true when something changed.
    pub fn reconcile(&mut self, layout: Option<&Layout>, panes: &[u64], size: (f64, f64)) -> bool {
        let before = self.clone();
        self.frames.retain(|k, _| k.parse().is_ok_and(|p: u64| panes.contains(&p)));
        self.order.retain(|p| panes.contains(p));
        if self.frames.is_empty()
            && let Some(l) = layout
        {
            for (p, f) in seed(l, size.0, size.1) {
                self.frames.insert(p.to_string(), f);
            }
        }
        for p in panes {
            if self.frame(*p).is_none() {
                let right = self.frames.values().map(|f| f.x + f.w).fold(0.0, f64::max);
                self.frames.insert(p.to_string(), Frame { x: right + GAP, y: GAP, w: 640.0, h: 420.0 });
            }
            if !self.order.contains(p) {
                self.order.push(*p);
            }
        }
        *self != before
    }

    /// The canvas size that holds every pane, plus a margin.
    pub fn extent(&self) -> (f64, f64) {
        let w = self.frames.values().map(|f| f.x + f.w).fold(0.0, f64::max);
        let h = self.frames.values().map(|f| f.y + f.h).fold(0.0, f64::max);
        (w + 200.0, h + 200.0)
    }

    /// Mac `canvas.align`: tidy, edge alignment, equal sizes, distribution.
    pub fn align(&mut self, cmd: &str) -> Result<(), String> {
        let ids: Vec<String> = self.frames.keys().cloned().collect();
        if ids.is_empty() {
            return Ok(());
        }
        let fs: Vec<Frame> = ids.iter().map(|k| self.frames[k]).collect();
        let min = |g: fn(&Frame) -> f64| fs.iter().map(g).fold(f64::MAX, f64::min);
        let max = |g: fn(&Frame) -> f64| fs.iter().map(g).fold(f64::MIN, f64::max);
        let mut out = fs.clone();
        match cmd {
            "tidy" => {
                // A near-square grid in reading order, sizes kept.
                let mut idx: Vec<usize> = (0..fs.len()).collect();
                idx.sort_by(|a, b| (fs[*a].y, fs[*a].x).partial_cmp(&(fs[*b].y, fs[*b].x)).unwrap());
                let cols = (fs.len() as f64).sqrt().ceil() as usize;
                let (mut x, mut y, mut row_h) = (GAP, GAP, 0.0f64);
                for (n, i) in idx.into_iter().enumerate() {
                    if n > 0 && n % cols == 0 {
                        x = GAP;
                        y += row_h + GAP;
                        row_h = 0.0;
                    }
                    out[i].x = x;
                    out[i].y = y;
                    x += fs[i].w + GAP;
                    row_h = row_h.max(fs[i].h);
                }
            }
            "align-left" => out.iter_mut().for_each(|f| f.x = min(|f| f.x)),
            "align-top" => out.iter_mut().for_each(|f| f.y = min(|f| f.y)),
            "align-right" => {
                let r = max(|f| f.x + f.w);
                out.iter_mut().for_each(|f| f.x = r - f.w)
            }
            "align-bottom" => {
                let b = max(|f| f.y + f.h);
                out.iter_mut().for_each(|f| f.y = b - f.h)
            }
            "equalize-widths" => {
                let w = fs.iter().map(|f| f.w).sum::<f64>() / fs.len() as f64;
                out.iter_mut().for_each(|f| f.w = w)
            }
            "equalize-heights" => {
                let h = fs.iter().map(|f| f.h).sum::<f64>() / fs.len() as f64;
                out.iter_mut().for_each(|f| f.h = h)
            }
            "distribute-horizontally" | "distribute-vertically" => {
                let horiz = cmd.ends_with("horizontally");
                let mut idx: Vec<usize> = (0..fs.len()).collect();
                let key = |f: &Frame| if horiz { f.x } else { f.y };
                idx.sort_by(|a, b| key(&fs[*a]).partial_cmp(&key(&fs[*b])).unwrap());
                let mut at = key(&fs[idx[0]]);
                for i in idx {
                    if horiz { out[i].x = at; at += fs[i].w + GAP } else { out[i].y = at; at += fs[i].h + GAP }
                }
            }
            o => {
                return Err(format!(
                    "unknown align command {o} (tidy, align-left, align-right, align-top, align-bottom, equalize-widths, equalize-heights, distribute-horizontally, distribute-vertically)"
                ));
            }
        }
        for (k, f) in ids.into_iter().zip(out) {
            self.frames.insert(k, f.clamped());
        }
        Ok(())
    }
}

/// Frames that look like the split layout on a `w`×`h` canvas.
pub fn seed(layout: &Layout, w: f64, h: f64) -> Vec<(u64, Frame)> {
    fn walk(l: &Layout, f: Frame, out: &mut Vec<(u64, Frame)>) {
        match l {
            Layout::Leaf { pane } => out.push((*pane, f)),
            Layout::Stack { expanded, .. } => out.push((*expanded, f)),
            Layout::Split { a, b, dir, ratio, .. } => {
                let r = ratio.clamp(0.05, 0.95);
                let (fa, fb) = if *dir == SplitDir::Right {
                    let wa = f.w * r;
                    (Frame { w: wa, ..f }, Frame { x: f.x + wa, w: f.w - wa, ..f })
                } else {
                    let ha = f.h * r;
                    (Frame { h: ha, ..f }, Frame { y: f.y + ha, h: f.h - ha, ..f })
                };
                walk(a, fa, out);
                walk(b, fb, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(layout, Frame { x: 0.0, y: 0.0, w, h }, &mut out);
    out.into_iter().map(|(p, f)| (p, Frame { x: f.x + 4.0, y: f.y + 4.0, w: f.w - 8.0, h: f.h - 8.0 }.clamped())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Layout {
        Layout::Split { a: Box::new(Layout::Leaf { pane: 1 }), b: Box::new(Layout::Leaf { pane: 2 }), dir: SplitDir::Right, ratio: 0.5, split: Some(9) }
    }

    #[test]
    fn seeds_from_splits_and_adds_new_panes() {
        let mut s = CanvasState::default();
        assert!(s.reconcile(Some(&two()), &[1, 2], (1000.0, 600.0)));
        assert_eq!(s.frame(1).unwrap().x, 4.0);
        assert_eq!(s.frame(2).unwrap().x, 504.0);
        assert!(s.reconcile(Some(&two()), &[1, 2, 3], (1000.0, 600.0)));
        assert!(s.frame(3).unwrap().x > 990.0);
        assert!(!s.reconcile(Some(&two()), &[1, 2, 3], (1000.0, 600.0)));
        s.reconcile(None, &[2, 3], (1000.0, 600.0));
        assert!(s.frame(1).is_none());
        assert_eq!(s.order, vec![2, 3]);
    }

    #[test]
    fn aligns_and_tidies() {
        let mut s = CanvasState::default();
        s.set(1, Frame { x: 10.0, y: 300.0, w: 300.0, h: 200.0 });
        s.set(2, Frame { x: 500.0, y: 40.0, w: 400.0, h: 250.0 });
        s.align("align-top").unwrap();
        assert_eq!(s.frame(1).unwrap().y, 40.0);
        s.align("align-right").unwrap();
        assert_eq!(s.frame(1).unwrap().x + 300.0, 900.0);
        s.align("tidy").unwrap();
        let (a, b) = (s.frame(1).unwrap(), s.frame(2).unwrap());
        assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "tidy must not overlap");
        assert!(s.align("spin").is_err());
    }

    #[test]
    fn frames_have_a_minimum() {
        let mut s = CanvasState::default();
        s.set(1, Frame { x: -5.0, y: 0.0, w: 10.0, h: 10.0 });
        assert_eq!(s.frame(1).unwrap(), Frame { x: 0.0, y: 0.0, w: MIN_W, h: MIN_H });
    }
}
