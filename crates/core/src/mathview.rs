//! Data for the math pane: the turns of a Claude Code session transcript and
//! the rules for which files the pane may read.
//!
//! The pane is a web page (KaTeX + Markdown) served by the app on loopback;
//! this module is the part that needs no GUI, so it is unit-tested here.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SKIP_PREFIXES: [&str; 5] = ["<local-command", "<command-name", "<system-reminder", "<command-message", "<command-args"];

/// Folder name Claude Code uses under `~/.claude/projects` for a working directory:
/// every character that is not a letter or digit becomes `-`.
pub fn project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// The newest transcript for `cwd`, or the newest of all when `cwd` is empty or has none.
pub fn latest_transcript(projects_root: &Path, cwd: &str) -> Option<PathBuf> {
    fn newest(dir: &Path, deep: bool) -> Option<(std::time::SystemTime, PathBuf)> {
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            let cand = if p.is_dir() && deep {
                newest(&p, false)
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                e.metadata().and_then(|m| m.modified()).ok().map(|t| (t, p))
            } else {
                None
            };
            if let Some(c) = cand {
                if best.as_ref().is_none_or(|b| c.0 > b.0) {
                    best = Some(c);
                }
            }
        }
        best
    }
    if !cwd.is_empty() {
        if let Some((_, p)) = newest(&projects_root.join(project_dir_name(cwd)), false) {
            return Some(p);
        }
    }
    newest(projects_root, true).map(|(_, p)| p)
}

/// True when `path` (after resolving links) is inside one of `roots`.
pub fn allowed(path: &Path, roots: &[PathBuf]) -> bool {
    let Ok(real) = std::fs::canonicalize(path) else { return false };
    roots.iter().filter_map(|r| std::fs::canonicalize(r).ok()).any(|r| real.starts_with(r))
}

/// True when `text` holds a formula the viewer would typeset: `$...$`, `$$...$$`, `\\(...\\)` or
/// `\\[...\\]`. Code spans and fenced code are ignored, and prices such as `$5 and $6` do not count.
/// The rules match the viewer page (`assets/math/app.js`).
pub fn has_math(text: &str) -> bool {
    // Drop fenced and inline code first.
    let mut plain = String::new();
    let mut fence = false;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let mut in_code = false;
        for c in line.chars() {
            if c == '`' {
                in_code = !in_code;
            } else if !in_code {
                plain.push(c);
            }
        }
        plain.push('\n');
    }
    if plain.contains("$$") && plain.split("$$").count() >= 3 {
        return true;
    }
    if (plain.contains("\\[") && plain.contains("\\]")) || (plain.contains("\\(") && plain.contains("\\)")) {
        return true;
    }
    for line in plain.lines() {
        let c: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < c.len() {
            let escaped = i > 0 && c[i - 1] == '\\';
            if c[i] == '$' && !escaped && c.get(i + 1).is_some_and(|n| !n.is_whitespace() && *n != '$') {
                if let Some(j) = (i + 2..c.len()).find(|&j| c[j] == '$' && c[j - 1] != '\\') {
                    if !c[j - 1].is_whitespace() && !c.get(j + 1).is_some_and(|n| n.is_ascii_digit()) {
                        return true;
                    }
                }
            }
            i += 1;
        }
    }
    false
}

fn clean_user(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || SKIP_PREFIXES.iter().any(|p| t.starts_with(p)) || t.starts_with("[Image: source:") {
        return None;
    }
    Some(t.to_string())
}

/// Chat turns in order: `{role: user|assistant|tool, text, name?}`.
/// Thinking, hook output, attachments and tool results are left out;
/// tool calls are included only when `tools` is set.
pub fn turns(jsonl: &str, tools: bool) -> Vec<Value> {
    let mut out = Vec::new();
    for line in jsonl.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let role = d["type"].as_str().unwrap_or("");
        if !matches!(role, "user" | "assistant") || d["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let blocks: Vec<Value> = match &d["message"]["content"] {
            Value::String(s) => vec![json!({"type": "text", "text": s})],
            Value::Array(a) => a.clone(),
            _ => continue,
        };
        for b in blocks {
            match b["type"].as_str().unwrap_or("") {
                "text" => {
                    let raw = b["text"].as_str().unwrap_or("");
                    let text = if role == "user" { clean_user(raw) } else { Some(raw.to_string()).filter(|t| !t.trim().is_empty()) };
                    if let Some(text) = text {
                        out.push(json!({"role": role, "text": text}));
                    }
                }
                "image" if role == "user" => out.push(json!({"role": "user", "text": "*[image]*"})),
                "tool_use" if tools => {
                    let i = &b["input"];
                    let s = ["command", "file_path", "description"].iter().find_map(|k| i[*k].as_str()).unwrap_or("");
                    out.push(json!({"role": "tool", "name": b["name"].as_str().unwrap_or("tool"), "text": s.chars().take(400).collect::<String>()}));
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
{"type":"user","message":{"content":"is $x^2$ shown?"}}
{"type":"user","message":{"content":"<local-command-caveat>x</local-command-caveat>"}}
{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"Yes: $$x^2$$"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","content":"out"}]}}
{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"hidden"}]}}
{"type":"user","message":{"content":[{"type":"text","text":"[Image: source: /x.png]"},{"type":"image"}]}}
not json
"#;

    #[test]
    fn turns_keep_chat_and_drop_noise() {
        let t = turns(SAMPLE, false);
        let roles: Vec<_> = t.iter().map(|v| v["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert_eq!(t[0]["text"], "is $x^2$ shown?");
        assert_eq!(t[2]["text"], "*[image]*");
    }

    #[test]
    fn turns_show_tool_calls_on_request() {
        let t = turns(SAMPLE, true);
        let tool = t.iter().find(|v| v["role"] == "tool").unwrap();
        assert_eq!(tool["name"], "Bash");
        assert_eq!(tool["text"], "ls");
    }

    #[test]
    fn has_math_finds_formulas_and_skips_prices_and_code() {
        assert!(has_math("the roots of $x^2 + 1$ are"));
        assert!(has_math("$$\\frac{a}{b}$$"));
        assert!(has_math("display \\[ a+b \\] here"));
        assert!(has_math("inline \\(a\\) here"));
        assert!(!has_math("it costs $5 and $6 today"));
        assert!(!has_math("run `echo $HOME and $PATH` now"));
        assert!(!has_math("```\n$$x$$\n```"));
        assert!(!has_math("a $ b $ c"));
        assert!(!has_math("plain text"));
    }

    #[test]
    fn project_dir_matches_claude_code_naming() {
        assert_eq!(project_dir_name("/mnt/shared/projects/cmux"), "-mnt-shared-projects-cmux");
        assert_eq!(project_dir_name("/home/o/my.app"), "-home-o-my-app");
    }

    #[test]
    fn latest_transcript_prefers_the_project_then_anything() {
        let root = std::env::temp_dir().join(format!("cmux-math-test-{}", std::process::id()));
        let a = root.join("-work-a");
        let b = root.join("-work-b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("one.jsonl"), "{}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::write(b.join("two.jsonl"), "{}").unwrap();
        assert_eq!(latest_transcript(&root, "/work/a").unwrap(), a.join("one.jsonl"));
        assert_eq!(latest_transcript(&root, "").unwrap(), b.join("two.jsonl"));
        assert_eq!(latest_transcript(&root, "/nowhere").unwrap(), b.join("two.jsonl"));
        assert!(allowed(&a.join("one.jsonl"), &[root.clone()]));
        assert!(!allowed(&a.join("one.jsonl"), &[b.clone()]));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
