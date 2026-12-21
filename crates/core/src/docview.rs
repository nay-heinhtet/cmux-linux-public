//! Pure helpers for the file viewers (Mac `FilePreviewPanel`, markdown
//! viewer, `DiffViewer`): Markdown to Pango markup, and the file/hunk
//! positions of a unified diff for next/previous navigation.

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Inline spans: `code`, **bold**, *italic* / _italic_, [text](url).
fn inline(s: &str) -> String {
    let mut out = String::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let find = |from: usize, pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (from..c.len()).find(|&j| c[j..].starts_with(&p))
    };
    while i < c.len() {
        let rest: String = c[i..].iter().collect();
        if c[i] == '`'
            && let Some(e) = find(i + 1, "`")
        {
            out.push_str(&format!("<tt>{}</tt>", esc(&c[i + 1..e].iter().collect::<String>())));
            i = e + 1;
            continue;
        }
        if rest.starts_with("**")
            && let Some(e) = find(i + 2, "**")
        {
            out.push_str(&format!("<b>{}</b>", inline(&c[i + 2..e].iter().collect::<String>())));
            i = e + 2;
            continue;
        }
        if (c[i] == '*' || c[i] == '_')
            && i + 1 < c.len()
            && c[i + 1] != ' '
            && let Some(e) = find(i + 1, &c[i].to_string())
        {
            out.push_str(&format!("<i>{}</i>", inline(&c[i + 1..e].iter().collect::<String>())));
            i = e + 1;
            continue;
        }
        if c[i] == '['
            && let Some(m) = find(i + 1, "](")
            && let Some(e) = find(m + 2, ")")
        {
            let text: String = c[i + 1..m].iter().collect();
            let url: String = c[m + 2..e].iter().collect();
            out.push_str(&format!("<a href=\"{}\">{}</a>", esc(&url).replace('"', "&quot;"), inline(&text)));
            i = e + 1;
            continue;
        }
        out.push_str(&esc(&c[i].to_string()));
        i += 1;
    }
    out
}

/// Markdown to Pango markup (headings, lists, quotes, code blocks, rules).
pub fn markdown_to_pango(md: &str) -> String {
    let mut out = Vec::new();
    let mut in_code = false;
    for line in md.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            out.push(format!("<tt><span background=\"#80808030\">{}</span></tt>", esc(t)));
            continue;
        }
        let s = t.trim_start();
        let level = s.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&level) && s[level..].starts_with(' ') {
            let size = ["xx-large", "x-large", "large", "medium", "medium", "small"][level - 1];
            out.push(format!("<span size=\"{size}\" weight=\"bold\">{}</span>", inline(s[level..].trim())));
        } else if s == "---" || s == "***" || s == "___" {
            out.push("<span foreground=\"#808080\">──────────────────────────────</span>".into());
        } else if let Some(r) = s.strip_prefix("- ").or(s.strip_prefix("* ")).or(s.strip_prefix("+ ")) {
            let indent = "  ".repeat((t.len() - s.len()) / 2);
            let item = if let Some(x) = r.strip_prefix("[ ] ") {
                format!("☐ {}", inline(x))
            } else if let Some(x) = r.strip_prefix("[x] ").or(r.strip_prefix("[X] ")) {
                format!("☑ {}", inline(x))
            } else {
                format!("• {}", inline(r))
            };
            out.push(format!("{indent}{item}"));
        } else if let Some(r) = s.strip_prefix("> ") {
            out.push(format!("<span foreground=\"#808080\">▎ <i>{}</i></span>", inline(r)));
        } else {
            out.push(inline(t));
        }
    }
    out.join("\n")
}

/// Line numbers (0-based) where each file and each hunk of a unified diff starts.
#[derive(Debug, Default, PartialEq)]
pub struct DiffIndex {
    pub files: Vec<usize>,
    pub hunks: Vec<usize>,
}

pub fn diff_index(diff: &str) -> DiffIndex {
    let mut ix = DiffIndex::default();
    for (n, l) in diff.lines().enumerate() {
        if l.starts_with("diff --git ") {
            ix.files.push(n);
        } else if l.starts_with("@@") {
            ix.hunks.push(n);
        }
    }
    ix
}

/// The next (or previous) mark after (before) `line`.
pub fn step(marks: &[usize], line: usize, forward: bool) -> Option<usize> {
    if forward { marks.iter().copied().find(|m| *m > line) } else { marks.iter().rev().copied().find(|m| *m < line) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_markdown() {
        let m = markdown_to_pango("# Title\nSome **bold** and `a<b` and [cmux](https://cmux.com)\n- [x] done\n```\nlet x = 1 < 2;\n```");
        assert!(m.contains("<span size=\"xx-large\" weight=\"bold\">Title</span>"));
        assert!(m.contains("<b>bold</b>") && m.contains("<tt>a&lt;b</tt>"));
        assert!(m.contains("<a href=\"https://cmux.com\">cmux</a>"));
        assert!(m.contains("☑ done"));
        assert!(m.contains("1 &lt; 2"));
    }

    #[test]
    fn indexes_diffs() {
        let d = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/y b/y\n@@ -2 +2 @@\n-c\n+d\n";
        let ix = diff_index(d);
        assert_eq!(ix.files, vec![0, 6]);
        assert_eq!(ix.hunks, vec![3, 7]);
        assert_eq!(step(&ix.hunks, 3, true), Some(7));
        assert_eq!(step(&ix.files, 6, false), Some(0));
        assert_eq!(step(&ix.files, 6, true), None);
    }
}
