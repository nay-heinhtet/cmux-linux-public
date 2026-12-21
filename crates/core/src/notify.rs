//! Notification panel logic (Mac `NotificationsPage`, `FeedJumpResolver`).

/// Stable client id used for `notification.ack` read state.
pub const CLIENT_ID: &str = "cmux-linux";

/// Short age label: "now", "5m", "2h", "3d".
pub fn relative_time(now_ms: u64, at_ms: u64) -> String {
    let s = now_ms.saturating_sub(at_ms) / 1000;
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Index of the newest notification this client has not read and that can
/// be jumped to. `items` are (created_at_ms, read, jumpable).
pub fn latest_unread(items: &[(u64, bool, bool)]) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, (_, read, jumpable))| !read && *jumpable)
        .max_by_key(|(_, (at, _, _))| *at)
        .map(|(i, _)| i)
}

/// Index of the oldest unread one (Mac "Mark Oldest Unread and Jump Next").
pub fn oldest_unread(items: &[(u64, bool, bool)]) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, (_, read, jumpable))| !read && *jumpable)
        .min_by_key(|(_, (at, _, _))| *at)
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages() {
        assert_eq!(relative_time(100_000, 99_000), "now");
        assert_eq!(relative_time(10 * 60_000, 0), "10m");
        assert_eq!(relative_time(3 * 3_600_000, 0), "3h");
        assert_eq!(relative_time(2 * 86_400_000, 0), "2d");
        assert_eq!(relative_time(0, 5), "now");
    }

    #[test]
    fn picks_latest_and_oldest_unread_jumpable() {
        let items = [(10, false, true), (30, true, true), (20, false, true), (40, false, false)];
        assert_eq!(latest_unread(&items), Some(2));
        assert_eq!(oldest_unread(&items), Some(0));
        assert_eq!(latest_unread(&[(1, true, true)]), None);
    }
}
