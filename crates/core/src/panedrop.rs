//! Pane drag and drop (Mac `PaneDropRouting`): which zone of a pane a drop
//! lands in, the overlay showing where the pane will go, and what the drop
//! asks the server to do.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl Zone {
    /// The `--split` direction for an edge zone.
    pub fn split_dir(self) -> Option<&'static str> {
        match self {
            Zone::Left => Some("left"),
            Zone::Right => Some("right"),
            Zone::Top => Some("up"),
            Zone::Bottom => Some("down"),
            Zone::Center => None,
        }
    }
}

/// Mac `PaneDropRouting.zone`: an edge band is a quarter of the pane, at
/// least 80 px; left/right win over top/bottom. `y` grows downward.
pub fn zone(x: f64, y: f64, w: f64, h: f64) -> Zone {
    let hx = (w * 0.25).max(80.0);
    let vy = (h * 0.25).max(80.0);
    if x < hx {
        Zone::Left
    } else if x > w - hx {
        Zone::Right
    } else if y < vy {
        Zone::Top
    } else if y > h - vy {
        Zone::Bottom
    } else {
        Zone::Center
    }
}

/// Mac `PaneDropRouting.overlayFrame`: (x, y, w, h) of the translucent
/// overlay, the half the dropped pane will take (center: the whole pane).
pub fn overlay(z: Zone, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let (mx, my) = (w / 2.0, h / 2.0);
    let c = |v: f64| v.max(0.0);
    match z {
        Zone::Center => (10.0, 10.0, c(w - 20.0), c(h - 20.0)),
        Zone::Left => (8.0, 8.0, c(mx - 12.0), c(h - 16.0)),
        Zone::Right => (mx + 4.0, 8.0, c(w - mx - 12.0), c(h - 16.0)),
        Zone::Top => (8.0, 8.0, c(w - 16.0), c(my - 12.0)),
        Zone::Bottom => (8.0, my + 4.0, c(w - 16.0), c(h - my - 12.0)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Dropped on itself: nothing happens.
    Nothing,
    /// `pane <src> move --to-pane <target> [--split dir] --focus`.
    MovePane { src: u64, target: u64, split: Option<&'static str> },
    /// One tab of a multi-tab pane joins another pane as a tab.
    TabIntoPane { surface: u64, target: u64 },
    /// One tab of a multi-tab pane: into a pane of its own, then split off
    /// the target (which may be its old pane).
    TabSplit { surface: u64, src: u64, target: u64, split: &'static str },
}

/// What a drop does. A tab from a single-tab pane moves the whole pane.
pub fn plan(src: u64, src_tabs: usize, surface: u64, target: u64, z: Zone) -> Plan {
    let whole = src_tabs <= 1;
    match (whole, z.split_dir()) {
        (true, _) if src == target => Plan::Nothing,
        (true, split) => Plan::MovePane { src, target, split },
        (false, None) if src == target => Plan::Nothing,
        (false, None) => Plan::TabIntoPane { surface, target },
        (false, Some(split)) => Plan::TabSplit { surface, src, target, split },
    }
}

/// Drag payload carried by a tab: `cmux-tab:<pane>:<surface>`.
pub fn payload(pane: u64, surface: u64) -> String {
    format!("cmux-tab:{pane}:{surface}")
}

pub fn parse_payload(s: &str) -> Option<(u64, u64)> {
    let mut it = s.strip_prefix("cmux-tab:")?.split(':');
    let p = it.next()?.parse().ok()?;
    let t = it.next()?.parse().ok()?;
    it.next().is_none().then_some((p, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_follow_the_mac_bands() {
        // 800x600: bands are 200 wide, 150 tall.
        assert_eq!(zone(10.0, 300.0, 800.0, 600.0), Zone::Left);
        assert_eq!(zone(790.0, 300.0, 800.0, 600.0), Zone::Right);
        assert_eq!(zone(400.0, 20.0, 800.0, 600.0), Zone::Top);
        assert_eq!(zone(400.0, 580.0, 800.0, 600.0), Zone::Bottom);
        assert_eq!(zone(400.0, 300.0, 800.0, 600.0), Zone::Center);
        // Corners go to left/right first.
        assert_eq!(zone(10.0, 10.0, 800.0, 600.0), Zone::Left);
        // Small panes keep an 80 px band.
        assert_eq!(zone(79.0, 100.0, 200.0, 200.0), Zone::Left);
    }

    #[test]
    fn overlay_takes_the_half_the_pane_goes_to() {
        assert_eq!(overlay(Zone::Bottom, 800.0, 600.0), (8.0, 304.0, 784.0, 288.0));
        assert_eq!(overlay(Zone::Left, 800.0, 600.0), (8.0, 8.0, 388.0, 584.0));
        assert_eq!(overlay(Zone::Center, 800.0, 600.0), (10.0, 10.0, 780.0, 580.0));
    }

    #[test]
    fn plans() {
        // Whole pane onto itself, any zone: nothing (covers "only pane").
        assert_eq!(plan(1, 1, 9, 1, Zone::Left), Plan::Nothing);
        assert_eq!(plan(1, 1, 9, 1, Zone::Center), Plan::Nothing);
        // Right pane onto the left pane's bottom edge: stacked.
        assert_eq!(plan(2, 1, 9, 1, Zone::Bottom), Plan::MovePane { src: 2, target: 1, split: Some("down") });
        assert_eq!(plan(2, 1, 9, 1, Zone::Center), Plan::MovePane { src: 2, target: 1, split: None });
        // One tab of several.
        assert_eq!(plan(1, 3, 9, 1, Zone::Center), Plan::Nothing);
        assert_eq!(plan(1, 3, 9, 2, Zone::Center), Plan::TabIntoPane { surface: 9, target: 2 });
        assert_eq!(plan(1, 3, 9, 1, Zone::Right), Plan::TabSplit { surface: 9, src: 1, target: 1, split: "right" });
        assert_eq!(plan(1, 3, 9, 2, Zone::Top), Plan::TabSplit { surface: 9, src: 1, target: 2, split: "up" });
    }

    #[test]
    fn payload_round_trips() {
        assert_eq!(parse_payload(&payload(4, 17)), Some((4, 17)));
        assert_eq!(parse_payload("cmux-tab:4"), None);
        assert_eq!(parse_payload("file:///x"), None);
    }
}
