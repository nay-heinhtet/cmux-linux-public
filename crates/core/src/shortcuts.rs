//! Keyboard shortcuts: the Mac default table mapped to Linux modifiers.
//!
//! Mapping (Cmd is the Mac app's primary modifier):
//! - Cmd            -> Ctrl+Shift
//! - Shift+Cmd      -> Super+Shift
//! - Opt+Cmd        -> Ctrl+Alt
//! - Opt+Shift+Cmd  -> Super+Alt+Shift
//! - Ctrl+Cmd (+…)  -> Super+Ctrl (+Alt/Shift)
//! - no Cmd         -> unchanged (Ctrl, Opt=Alt, Shift), except Ctrl+Shift+letter,
//!                     which is the Cmd space on Linux, so it gains Alt

use std::fmt;

#[derive(Debug, Clone, Copy)]
pub struct MacShortcut {
    pub action: &'static str,
    pub label: &'static str,
    pub key: Option<&'static str>,
    pub cmd: bool,
    pub shift: bool,
    pub opt: bool,
    pub ctrl: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Accel {
    /// GDK key name, lowercase (`d`, `1`, `bracketleft`, `return`, `left`).
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_: bool,
}

impl fmt::Display for Accel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        if self.super_ {
            parts.push("Super".to_string());
        }
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        parts.push(pretty_key(&self.key));
        write!(f, "{}", parts.join("+"))
    }
}

fn pretty_key(k: &str) -> String {
    match k {
        "bracketleft" => "[".into(),
        "bracketright" => "]".into(),
        "equal" => "=".into(),
        "minus" => "-".into(),
        "semicolon" => ";".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "slash" => "/".into(),
        "backslash" => "\\".into(),
        "grave" => "`".into(),
        "return" => "Enter".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        k if k.len() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Mac key characters to GDK key names.
pub fn gdk_key_name(mac: &str) -> String {
    match mac {
        "[" => "bracketleft",
        "]" => "bracketright",
        "=" => "equal",
        "-" => "minus",
        ";" => "semicolon",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        "\\" => "backslash",
        "`" => "grave",
        "'" => "apostrophe",
        " " => "space",
        o => return o.to_lowercase(),
    }
    .to_string()
}

pub fn to_linux(m: &MacShortcut) -> Option<Accel> {
    let key = gdk_key_name(m.key?);
    let (mut ctrl, mut shift, mut alt, mut super_) = (m.ctrl, m.shift, m.opt, false);
    if !m.cmd && m.ctrl && m.shift && !m.opt && key.len() == 1 && key.chars().all(|c| c.is_ascii_alphabetic()) {
        alt = true;
    }
    if m.cmd {
        match (m.ctrl, m.opt, m.shift) {
            (false, false, false) => {
                ctrl = true;
                shift = true;
            }
            (false, false, true) => {
                super_ = true;
                shift = true;
                ctrl = false;
            }
            (false, true, false) => {
                ctrl = true;
                alt = true;
                shift = false;
            }
            (false, true, true) => {
                super_ = true;
                alt = true;
                shift = true;
            }
            (true, o, s) => {
                super_ = true;
                ctrl = true;
                alt = o;
                shift = s;
            }
        }
    }
    Some(Accel { key, ctrl, shift, alt, super_ })
}

/// Where an action's shortcut applies. Context shortcuts win over global
/// ones while that kind of view has focus (as on the Mac).
pub fn context(action: &str) -> &'static str {
    match action {
        a if a.starts_with("browser") || matches!(a, "focusBrowserAddressBar" | "toggleBrowserDeveloperTools" | "showBrowserJavaScriptConsole" | "toggleBrowserFocusMode" | "toggleBrowserDesignMode" | "toggleReactGrab") => "browser",
        a if a.starts_with("markdown") => "markdown",
        a if a.starts_with("diffViewer") => "diff",
        a if a.starts_with("canvas") => "canvas",
        a if a.starts_with("simulator") => "simulator",
        a if a.starts_with("commandPalette") && a != "commandPalette" => "palette",
        a if a.starts_with("fileExplorer") || a == "saveFilePreview" || a == "toggleFileEditorWordWrap" => "files",
        _ => "global",
    }
}

/// Parses user accelerators such as `ctrl+shift+d` or `super+[`.
pub fn parse_accel(s: &str) -> Option<Accel> {
    let mut a = Accel { key: String::new(), ctrl: false, shift: false, alt: false, super_: false };
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last()?;
    for m in mods {
        match m.to_lowercase().as_str() {
            "ctrl" | "control" => a.ctrl = true,
            "shift" => a.shift = true,
            "alt" | "opt" | "option" => a.alt = true,
            "super" | "meta" | "win" | "cmd" => a.super_ = true,
            _ => return None,
        }
    }
    if key.is_empty() {
        return None;
    }
    a.key = gdk_key_name(key);
    Some(a)
}

/// Mac "by number" actions bind 1…9 from one table entry.
pub fn numbered(action: &str) -> bool {
    matches!(action, "selectWorkspaceByNumber" | "selectSurfaceByNumber" | "focusPaneByNumber")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts_table::MAC_DEFAULTS;
    use std::collections::HashMap;

    fn find(a: &str) -> Accel {
        to_linux(MAC_DEFAULTS.iter().find(|m| m.action == a).unwrap()).unwrap()
    }

    #[test]
    fn maps_cmd_variants() {
        assert_eq!(find("splitRight").to_string(), "Ctrl+Shift+D");
        assert_eq!(find("splitDown").to_string(), "Super+Shift+D");
        assert_eq!(find("splitBrowserRight").to_string(), "Ctrl+Alt+D");
        assert_eq!(find("splitBrowserDown").to_string(), "Super+Alt+Shift+D");
        assert_eq!(find("nextSidebarTab").to_string(), "Super+Ctrl+]");
        assert_eq!(find("focusLeft").to_string(), "Ctrl+Alt+←");
        assert_eq!(find("resizePaneLeft").to_string(), "Ctrl+Alt+Shift+H");
        assert_eq!(find("showWindowHints").to_string(), "Ctrl+Shift+J");
        assert_eq!(find("toggleSplitZoom").to_string(), "Super+Shift+Enter");
    }

    #[test]
    fn no_collisions_within_a_context() {
        let mut seen: HashMap<(String, Accel), &str> = HashMap::new();
        let mut clashes = Vec::new();
        for m in MAC_DEFAULTS {
            let Some(a) = to_linux(m) else { continue };
            let ctx = context(m.action).to_string();
            if let Some(prev) = seen.insert((ctx, a.clone()), m.action) {
                clashes.push(format!("{prev} / {} on {a}", m.action));
            }
        }
        // Mac itself shares these keys by context; anything else is a bug.
        clashes.retain(|c| !c.contains("diffViewerScroll") && !c.contains("diffViewerOpen"));
        assert!(clashes.is_empty(), "{clashes:#?}");
    }

    #[test]
    fn new_blank_window_is_ctrl_n() {
        assert_eq!(find("newBlankWindow").to_string(), "Ctrl+N");
        let n = find("newBlankWindow");
        let others: Vec<&str> = MAC_DEFAULTS
            .iter()
            .filter(|m| m.action != "newBlankWindow" && context(m.action) == "global" && to_linux(m).as_ref() == Some(&n))
            .map(|m| m.action)
            .collect();
        assert!(others.is_empty(), "{others:?}");
    }

    #[test]
    fn parses_user_accels() {
        let a = parse_accel("ctrl+shift+[").unwrap();
        assert_eq!((a.key.as_str(), a.ctrl, a.shift, a.alt), ("bracketleft", true, true, false));
        assert!(parse_accel("hyper+x").is_none());
        assert_eq!(parse_accel("super+alt+Return").unwrap().to_string(), "Super+Alt+Enter");
    }
}
