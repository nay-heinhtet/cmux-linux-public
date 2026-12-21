//! Agent hook providers (`cmux-tui agent hook install|status`).

use serde::Deserialize;

/// Provider id (as the server names it), display name, executables to detect.
pub const PROVIDERS: &[(&str, &str, &[&str])] = &[
    ("claude", "Claude Code", &["claude"]),
    ("codex", "Codex", &["codex"]),
    ("gemini", "Gemini CLI", &["gemini"]),
    ("cursor", "Cursor", &["cursor-agent", "cursor"]),
    ("opencode", "OpenCode", &["opencode"]),
    ("copilot", "GitHub Copilot CLI", &["copilot"]),
    ("amp", "Amp", &["amp"]),
    ("kimi", "Kimi CLI", &["kimi"]),
    ("pi", "Pi", &["pi"]),
    ("grok", "Grok CLI", &["grok"]),
    ("kiro", "Kiro CLI", &["kiro-cli", "kiro"]),
    ("factory", "Factory Droid", &["droid"]),
    ("qoder", "Qoder CLI", &["qodercli", "qoder"]),
    ("codebuddy", "CodeBuddy", &["codebuddy"]),
    ("rovodev", "Rovo Dev", &["acli"]),
    ("hermes-agent", "Hermes Agent", &["hermes"]),
    ("omp", "OMP", &["omp"]),
    ("campfire", "Campfire", &["campfire"]),
    ("antigravity", "Antigravity", &["antigravity"]),
];

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ProviderStatus {
    pub provider: String,
    pub state: String,
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct HookStatus {
    pub providers: Vec<ProviderStatus>,
}

/// Parses `cmux-tui --json agent hook status`.
pub fn parse_status(json: &str) -> Option<HookStatus> {
    serde_json::from_str(json).ok()
}

/// Providers whose executable is on `PATH` (a colon-separated list).
pub fn detect(path_var: &str) -> Vec<&'static str> {
    let dirs: Vec<&str> = path_var.split(':').filter(|d| !d.is_empty()).collect();
    PROVIDERS
        .iter()
        .filter(|(_, _, exes)| exes.iter().any(|e| dirs.iter().any(|d| std::path::Path::new(d).join(e).is_file())))
        .map(|(id, _, _)| *id)
        .collect()
}

pub fn display_name(id: &str) -> &str {
    PROVIDERS.iter().find(|(p, _, _)| *p == id).map(|(_, n, _)| *n).unwrap_or(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_and_detects_on_path() {
        let s = parse_status(r#"{"action":"status","providers":[{"provider":"claude","state":"installed","path":"/x"},{"provider":"codex","state":"absent"}]}"#).unwrap();
        assert_eq!(s.providers[0].state, "installed");
        let dir = std::env::temp_dir().join(format!("cmux-hooks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("codex"), "").unwrap();
        std::fs::write(dir.join("droid"), "").unwrap();
        let found = detect(&format!("/nonexistent:{}", dir.display()));
        assert_eq!(found, vec!["codex", "factory"]);
        assert_eq!(display_name("factory"), "Factory Droid");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
