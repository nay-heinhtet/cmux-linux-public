//! `cmux.json` custom commands and actions (Mac docs: Custom Commands and
//! Actions). Project files are found by searching upward from a folder
//! (`.cmux/cmux.json`, then `cmux.json`); `~/.config/cmux/cmux.json` is the
//! user-wide file. Project entries win over global ones with the same id.

use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// Type a shell command (in the current terminal or a new tab).
    Shell { command: String, new_tab: bool },
    /// Start an agent CLI in a new tab.
    Agent { cli: String, args: Vec<String> },
    /// Build a workspace from a definition.
    Workspace(WorkspaceDef),
    /// Run a built-in cmux action (`cmux.splitRight`, ...).
    Builtin(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaletteCommand {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub keywords: Vec<String>,
    pub run: Run,
    pub confirm: bool,
    /// The file it came from (project files need trust before running).
    pub source: PathBuf,
    pub project: bool,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkspaceDef {
    pub name: Option<String>,
    pub cwd: Option<String>,
    pub color: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub layout: Option<LayoutNode>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum LayoutNode {
    Pane { pane: PaneDef },
    Split {
        direction: String,
        #[serde(default)]
        split: Option<f64>,
        children: Vec<LayoutNode>,
    },
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct PaneDef {
    pub surfaces: Vec<SurfaceDef>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct SurfaceDef {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub name: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub focus: bool,
}

/// Removes `//` and `/* */` comments outside strings (cmux.json allows them).
pub fn strip_comments(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let (mut out, mut i, mut in_str) = (String::new(), 0, false);
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == '\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// Project config for a folder: `.cmux/cmux.json` or `cmux.json`, searching
/// upward.
pub fn find_project(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(d) = cur {
        for cand in [d.join(".cmux/cmux.json"), d.join("cmux.json")] {
            if cand.is_file() {
                return Some(cand);
            }
        }
        cur = d.parent();
    }
    None
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Parses one file into palette commands.
pub fn parse_file(text: &str, source: &Path, project: bool) -> Result<Vec<PaletteCommand>, String> {
    let v: Value = serde_json::from_str(&strip_comments(text)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mk = |id: String, title: String, o: &Value, run: Run| PaletteCommand {
        id,
        title,
        subtitle: o.get("subtitle").or(o.get("description")).and_then(Value::as_str).map(str::to_string),
        keywords: strings(o.get("keywords").unwrap_or(&Value::Null)),
        run,
        confirm: o.get("confirm").and_then(Value::as_bool).unwrap_or(false),
        source: source.to_path_buf(),
        project,
    };
    let mut workspaces: std::collections::HashMap<String, WorkspaceDef> = Default::default();
    for c in v.get("commands").and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = c.get("name").and_then(Value::as_str) else { continue };
        let run = if let Some(ws) = c.get("workspace") {
            let def: WorkspaceDef = serde_json::from_value(ws.clone()).map_err(|e| format!("command \"{name}\": {e}"))?;
            workspaces.insert(name.to_string(), def.clone());
            Run::Workspace(def)
        } else if let Some(cmd) = c.get("command").and_then(Value::as_str) {
            Run::Shell { command: cmd.to_string(), new_tab: false }
        } else {
            return Err(format!("command \"{name}\" needs \"command\" or \"workspace\""));
        };
        out.push(mk(format!("command:{name}"), name.to_string(), c, run));
    }
    if let Some(actions) = v.get("actions").and_then(Value::as_object) {
        for (id, a) in actions {
            if a.get("palette").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let title = a.get("title").and_then(Value::as_str).unwrap_or(id).to_string();
            let new_tab = a.get("target").and_then(Value::as_str) != Some("currentTerminal");
            let kind = a.get("type").and_then(Value::as_str).unwrap_or("command");
            let run = match kind {
                "command" => Run::Shell {
                    command: a.get("command").and_then(Value::as_str).ok_or(format!("action {id}: missing command"))?.to_string(),
                    new_tab,
                },
                "agent" => Run::Agent {
                    cli: a.get("agent").or(a.get("cli")).and_then(Value::as_str).unwrap_or("claude").to_string(),
                    args: strings(a.get("args").unwrap_or(&Value::Null)),
                },
                "workspaceCommand" => {
                    let name = a.get("command").and_then(Value::as_str).unwrap_or_default();
                    Run::Workspace(workspaces.get(name).cloned().ok_or(format!("action {id}: no workspace command \"{name}\""))?)
                }
                "workspace" => Run::Workspace(
                    serde_json::from_value(a.get("workspace").cloned().unwrap_or_default()).map_err(|e| format!("action {id}: {e}"))?,
                ),
                "builtin" => Run::Builtin(a.get("action").and_then(Value::as_str).unwrap_or(id).to_string()),
                // Setting actions are handled by the settings feature.
                _ => continue,
            };
            out.push(mk(format!("action:{id}"), title, a, run));
        }
    }
    Ok(out)
}

/// Project entries win over global entries with the same id or title.
pub fn merge(project: Vec<PaletteCommand>, global: Vec<PaletteCommand>) -> Vec<PaletteCommand> {
    let mut out = project.clone();
    for g in global {
        if !project.iter().any(|p| p.id == g.id || p.title == g.title) {
            out.push(g);
        }
    }
    out
}

/// Fuzzy score: every query character in order; earlier, word-start and
/// contiguous matches score higher. None when it does not match.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i64> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut qi, mut score, mut last) = (0usize, 0i64, None::<usize>);
    for (i, c) in t.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            score += 10;
            if i == 0 || !t[i - 1].is_alphanumeric() {
                score += 8;
            }
            if last == Some(i.wrapping_sub(1)) {
                score += 6;
            }
            score -= i as i64 / 4;
            last = Some(i);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score)
}

/// Fingerprint for the trust prompt: a project command must be approved
/// again when its file or definition changes.
pub fn fingerprint(c: &PaletteCommand) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    c.source.hash(&mut h);
    format!("{:?}", c.run).hash(&mut h);
    format!("{:016x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{
      // comment
      "commands": [
        {"name": "Format", "description": "fmt files", "keywords": ["prettier"], "command": "echo \"//not a comment\""},
        {"name": "API Stack", "workspace": {"name": "API", "cwd": "/tmp", "layout": {"direction": "horizontal", "split": 0.6, "children": [
            {"pane": {"surfaces": [{"type": "terminal", "name": "Server", "command": "echo server", "focus": true}]}},
            {"pane": {"surfaces": [{"type": "browser", "url": "http://localhost:8080"}]}}]}}}
      ],
      /* block */
      "actions": {
        "codex": {"type": "agent", "title": "Start Codex", "agent": "codex", "args": ["--full-auto"]},
        "api": {"type": "workspaceCommand", "command": "API Stack"},
        "hidden": {"type": "command", "command": "true", "palette": false}
      }
    }"#;

    #[test]
    fn parses_commands_actions_and_comments() {
        let c = parse_file(DOC, Path::new("/p/cmux.json"), true).unwrap();
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].run, Run::Shell { command: "echo \"//not a comment\"".into(), new_tab: false });
        assert_eq!(c[0].subtitle.as_deref(), Some("fmt files"));
        let Run::Workspace(ws) = &c[1].run else { panic!() };
        let Some(LayoutNode::Split { direction, children, .. }) = &ws.layout else { panic!() };
        assert_eq!((direction.as_str(), children.len()), ("horizontal", 2));
        assert!(c.iter().any(|x| x.title == "Start Codex" && x.run == Run::Agent { cli: "codex".into(), args: vec!["--full-auto".into()] }));
        assert!(c.iter().any(|x| x.id == "action:api" && matches!(x.run, Run::Workspace(_))));
    }

    #[test]
    fn errors_are_reported() {
        assert!(parse_file("{ nope", Path::new("x"), false).is_err());
        assert!(parse_file(r#"{"commands":[{"name":"x"}]}"#, Path::new("x"), false).is_err());
    }

    #[test]
    fn project_wins_and_fuzzy_ranks() {
        let p = parse_file(r#"{"commands":[{"name":"Build","command":"make"}]}"#, Path::new("p"), true).unwrap();
        let g = parse_file(r#"{"commands":[{"name":"Build","command":"cargo build"},{"name":"Test","command":"t"}]}"#, Path::new("g"), false).unwrap();
        let m = merge(p, g);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].run, Run::Shell { command: "make".into(), new_tab: false });
        assert!(fuzzy_score("spr", "Split Right").unwrap() > fuzzy_score("spr", "Show Previous").unwrap_or(i64::MIN));
        assert!(fuzzy_score("xyz", "Split Right").is_none());
    }

    #[test]
    fn finds_project_file_upward() {
        let d = std::env::temp_dir().join(format!("cmux-json-{}", std::process::id()));
        std::fs::create_dir_all(d.join("a/b/.cmux")).unwrap();
        std::fs::write(d.join("a/b/.cmux/cmux.json"), "{}").unwrap();
        std::fs::create_dir_all(d.join("a/b/c/d")).unwrap();
        assert_eq!(find_project(&d.join("a/b/c/d")), Some(d.join("a/b/.cmux/cmux.json")));
        std::fs::remove_dir_all(d).unwrap();
    }
}
