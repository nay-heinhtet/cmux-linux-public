//! Converts server render rows (`spec/render.md`) to ANSI bytes, so retained
//! scrollback can be replayed into a fresh VTE before the attach client
//! paints the live screen.

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Run {
    pub text: String,
    pub fg: Option<String>,
    pub bg: Option<String>,
    pub attrs: u16,
    pub underline: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Row {
    pub row: u32,
    pub runs: Vec<Run>,
}

fn hex(c: &str) -> Option<(u8, u8, u8)> {
    let c = c.strip_prefix('#')?;
    if c.len() != 6 {
        return None;
    }
    let p = |i| u8::from_str_radix(&c[i..i + 2], 16).ok();
    Some((p(0)?, p(2)?, p(4)?))
}

/// SGR parameters for one run, always starting from a reset.
fn sgr(run: &Run) -> String {
    let mut p = vec!["0".to_string()];
    let a = run.attrs;
    for (bit, code) in [(0x1, "1"), (0x2, "3"), (0x4, "9"), (0x8, "7"), (0x10, "2"), (0x20, "8"), (0x40, "5")] {
        if a & bit != 0 {
            p.push(code.into());
        }
    }
    match run.underline.as_deref() {
        Some("double") => p.push("21".into()),
        Some("curly") => p.push("4:3".into()),
        Some("dotted") => p.push("4:4".into()),
        Some("dashed") => p.push("4:5".into()),
        Some(_) => p.push("4".into()),
        None => {}
    }
    if let Some((r, g, b)) = run.fg.as_deref().and_then(hex) {
        p.push(format!("38;2;{r};{g};{b}"));
    }
    if let Some((r, g, b)) = run.bg.as_deref().and_then(hex) {
        p.push(format!("48;2;{r};{g};{b}"));
    }
    format!("\x1b[{}m", p.join(";"))
}

/// Renders rows as lines. Trailing blanks of unstyled runs are trimmed so a
/// narrower window does not wrap every replayed line.
pub fn rows_to_ansi(rows: &[Row]) -> Vec<u8> {
    let mut out = String::new();
    for row in rows {
        let n = row.runs.len();
        for (i, run) in row.runs.iter().enumerate() {
            // Blank cells only matter at the end of a row when they are visible.
            let blank_visible = run.bg.is_some() || run.attrs & 0x8 != 0;
            let text = if i + 1 == n && !blank_visible { run.text.trim_end() } else { run.text.as_str() };
            if text.is_empty() {
                continue;
            }
            let plain = run.fg.is_none() && run.bg.is_none() && run.attrs == 0 && run.underline.is_none();
            out.push_str(&if plain { "\x1b[0m".to_string() } else { sgr(run) });
            out.push_str(text);
        }
        out.push_str("\x1b[0m\r\n");
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, fg: Option<&str>, attrs: u16) -> Run {
        Run { text: text.into(), fg: fg.map(str::to_string), attrs, ..Default::default() }
    }

    #[test]
    fn styles_and_trims() {
        let rows = vec![Row { row: 0, runs: vec![run("RED", Some("#cc6666"), 1), run(" plain     ", None, 0)] }];
        let s = String::from_utf8(rows_to_ansi(&rows)).unwrap();
        assert_eq!(s, "\x1b[0;1;38;2;204;102;102mRED\x1b[0m plain\x1b[0m\r\n");
    }

    #[test]
    fn keeps_trailing_background_fill() {
        let mut r = run("   ", None, 0);
        r.bg = Some("#000080".into());
        let s = String::from_utf8(rows_to_ansi(&[Row { row: 0, runs: vec![run("x", None, 0), r] }])).unwrap();
        assert!(s.contains("48;2;0;0;128m   "));
    }

    #[test]
    fn parses_server_rows() {
        let v = serde_json::json!([{"row":0,"runs":[{"text":"ok","fg":"#00ff00","bg":null,"attrs":2,"underline":"curly"}]}]);
        let rows: Vec<Row> = serde_json::from_value(v).unwrap();
        let s = String::from_utf8(rows_to_ansi(&rows)).unwrap();
        assert!(s.starts_with("\x1b[0;3;4:3;38;2;0;255;0mok"));
    }
}
