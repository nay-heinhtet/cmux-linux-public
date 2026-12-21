//! The pure parts of the tmux compatibility shim used by `cmux claude-teams`
//! (Mac `CMUXCLI+TmuxCompat*`): argument parsing, `#{…}` formats and
//! `send-keys` key names. Claude Code's teammate mode drives tmux; the shim
//! turns those calls into cmux splits. tmux pane ids are `%<pane>` and window
//! ids are `@<workspace>`, using the server's numeric ids.

use std::collections::HashMap;

/// What `tmux -V` reports. Claude Code checks for 3.2+ before using `-e`.
pub const VERSION: &str = "tmux 3.4";

/// Splits `tmux [-S sock] [-L name] [-f file] command args…`.
pub fn split_command(args: &[String]) -> (Option<String>, Vec<String>) {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-S" | "-L" | "-f" | "-T" => i += 2,
            "-2" | "-u" | "-q" | "-N" | "-l" => i += 1,
            "-V" | "-v" => return (Some("-V".into()), Vec::new()),
            _ => break,
        }
    }
    let Some(cmd) = args.get(i) else { return (None, Vec::new()) };
    (Some(cmd.clone()), args[i + 1..].to_vec())
}

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub values: HashMap<String, String>,
    pub flags: Vec<String>,
    pub positional: Vec<String>,
}

impl Parsed {
    pub fn value(&self, f: &str) -> Option<&str> {
        self.values.get(f).map(String::as_str)
    }
    pub fn has(&self, f: &str) -> bool {
        self.flags.iter().any(|x| x == f)
    }
}

/// tmux-style options: `-t x`, `-tx`, grouped booleans (`-dP`), `--` ends
/// options. Unknown flags are kept as booleans.
pub fn parse(args: &[String], value_flags: &[&str]) -> Parsed {
    let mut p = Parsed::default();
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if a == "--" {
            p.positional.extend(it.by_ref().cloned());
            break;
        }
        if a.len() > 1 && a.starts_with('-') && p.positional.is_empty() {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut k = 0;
            while k < chars.len() {
                let f = format!("-{}", chars[k]);
                if value_flags.contains(&f.as_str()) {
                    let rest: String = chars[k + 1..].iter().collect();
                    let v = if rest.is_empty() { it.next().cloned().unwrap_or_default() } else { rest };
                    p.values.insert(f, v);
                    break;
                }
                p.flags.push(f);
                k += 1;
            }
            continue;
        }
        p.positional.push(a.clone());
    }
    p
}

/// Renders `#{name}` (and `#{?…}`-free) tmux formats from a context.
/// Unknown names render empty, like tmux. `#[…]` style blocks are dropped.
pub fn render(format: &str, ctx: &HashMap<&str, String>) -> String {
    let mut out = String::new();
    let mut rest = format;
    while let Some(i) = rest.find('#') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        if let Some(body) = tail.strip_prefix('{') {
            if let Some(end) = body.find('}') {
                out.push_str(ctx.get(&body[..end]).map(String::as_str).unwrap_or(""));
                rest = &body[end + 1..];
                continue;
            }
        } else if let Some(body) = tail.strip_prefix('[') {
            if let Some(end) = body.find(']') {
                rest = &body[end + 1..];
                continue;
            }
        } else if let Some(c) = tail.chars().next() {
            // Short aliases: #D pane id, #S session, #W window name, #P index.
            let key = match c {
                'D' => Some("pane_id"),
                'S' => Some("session_name"),
                'W' => Some("window_name"),
                'P' => Some("pane_index"),
                'I' => Some("window_index"),
                'T' => Some("pane_title"),
                '#' => {
                    out.push('#');
                    rest = &tail[1..];
                    continue;
                }
                _ => None,
            };
            if let Some(k) = key {
                out.push_str(ctx.get(k).map(String::as_str).unwrap_or(""));
                rest = &tail[c.len_utf8()..];
                continue;
            }
        }
        out.push('#');
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// The text `send-keys` types: key names become their bytes unless `-l`.
pub fn send_keys_text(keys: &[String], literal: bool) -> String {
    if literal {
        return keys.join("");
    }
    let mut out = String::new();
    for k in keys {
        let named = match k.as_str() {
            "Enter" | "C-m" | "KPEnter" => Some("\r"),
            "Tab" | "C-i" => Some("\t"),
            "Escape" | "C-[" => Some("\x1b"),
            "Space" => Some(" "),
            "BSpace" => Some("\x7f"),
            "Up" => Some("\x1b[A"),
            "Down" => Some("\x1b[B"),
            "Right" => Some("\x1b[C"),
            "Left" => Some("\x1b[D"),
            "Home" => Some("\x1b[H"),
            "End" => Some("\x1b[F"),
            _ => None,
        };
        if let Some(n) = named {
            out.push_str(n);
            continue;
        }
        if let Some(c) = k.strip_prefix("C-").filter(|c| c.len() == 1).and_then(|c| c.chars().next()) {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() {
                out.push((c as u8 - b'a' + 1) as char);
                continue;
            }
        }
        out.push_str(k);
    }
    out
}

/// A target like `%12`, `@3`, `name:1.%12`, `=name:` → its parts.
#[derive(Debug, PartialEq)]
pub enum Target {
    Pane(u64),
    Window(u64),
    Named(String),
    Current,
}

pub fn parse_target(t: Option<&str>) -> Target {
    let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) else { return Target::Current };
    // The pane part wins: `sess:win.%3` or `%3`.
    if let Some(i) = t.rfind('%')
        && let Ok(n) = t[i + 1..].parse()
    {
        return Target::Pane(n);
    }
    if let Some(i) = t.rfind('@')
        && let Ok(n) = t[i + 1..].chars().take_while(char::is_ascii_digit).collect::<String>().parse()
    {
        return Target::Window(n);
    }
    let name = t.trim_start_matches('=').split(':').next().unwrap_or("").to_string();
    if name.is_empty() { Target::Current } else { Target::Named(name) }
}

/// A size like `70%` or `30` (cells) as a fraction of `total` cells.
pub fn size_fraction(spec: &str, total: Option<u32>) -> Option<f64> {
    let spec = spec.trim();
    if let Some(p) = spec.strip_suffix('%') {
        return p.parse::<f64>().ok().map(|p| (p / 100.0).clamp(0.05, 0.95));
    }
    let cells: f64 = spec.parse().ok()?;
    let total = total? as f64;
    (total > 0.0).then(|| (cells / total).clamp(0.05, 0.95))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn splits_global_options() {
        assert_eq!(split_command(&s(&["-S", "/tmp/x", "list-panes", "-F", "#{pane_id}"])), (Some("list-panes".into()), s(&["-F", "#{pane_id}"])));
        assert_eq!(split_command(&s(&["-V"])).0.as_deref(), Some("-V"));
        assert_eq!(split_command(&s(&["-L", "claude-swarm-1", "has-session", "-t", "x"])).0.as_deref(), Some("has-session"));
    }

    #[test]
    fn parses_claude_split_window() {
        let p = parse(&s(&["-d", "-t", "%3", "-h", "-l", "70%", "-P", "-F", "#{pane_id}", "--", "cat"]), &["-t", "-l", "-F", "-c"]);
        assert!(p.has("-d") && p.has("-h") && p.has("-P"));
        assert_eq!(p.value("-t"), Some("%3"));
        assert_eq!(p.value("-l"), Some("70%"));
        assert_eq!(p.positional, s(&["cat"]));
        let g = parse(&s(&["-dP", "-t%4"]), &["-t"]);
        assert!(g.has("-d") && g.has("-P"));
        assert_eq!(g.value("-t"), Some("%4"));
    }

    #[test]
    fn renders_formats() {
        let mut c = HashMap::new();
        c.insert("pane_id", "%7".to_string());
        c.insert("window_id", "@2".to_string());
        assert_eq!(render("#{pane_id}", &c), "%7");
        assert_eq!(render("#{window_id}:#{pane_id} #{nope}!", &c), "@2:%7 !");
        assert_eq!(render("#[fg=red,bold] #D #[default]", &c), " %7 ");
        assert_eq!(render("100## done", &c), "100# done");
    }

    #[test]
    fn translates_keys() {
        assert_eq!(send_keys_text(&s(&["echo hi", "Enter"]), false), "echo hi\r");
        assert_eq!(send_keys_text(&s(&["C-c"]), false), "\x03");
        assert_eq!(send_keys_text(&s(&["Enter"]), true), "Enter");
    }

    #[test]
    fn parses_targets() {
        assert_eq!(parse_target(Some("%12")), Target::Pane(12));
        assert_eq!(parse_target(Some("claude:0.%3")), Target::Pane(3));
        assert_eq!(parse_target(Some("@5")), Target::Window(5));
        assert_eq!(parse_target(Some("=claude-swarm:")), Target::Named("claude-swarm".into()));
        assert_eq!(parse_target(None), Target::Current);
    }

    #[test]
    fn sizes() {
        assert_eq!(size_fraction("70%", None), Some(0.7));
        assert_eq!(size_fraction("40", Some(160)), Some(0.25));
        assert_eq!(size_fraction("40", None), None);
    }
}
