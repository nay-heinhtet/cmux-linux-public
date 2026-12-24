//! App settings from `~/.config/cmux/config.toml` (Mac `Sources/Settings`,
//! `CmuxSettingsFileStore*`, docs/configuration.md). Keys use the Mac
//! `cmux.json` names inside TOML tables, e.g. `[app] confirmQuit = "never"`.
//! Unknown keys are kept and ignored. Writes go through `toml_edit` so the
//! user's comments and ordering survive.

use toml::{Table, Value};

/// One settings row: the dotted key, its kind and default, and where it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Bool(bool),
    Choice(&'static str, &'static [&'static str]),
    Text(&'static str),
    Int(i64, i64, i64),
}

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub key: &'static str,
    pub page: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub kind: Kind,
}

const fn spec(key: &'static str, page: &'static str, title: &'static str, subtitle: &'static str, kind: Kind) -> Spec {
    Spec { key, page, title, subtitle, kind }
}

/// Every setting the Linux app applies, in Settings window order.
pub const SPECS: &[Spec] = &[
    spec("app.appearance", "General", "Appearance", "Light, dark, or follow the system", Kind::Choice("system", &["system", "light", "dark"])),
    spec("app.language", "General", "Language", "Interface language (restart to apply everywhere)", Kind::Choice("system", &["system", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru", "zh-Hans", "zh-Hant"])),
    spec("app.confirmQuit", "General", "Confirm before quitting", "always, only while an agent is working, or never", Kind::Choice("dirty-only", &["always", "dirty-only", "never"])),
    spec("app.quitStopsServer", "General", "Quitting stops terminals", "Quit ends every terminal and agent and stops the cmux server. Off: they keep running for the phone and for reopening", Kind::Bool(true)),
    spec("app.warnBeforeClosingWorkspace", "General", "Confirm closing a workspace", "", Kind::Bool(true)),
    spec("app.windowTitleTemplate", "General", "Window title template", "{activeWorkspace} {activeDirectory} {windowToken} {windowId} {defaultTitle} {appName}", Kind::Text("")),
    spec("app.workspaceInheritWorkingDirectory", "General", "New workspaces start in the current folder", "", Kind::Bool(true)),
    spec("app.warnBeforeClosingTab", "General", "Confirm closing a busy tab", "When something other than the shell is running", Kind::Bool(true)),
    spec("app.equalizeSplitsOnCreate", "General", "Equalize splits when splitting", "", Kind::Bool(false)),
    spec("app.hideTabCloseButton", "General", "Hide tab close buttons", "", Kind::Bool(false)),
    spec("app.mathPaneAuto", "General", "Open the math pane when a reply has a formula", "Once per window and chat", Kind::Bool(true)),
    spec("sidebar.hideAllDetails", "Sidebar", "Hide all details", "Only names, badges and agent state", Kind::Bool(false)),
    spec("sidebar.showAgentActivity", "Sidebar", "Show agent activity", "", Kind::Bool(true)),
    spec("sidebar.showBranchDirectory", "Sidebar", "Show branch and folder", "", Kind::Bool(true)),
    spec("sidebar.showPullRequests", "Sidebar", "Show pull requests", "", Kind::Bool(true)),
    spec("sidebar.showPorts", "Sidebar", "Show listening ports", "", Kind::Bool(true)),
    spec("sidebar.showNotificationMessage", "Sidebar", "Show the latest alert", "", Kind::Bool(true)),
    spec("terminal.copyOnSelect", "Terminal", "Copy on select", "Selected text goes to the clipboard", Kind::Bool(false)),
    spec("terminal.agentHibernation.enabled", "Terminal", "Hibernate idle agents", "Stop idle, off-screen Claude sessions over the limit", Kind::Bool(false)),
    spec("terminal.agentHibernation.idleSeconds", "Terminal", "Idle seconds before hibernating", "", Kind::Int(5, 5, 604_800)),
    spec("terminal.agentHibernation.maxLiveTerminals", "Terminal", "Live agents to keep", "", Kind::Int(12, 1, 256)),
    spec("notifications.desktop", "Notifications", "Desktop notifications", "When cmux is not focused", Kind::Bool(true)),
    spec("notifications.sound", "Notifications", "Play a sound", "", Kind::Bool(false)),
    spec("notifications.customSoundFilePath", "Notifications", "Custom sound file", "A .wav/.ogg/.oga file; empty uses the desktop sound", Kind::Text("")),
    spec("notifications.showInMenuBar", "Notifications", "Show tray icon", "Unread count; click shows cmux (restart to apply)", Kind::Bool(true)),
    spec("notifications.suppressWhenAppFocused", "Notifications", "Quiet while cmux is focused", "", Kind::Bool(true)),
    spec("browser.defaultSearchEngine", "Browser", "Search engine", "Used for address bar text that is not a URL", Kind::Choice("google", &["google", "duckduckgo", "bing", "kagi", "custom"])),
    spec("browser.customSearchEngineURLTemplate", "Browser", "Custom search URL", "%s is replaced by the query", Kind::Text("")),
    spec("chief.enabled", "Chief", "Show Chief", "", Kind::Bool(true)),
    spec("chief.harness", "Chief", "Harness", "", Kind::Choice("claude", &["claude", "codex"])),
    spec("chief.model", "Chief", "Model", "Empty uses the harness default", Kind::Text("")),
    spec("chief.effort", "Chief", "Effort", "Empty uses the harness default", Kind::Text("")),
    spec("app.sendAnonymousTelemetry", "General", "Send anonymous telemetry", "cmux on Linux collects nothing; the setting is kept for config compatibility", Kind::Bool(false)),
    spec("updates.automaticallyCheck", "Updates", "Check for updates", "Daily, against GitHub releases", Kind::Bool(true)),
];

pub fn spec_for(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

/// The raw value at a dotted path.
pub fn lookup<'a>(t: &'a Table, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let mut cur = t.get(parts.next()?)?;
    for p in parts {
        cur = cur.as_table()?.get(p)?;
    }
    Some(cur)
}

/// Typed reads with the Mac defaults; old names still work.
#[derive(Debug, Clone, Default)]
pub struct Settings(pub Table);

impl Settings {
    pub fn parse(text: &str) -> Settings {
        Settings(text.parse().unwrap_or_default())
    }

    pub fn load(path: &std::path::Path) -> Settings {
        Settings::parse(&std::fs::read_to_string(path).unwrap_or_default())
    }

    fn legacy(&self, key: &str) -> Option<&Value> {
        let old = match key {
            "terminal.agentHibernation.enabled" => "agent_hibernation.enabled",
            "terminal.agentHibernation.idleSeconds" => "agent_hibernation.idle_seconds",
            "terminal.agentHibernation.maxLiveTerminals" => "agent_hibernation.max_live_terminals",
            "app.confirmQuit" => {
                return lookup(&self.0, "app.warnBeforeQuit").and_then(Value::as_bool).map(|b| {
                    // Returned via a static so the borrow works.
                    if b { &ALWAYS } else { &NEVER }
                });
            }
            _ => return None,
        };
        lookup(&self.0, old)
    }

    fn raw(&self, key: &str) -> Option<&Value> {
        lookup(&self.0, key).or_else(|| self.legacy(key))
    }

    pub fn bool(&self, key: &str) -> bool {
        let d = match spec_for(key).map(|s| s.kind) {
            Some(Kind::Bool(d)) => d,
            _ => false,
        };
        self.raw(key).and_then(Value::as_bool).unwrap_or(d)
    }

    pub fn int(&self, key: &str) -> i64 {
        let (d, lo, hi) = match spec_for(key).map(|s| s.kind) {
            Some(Kind::Int(d, lo, hi)) => (d, lo, hi),
            _ => (0, i64::MIN, i64::MAX),
        };
        self.raw(key).and_then(Value::as_integer).unwrap_or(d).clamp(lo, hi)
    }

    /// Text and choice values; a choice outside its list falls back to the default.
    pub fn str(&self, key: &str) -> String {
        let v = self.raw(key).and_then(Value::as_str).map(str::to_string);
        match spec_for(key).map(|s| s.kind) {
            Some(Kind::Choice(d, opts)) => v.filter(|v| opts.contains(&v.as_str())).unwrap_or_else(|| d.into()),
            Some(Kind::Text(d)) => v.unwrap_or_else(|| d.into()),
            _ => v.unwrap_or_default(),
        }
    }

    pub fn table(&self) -> &Table {
        &self.0
    }
}

static ALWAYS: Value = Value::String(String::new());
static NEVER: Value = Value::Boolean(false);

/// A value from the Settings window, written as its TOML type.
#[derive(Debug, Clone, PartialEq)]
pub enum SetValue {
    Bool(bool),
    Int(i64),
    Str(String),
}

/// Returns `text` with `key` set (tables created as needed), keeping
/// comments and the order of everything else. An empty string removes it.
pub fn set_in(text: &str, key: &str, value: &SetValue) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    let parts: Vec<&str> = key.split('.').collect();
    let (last, tables) = parts.split_last().ok_or("empty key")?;
    let mut cur = doc.as_table_mut();
    for t in tables {
        if !cur.contains_key(t) {
            let mut nt = toml_edit::Table::new();
            nt.set_implicit(true);
            cur.insert(t, toml_edit::Item::Table(nt));
        }
        cur = cur.get_mut(t).and_then(|i| i.as_table_mut()).ok_or_else(|| format!("{t} is not a table"))?;
    }
    match value {
        SetValue::Str(s) if s.is_empty() => {
            cur.remove(last);
        }
        SetValue::Str(s) => {
            cur.insert(last, toml_edit::value(s.as_str()));
        }
        SetValue::Bool(b) => {
            cur.insert(last, toml_edit::value(*b));
        }
        SetValue::Int(i) => {
            cur.insert(last, toml_edit::value(*i));
        }
    }
    Ok(doc.to_string())
}

/// Writes one key to the file (atomically, via a temp file).
pub fn write_key(path: &std::path::Path, key: &str, value: &SetValue) -> Result<(), String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let out = set_in(&text, key, value)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, out).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Mac `app.windowTitleTemplate`. Empty template → the default title.
pub fn window_title(template: &str, workspace: Option<&str>, directory: Option<&str>, window_id: &str, default: &str) -> String {
    if template.trim().is_empty() {
        return default.to_string();
    }
    let ws = workspace.filter(|w| !w.trim().is_empty()).unwrap_or(default);
    template
        .replace("{windowId}", window_id)
        .replace("{windowToken}", &window_id.chars().take(8).collect::<String>())
        .replace("{activeWorkspace}", ws)
        .replace("{activeDirectory}", directory.unwrap_or(""))
        .replace("{defaultTitle}", default)
        .replace("{appName}", "cmux")
}

/// The address bar's search URL for text that is not a URL.
pub fn search_url(engine: &str, custom: &str, query: &str) -> String {
    let q: String = query
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    match engine {
        "duckduckgo" => format!("https://duckduckgo.com/?q={q}"),
        "bing" => format!("https://www.bing.com/search?q={q}"),
        "kagi" => format!("https://kagi.com/search?q={q}"),
        "custom" if custom.contains("%s") => custom.replace("%s", &q),
        _ => format!("https://www.google.com/search?q={q}"),
    }
}

/// Whether address bar text should be searched rather than opened.
pub fn looks_like_search(t: &str) -> bool {
    let t = t.trim();
    if t.contains("://") || t.starts_with("localhost") || t.starts_with("about:") || t.starts_with("file:") {
        return false;
    }
    t.contains(' ') || !t.contains('.') && !t.contains(':')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_reads() {
        let s = Settings::parse("[app]\nconfirmQuit = \"never\"\nappearance = \"purple\"\n[sidebar]\nshowPorts = false\n");
        assert_eq!(s.str("app.confirmQuit"), "never");
        assert_eq!(s.str("app.appearance"), "system", "bad choice falls back");
        assert!(!s.bool("sidebar.showPorts"));
        assert!(s.bool("sidebar.showPullRequests"));
        assert_eq!(s.int("terminal.agentHibernation.idleSeconds"), 5);
    }

    #[test]
    fn quit_asks_when_busy_unless_told_otherwise() {
        assert_eq!(Settings::parse("").str("app.confirmQuit"), "dirty-only");
        assert_eq!(Settings::parse("[app]\nconfirmQuit = \"never\"\n").str("app.confirmQuit"), "never");
    }

    #[test]
    fn legacy_names() {
        let s = Settings::parse("[agent_hibernation]\nenabled = true\nmax_live_terminals = 3\n[app]\nwarnBeforeQuit = false\n");
        assert!(s.bool("terminal.agentHibernation.enabled"));
        assert_eq!(s.int("terminal.agentHibernation.maxLiveTerminals"), 3);
        assert_eq!(s.raw("app.confirmQuit"), Some(&NEVER));
    }

    #[test]
    fn writes_keep_comments() {
        let text = "# my settings\n[shortcuts]\nnewTab = \"<Ctrl>t\" # keep\n";
        let out = set_in(text, "sidebar.showPorts", &SetValue::Bool(false)).unwrap();
        assert!(out.contains("# my settings") && out.contains("# keep"));
        let out = set_in(&out, "terminal.agentHibernation.idleSeconds", &SetValue::Int(600)).unwrap();
        let s = Settings::parse(&out);
        assert!(!s.bool("sidebar.showPorts"));
        assert_eq!(s.int("terminal.agentHibernation.idleSeconds"), 600);
        let out = set_in(&out, "app.windowTitleTemplate", &SetValue::Str("x".into())).unwrap();
        let out = set_in(&out, "app.windowTitleTemplate", &SetValue::Str(String::new())).unwrap();
        assert!(!out.contains("windowTitleTemplate"));
    }

    #[test]
    fn titles_and_search() {
        assert_eq!(window_title("", Some("w"), None, "abcdef123456", "w — cmux"), "w — cmux");
        assert_eq!(window_title("[cmux:{windowToken}] {activeWorkspace}", Some("docs"), None, "abcdef123456", "d"), "[cmux:abcdef12] docs");
        assert_eq!(search_url("duckduckgo", "", "rust gtk"), "https://duckduckgo.com/?q=rust+gtk");
        assert_eq!(search_url("custom", "https://s.example/?q=%s", "a&b"), "https://s.example/?q=a%26b");
        assert!(looks_like_search("how to quit vim"));
        assert!(looks_like_search("cmux"));
        assert!(!looks_like_search("example.com"));
        assert!(!looks_like_search("localhost:3000"));
    }
}
