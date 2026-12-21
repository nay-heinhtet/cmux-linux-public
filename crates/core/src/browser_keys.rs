//! GDK keyval -> Windows virtual-key code, as CEF key events require.

/// Windows VK code for a GDK keyval (X11 keysym), or 0 when unknown.
pub fn vk_for_keyval(keyval: u32) -> i32 {
    match keyval {
        0x61..=0x7a => (keyval - 0x20) as i32, // a-z -> 'A'-'Z'
        0x41..=0x5a | 0x30..=0x39 => keyval as i32,
        0x20 => 0x20,
        0xff08 => 0x08,          // BackSpace
        0xff09 | 0xfe20 => 0x09, // Tab, ISO_Left_Tab
        0xff0d | 0xff8d => 0x0d, // Return, KP_Enter
        0xff1b => 0x1b,          // Escape
        0xff50 => 0x24,          // Home
        0xff51 => 0x25,
        0xff52 => 0x26,
        0xff53 => 0x27,
        0xff54 => 0x28,
        0xff55 => 0x21, // Page_Up
        0xff56 => 0x22, // Page_Down
        0xff57 => 0x23, // End
        0xff63 => 0x2d, // Insert
        0xffff => 0x2e, // Delete
        0xffbe..=0xffc9 => 0x70 + (keyval - 0xffbe) as i32, // F1-F12
        0xffe1 | 0xffe2 => 0x10,
        0xffe3 | 0xffe4 => 0x11,
        0xffe9 | 0xffea => 0x12,
        0x3b | 0x3a => 0xba,
        0x3d | 0x2b => 0xbb,
        0x2c | 0x3c => 0xbc,
        0x2d | 0x5f => 0xbd,
        0x2e | 0x3e => 0xbe,
        0x2f | 0x3f => 0xbf,
        0x60 | 0x7e => 0xc0,
        0x5b | 0x7b => 0xdb,
        0x5c | 0x7c => 0xdc,
        0x5d | 0x7d => 0xdd,
        0x27 | 0x22 => 0xde,
        // Shifted digits map to their digit key.
        0x21 => 0x31,
        0x40 => 0x32,
        0x23 => 0x33,
        0x24 => 0x34,
        0x25 => 0x35,
        0x5e => 0x36,
        0x26 => 0x37,
        0x2a => 0x38,
        0x28 => 0x39,
        0x29 => 0x30,
        _ => 0,
    }
}

/// CEF `EVENTFLAG_*` bits for GDK modifier state bits.
pub fn cef_modifiers(shift: bool, ctrl: bool, alt: bool, super_: bool) -> u32 {
    (shift as u32) << 1 | (ctrl as u32) << 2 | (alt as u32) << 3 | (super_ as u32) << 7
}

/// Keys that produce no text event even when GDK reports a character.
pub fn is_control_key(vk: i32) -> bool {
    matches!(vk, 0x08 | 0x09 | 0x1b | 0x21..=0x28 | 0x2d | 0x2e | 0x70..=0x7b | 0x10..=0x12)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_keys() {
        assert_eq!(vk_for_keyval(0x61), 0x41); // a
        assert_eq!(vk_for_keyval(0x5a), 0x5a); // Z
        assert_eq!(vk_for_keyval(0xff0d), 0x0d);
        assert_eq!(vk_for_keyval(0xffbe), 0x70); // F1
        assert_eq!(vk_for_keyval(0xffc9), 0x7b); // F12
        assert_eq!(vk_for_keyval(0x40), 0x32); // @ is on 2
        assert_eq!(vk_for_keyval(0x12345), 0);
        assert_eq!(cef_modifiers(true, true, false, false), 6);
        assert!(is_control_key(0x25) && !is_control_key(0x41));
    }
}
