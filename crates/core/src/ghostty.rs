//! Reads `~/.config/ghostty/config` (Ghostty's format) and turns the options
//! VTE can honour into a `TerminalLook`. Options VTE cannot apply are listed
//! so the app can show them (Mac cmux applies all of them via libghostty).

use std::path::{Path, PathBuf};

pub type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, PartialEq)]
pub struct TerminalLook {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub palette: [Option<Rgb>; 16],
    pub cursor_color: Option<Rgb>,
    pub cursor_text: Option<Rgb>,
    pub selection_background: Option<Rgb>,
    pub selection_foreground: Option<Rgb>,
    pub font_family: Option<String>,
    pub font_size: Option<f64>,
    /// "block", "bar", "underline" (Ghostty also has "block_hollow").
    pub cursor_style: Option<String>,
    pub cursor_blink: Option<bool>,
    pub padding_x: Option<u32>,
    pub padding_y: Option<u32>,
    pub bold_is_bright: Option<bool>,
    pub background_opacity: Option<f64>,
    pub theme: Option<String>,
    /// Options present in the config that VTE cannot apply.
    pub unmapped: Vec<String>,
    /// Problems found while loading (missing theme, bad value...).
    pub warnings: Vec<String>,
}

impl Default for TerminalLook {
    fn default() -> Self {
        Self {
            foreground: None,
            background: None,
            palette: [None; 16],
            cursor_color: None,
            cursor_text: None,
            selection_background: None,
            selection_foreground: None,
            font_family: None,
            font_size: None,
            cursor_style: None,
            cursor_blink: None,
            padding_x: None,
            padding_y: None,
            bold_is_bright: None,
            background_opacity: None,
            theme: None,
            unmapped: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

/// Keys this app applies to VTE.
pub const MAPPED: &[&str] = &[
    "theme",
    "foreground",
    "background",
    "palette",
    "cursor-color",
    "cursor-text",
    "selection-background",
    "selection-foreground",
    "font-family",
    "font-size",
    "cursor-style",
    "cursor-style-blink",
    "window-padding-x",
    "window-padding-y",
    "bold-is-bright",
    "background-opacity",
    "config-file",
];

/// `key = value` pairs in file order. Comments and blank lines are skipped;
/// surrounding quotes are removed.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let mut v = v.trim().to_string();
        if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v = v[1..v.len() - 1].to_string();
        }
        out.push((k.trim().to_string(), v));
    }
    out
}

/// Loads a config file and its `config-file` includes (relative paths are
/// relative to the including file; a leading `?` makes one optional).
pub fn load_entries(path: &Path, warnings: &mut Vec<String>) -> Vec<(String, String)> {
    fn go(path: &Path, depth: u32, out: &mut Vec<(String, String)>, warnings: &mut Vec<String>, optional: bool) {
        if depth > 8 {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            if !optional {
                warnings.push(format!("cannot read {}", path.display()));
            }
            return;
        };
        for (k, v) in parse(&text) {
            if k == "config-file" {
                let (opt, p) = match v.strip_prefix('?') {
                    Some(p) => (true, p),
                    None => (false, v.as_str()),
                };
                let p = expand_home(p);
                let inc = if p.is_absolute() { p } else { path.parent().unwrap_or(Path::new("/")).join(p) };
                go(&inc, depth + 1, out, warnings, opt);
            } else {
                out.push((k, v));
            }
        }
    }
    let mut out = Vec::new();
    go(path, 0, &mut out, warnings, true);
    out
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => crate::state::home().join(rest),
        None => PathBuf::from(p),
    }
}

pub fn parse_color(v: &str) -> Option<Rgb> {
    let h = v.trim().trim_start_matches('#');
    if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        let p = |i| u8::from_str_radix(&h[i..i + 2], 16).ok();
        return Some((p(0)?, p(2)?, p(4)?));
    }
    // A few X11 names Ghostty accepts that themes commonly use.
    match v.trim().to_lowercase().as_str() {
        "black" => Some((0, 0, 0)),
        "white" => Some((255, 255, 255)),
        _ => None,
    }
}

/// Picks the theme name for the current appearance from `theme`, which may
/// be `name` or `light:A,dark:B`.
pub fn theme_for(value: &str, dark: bool) -> String {
    if value.contains("light:") || value.contains("dark:") {
        for part in value.split(',') {
            let part = part.trim();
            if let Some(n) = part.strip_prefix(if dark { "dark:" } else { "light:" }) {
                return n.trim().to_string();
            }
        }
    }
    value.trim().to_string()
}

/// Theme file lookup: absolute path, then each directory in order.
pub fn find_theme(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let p = expand_home(name);
    if p.is_absolute() {
        return p.is_file().then_some(p);
    }
    dirs.iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// Builds the look: the theme first, then the config's own values on top.
pub fn resolve(entries: &[(String, String)], theme_dirs: &[PathBuf], dark: bool, mut warnings: Vec<String>) -> TerminalLook {
    let mut look = TerminalLook::default();
    let mut layers: Vec<(String, String)> = Vec::new();
    if let Some((_, t)) = entries.iter().rev().find(|(k, _)| k == "theme") {
        let name = theme_for(t, dark);
        look.theme = Some(name.clone());
        match find_theme(&name, theme_dirs) {
            Some(path) => layers.extend(load_entries(&path, &mut warnings)),
            None => warnings.push(format!("theme not found: {name}")),
        }
    }
    layers.extend(entries.iter().cloned());
    let mut unmapped: Vec<String> = Vec::new();
    for (k, v) in &layers {
        let color = || {
            let c = parse_color(v);
            c
        };
        match k.as_str() {
            "foreground" => look.foreground = color(),
            "background" => look.background = color(),
            "cursor-color" => look.cursor_color = color(),
            "cursor-text" => look.cursor_text = color(),
            "selection-background" => look.selection_background = color(),
            "selection-foreground" => look.selection_foreground = color(),
            "palette" => {
                if let Some((i, c)) = v.split_once('=')
                    && let (Ok(i), Some(c)) = (i.trim().parse::<usize>(), parse_color(c))
                    && i < 16
                {
                    look.palette[i] = Some(c);
                }
            }
            "font-family" => {
                if !v.is_empty() && look.font_family.is_none() {
                    look.font_family = Some(v.clone()); // first family wins; later ones are fallbacks
                }
            }
            "font-size" => look.font_size = v.parse().ok(),
            "cursor-style" => look.cursor_style = Some(v.clone()),
            "cursor-style-blink" => look.cursor_blink = match v.as_str() { "true" => Some(true), "false" => Some(false), _ => None },
            "window-padding-x" => look.padding_x = v.split(',').next().and_then(|x| x.trim().parse().ok()),
            "window-padding-y" => look.padding_y = v.split(',').next().and_then(|x| x.trim().parse().ok()),
            "bold-is-bright" => look.bold_is_bright = Some(v == "true"),
            "background-opacity" => look.background_opacity = v.parse().ok(),
            "theme" => {}
            other => {
                if !MAPPED.contains(&other) && !unmapped.iter().any(|u| u == other) {
                    unmapped.push(other.to_string());
                }
            }
        }
    }
    // Only report the user's own options, not keys a theme file carries.
    unmapped.retain(|k| entries.iter().any(|(e, _)| e == k));
    look.unmapped = unmapped;
    look.warnings = warnings;
    look
}

/// Ghostty's config path: `$XDG_CONFIG_HOME/ghostty/config`, overridable
/// with `CMUX_LINUX_GHOSTTY_CONFIG`.
pub fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("CMUX_LINUX_GHOSTTY_CONFIG") {
        return p.into();
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::state::home().join(".config"))
        .join("ghostty/config")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cmux-ghostty-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_quotes_comments_and_palette() {
        let e = parse("# c\nfont-family = \"JetBrains Mono\"\n\npalette = 1=#ff0000\nfont-size=13\n");
        assert_eq!(e[0], ("font-family".into(), "JetBrains Mono".into()));
        let look = resolve(&e, &[], true, vec![]);
        assert_eq!(look.palette[1], Some((255, 0, 0)));
        assert_eq!(look.font_size, Some(13.0));
    }

    #[test]
    fn theme_then_overrides_and_unmapped_listed() {
        let d = tmpdir("theme");
        std::fs::write(d.join("Night"), "background = #101010\nforeground = #eeeeee\npalette = 4=#0000ff\n").unwrap();
        let e = parse("theme = light:Day,dark:Night\nbackground = #202020\nmacos-titlebar-style = tabs\nshell-integration = none\n");
        let look = resolve(&e, &[d.clone()], true, vec![]);
        assert_eq!(look.theme.as_deref(), Some("Night"));
        assert_eq!(look.background, Some((0x20, 0x20, 0x20)));
        assert_eq!(look.foreground, Some((0xee, 0xee, 0xee)));
        assert_eq!(look.palette[4], Some((0, 0, 255)));
        assert_eq!(look.unmapped, vec!["macos-titlebar-style", "shell-integration"]);
        let light = resolve(&e, &[d.clone()], false, vec![]);
        assert!(light.warnings.iter().any(|w| w.contains("Day")));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn includes_are_followed() {
        let d = tmpdir("inc");
        std::fs::write(d.join("extra"), "font-size = 15\n").unwrap();
        std::fs::write(d.join("config"), "config-file = extra\nconfig-file = ?missing\n").unwrap();
        let mut w = vec![];
        let e = load_entries(&d.join("config"), &mut w);
        assert_eq!(e, vec![("font-size".to_string(), "15".to_string())]);
        assert!(w.is_empty());
        std::fs::remove_dir_all(d).unwrap();
    }
}
