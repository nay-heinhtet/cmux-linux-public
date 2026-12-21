//! Search across agent transcripts (Mac: Global Search agent sessions).
//! Claude Code keeps sessions in `~/.claude/projects/<dir>/<session>.jsonl`,
//! Codex in `~/.codex/sessions/**/rollout-*.jsonl`.

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub path: PathBuf,
    /// "Claude" or "Codex".
    pub agent: &'static str,
    pub session_id: String,
    pub modified: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub transcript: Transcript,
    pub snippet: String,
    pub cwd: Option<String>,
    pub role: String,
}

/// Default roots; `CMUX_LINUX_TRANSCRIPTS` (colon-separated) overrides them.
pub fn roots() -> Vec<(PathBuf, &'static str)> {
    if let Ok(v) = std::env::var("CMUX_LINUX_TRANSCRIPTS") {
        return v
            .split(':')
            .filter(|s| !s.is_empty())
            .map(|p| (PathBuf::from(p), if p.contains("codex") { "Codex" } else { "Claude" }))
            .collect();
    }
    let home = crate::state::home();
    vec![(home.join(".claude/projects"), "Claude"), (home.join(".codex/sessions"), "Codex")]
}

/// Every `.jsonl` under the roots, newest first.
pub fn list(roots: &[(PathBuf, &'static str)]) -> Vec<Transcript> {
    fn walk(dir: &Path, agent: &'static str, depth: u32, out: &mut Vec<Transcript>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && depth < 5 {
                walk(&p, agent, depth + 1, out);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                let modified = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                let session_id = p.file_stem().map(|s| s.to_string_lossy().trim_start_matches("rollout-").to_string()).unwrap_or_default();
                out.push(Transcript { path: p, agent, session_id, modified });
            }
        }
    }
    let mut out = Vec::new();
    for (r, a) in roots {
        walk(r, a, 0, &mut out);
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

/// Text of one transcript line: every `text`/`content` string inside its
/// message, plus the role and the session's folder when present.
pub fn line_text(v: &Value) -> (String, String, Option<String>) {
    fn collect(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| collect(x, out)),
            Value::Object(o) => {
                for k in ["text", "content", "message", "payload"] {
                    if let Some(x) = o.get(k) {
                        collect(x, out);
                    }
                }
            }
            _ => {}
        }
    }
    let role = v
        .get("type")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/payload/role").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let mut parts = Vec::new();
    if matches!(role.as_str(), "user" | "assistant" | "response_item" | "message" | "event_msg") {
        collect(v.get("message").or(v.get("payload")).unwrap_or(&Value::Null), &mut parts);
    }
    let cwd = v.get("cwd").or_else(|| v.pointer("/payload/cwd")).and_then(Value::as_str).map(str::to_string);
    (parts.join(" "), role, cwd)
}

/// Up to `per_file` snippets per transcript, `limit` in total.
pub fn search(transcripts: &[Transcript], query: &str, per_file: usize, limit: usize) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    if q.len() < 2 {
        return hits;
    }
    for t in transcripts {
        let Ok(f) = std::fs::File::open(&t.path) else { continue };
        let (mut n, mut cwd) = (0, None);
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if !line.to_lowercase().contains(&q) {
                if cwd.is_none() && line.contains("\"cwd\"") {
                    cwd = serde_json::from_str::<Value>(&line).ok().and_then(|v| line_text(&v).2);
                }
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            let (text, role, c) = line_text(&v);
            if c.is_some() {
                cwd = c;
            }
            if let Some(snippet) = snippet(&text, &q, 70) {
                hits.push(Hit { transcript: t.clone(), snippet, cwd: cwd.clone(), role });
                n += 1;
                if n >= per_file || hits.len() >= limit {
                    break;
                }
            }
        }
        if hits.len() >= limit {
            break;
        }
    }
    hits
}

/// `…context match context…` around the first match (case-insensitive).
pub fn snippet(text: &str, q: &str, radius: usize) -> Option<String> {
    let lower = text.to_lowercase();
    let at = lower.find(q)?;
    // Work in chars so we never split a UTF-8 sequence.
    let chars: Vec<char> = text.chars().collect();
    let char_at = text[..at.min(text.len())].chars().count();
    let start = char_at.saturating_sub(radius);
    let end = (char_at + q.chars().count() + radius).min(chars.len());
    let body: String = chars[start..end].iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("{}{}{}", if start > 0 { "…" } else { "" }, body, if end < chars.len() { "…" } else { "" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_words_in_claude_and_codex_transcripts() {
        let d = std::env::temp_dir().join(format!("cmux-tx-{}", std::process::id()));
        let claude = d.join("claude/projects/-home-me-app");
        let codex = d.join("codex/sessions/2026/11/28");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(
            claude.join("abc-123.jsonl"),
            concat!(
                r#"{"type":"user","cwd":"/home/me/app","message":{"role":"user","content":"please refactor the zebra parser"}}"#, "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done: the Zebra parser now streams."}]}}"#, "\n",
                r#"{"type":"summary","summary":"zebra in a summary is ignored"}"#, "\n"
            ),
        )
        .unwrap();
        std::fs::write(
            codex.join("rollout-xyz.jsonl"),
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"zebra migration applied"}]}}"#,
        )
        .unwrap();
        let roots = vec![(d.join("claude/projects"), "Claude"), (d.join("codex/sessions"), "Codex")];
        let all = list(&roots);
        assert_eq!(all.len(), 2);
        let hits = search(&all, "zebra", 5, 50);
        assert_eq!(hits.len(), 3);
        let claude_hit = hits.iter().find(|h| h.transcript.agent == "Claude").unwrap();
        assert_eq!(claude_hit.transcript.session_id, "abc-123");
        assert_eq!(claude_hit.cwd.as_deref(), Some("/home/me/app"));
        assert!(hits.iter().any(|h| h.transcript.agent == "Codex" && h.snippet.contains("zebra migration")));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn snippets_are_bounded_and_utf8_safe() {
        let s = snippet("ünïcödé text with the needle inside a long sentence", "needle", 5).unwrap();
        assert_eq!(s, "…the needle insi…");
        assert!(snippet("abc", "zzz", 3).is_none());
    }
}
