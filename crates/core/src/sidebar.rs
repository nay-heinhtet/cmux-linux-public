//! Workspace-row metadata for the sidebar: git branch, folder, pull request,
//! listening ports. Mirrors `Sources/Sidebar` and `SidebarPathFormatter`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// One listening TCP socket from `ss -H -ltnp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub pids: Vec<i32>,
}

/// Parses `ss -H -ltnp` output (what `machine-listening-tcp` returns).
pub fn parse_ss(stdout: &str) -> Vec<Listener> {
    let mut out: Vec<Listener> = Vec::new();
    for line in stdout.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        // ss -H: State Recv-Q Send-Q Local Peer [Process]
        let local = cols[3];
        let Some(port) = local.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else { continue };
        let mut pids = Vec::new();
        for part in line.split("pid=").skip(1) {
            let n: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(p) = n.parse() {
                pids.push(p);
            }
        }
        if let Some(existing) = out.iter_mut().find(|l| l.port == port) {
            for p in pids {
                if !existing.pids.contains(&p) {
                    existing.pids.push(p);
                }
            }
        } else {
            out.push(Listener { port, pids });
        }
    }
    out
}

/// Finds the git branch for a directory by reading `.git/HEAD` up the tree.
/// Handles worktrees (`.git` file) and detached HEADs (short sha).
pub fn git_branch(dir: &Path) -> Option<String> {
    let (_, git_dir) = git_root(dir)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(r) = head.strip_prefix("ref: ") {
        return Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_string());
    }
    if head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(head[..7].to_string());
    }
    None
}

/// Returns (worktree root, git dir) for the repository containing `dir`.
pub fn git_root(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some((d.to_path_buf(), dot));
        }
        if dot.is_file() {
            let txt = std::fs::read_to_string(&dot).ok()?;
            let p = txt.trim().strip_prefix("gitdir:")?.trim();
            let p = if Path::new(p).is_absolute() { PathBuf::from(p) } else { d.join(p) };
            return Some((d.to_path_buf(), p));
        }
        cur = d.parent();
    }
    None
}

/// `/home/me/src/x` -> `~/src/x` (SidebarPathFormatter.shortenedPath).
pub fn shorten_path(path: &str, home: &str) -> String {
    let t = path.trim();
    if t.is_empty() || home.is_empty() {
        return t.to_string();
    }
    if t == home {
        return "~".into();
    }
    match t.strip_prefix(home).filter(|r| r.starts_with('/')) {
        Some(rest) => format!("~{rest}"),
        None => t.to_string(),
    }
}

/// Longest to shortest forms: `~/a/b/c`, `…/b/c`, `…/c`.
pub fn path_candidates(path: &str, home: &str) -> Vec<String> {
    let abbr = shorten_path(path, home);
    if abbr.is_empty() {
        return vec![];
    }
    if abbr == "~" || abbr == "/" {
        return vec![abbr];
    }
    let prefix = if abbr.starts_with("~/") { 2 } else if abbr.starts_with('/') { 1 } else { 0 };
    let parts: Vec<&str> = abbr[prefix..].split('/').filter(|p| !p.is_empty()).collect();
    let mut out = vec![abbr.clone()];
    for drop in 1..parts.len() {
        out.push(format!("…/{}", parts[drop..].join("/")));
    }
    out
}

/// What the poller learned about one terminal.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TermInfo {
    pub pid: Option<i32>,
    pub cwd: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub state: String,
    pub url: String,
}

/// Sidebar metadata for one workspace.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspaceMeta {
    /// `(branch, directory candidates)` per distinct pane location.
    pub branch_lines: Vec<(Option<String>, Vec<String>)>,
    pub pull_requests: Vec<PullRequest>,
    pub ports: Vec<u16>,
    /// The folder a file manager would open.
    pub folder: Option<String>,
}

/// Deduplicates pane locations into branch/directory lines, first pane first.
pub fn branch_lines(terms: &[TermInfo], home: &str) -> Vec<(Option<String>, Vec<String>)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for t in terms {
        let Some(cwd) = &t.cwd else { continue };
        if seen.insert((t.branch.clone(), cwd.clone())) {
            out.push((t.branch.clone(), path_candidates(cwd, home)));
        }
    }
    out
}

/// Formats a branch line as the Mac row does for the default vertical layout.
pub fn format_branch_line(branch: &Option<String>, dirs: &[String]) -> String {
    match (branch, dirs.first()) {
        (Some(b), Some(d)) => format!("{b} · {d}"),
        (Some(b), None) => b.clone(),
        (None, Some(d)) => d.clone(),
        (None, None) => String::new(),
    }
}

/// Assigns listening ports to the workspace whose terminal started them.
///
/// `parent_of` returns a process's parent pid. A port belongs to the first
/// workspace whose terminal pid appears among the listener's ancestors.
pub fn assign_ports(
    listeners: &[Listener],
    term_pids: &HashMap<i32, String>,
    parent_of: impl Fn(i32) -> Option<i32>,
) -> HashMap<String, Vec<u16>> {
    let mut out: HashMap<String, Vec<u16>> = HashMap::new();
    for l in listeners {
        'pids: for &pid in &l.pids {
            let mut cur = Some(pid);
            let mut steps = 0;
            while let Some(p) = cur {
                if let Some(ws) = term_pids.get(&p) {
                    let v = out.entry(ws.clone()).or_default();
                    if !v.contains(&l.port) {
                        v.push(l.port);
                    }
                    break 'pids;
                }
                if p <= 1 || steps > 64 {
                    break;
                }
                steps += 1;
                cur = parent_of(p);
            }
        }
    }
    for v in out.values_mut() {
        v.sort_unstable();
    }
    out
}

/// Reads a parent pid from `/proc/<pid>/stat`.
pub fn proc_parent(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may contain spaces; fields after the last ')' are fixed.
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Parses `gh pr view --json number,state,url` output.
pub fn parse_gh_pr(json: &str) -> Option<PullRequest> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(PullRequest {
        number: v.get("number")?.as_u64()?,
        state: v.get("state")?.as_str()?.to_lowercase(),
        url: v.get("url")?.as_str()?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ss_with_and_without_owner() {
        let out = "LISTEN 0 5 127.0.0.1:29754 0.0.0.0:*\nLISTEN 0 511 0.0.0.0:8123 0.0.0.0:* users:((\"python\",pid=42,fd=3))\nLISTEN 0 511 [::]:8123 [::]:* users:((\"python\",pid=42,fd=4))\n";
        let l = parse_ss(out);
        assert_eq!(l, vec![Listener { port: 29754, pids: vec![] }, Listener { port: 8123, pids: vec![42] }]);
    }

    #[test]
    fn shortens_paths_like_the_mac() {
        assert_eq!(shorten_path("/home/me", "/home/me"), "~");
        assert_eq!(shorten_path("/home/me/src/x", "/home/me"), "~/src/x");
        assert_eq!(shorten_path("/home/meow", "/home/me"), "/home/meow");
        assert_eq!(path_candidates("/home/me/a/b/c", "/home/me"), vec!["~/a/b/c", "…/b/c", "…/c"]);
        assert_eq!(path_candidates("/tmp", "/home/me"), vec!["/tmp"]);
    }

    #[test]
    fn reads_branches_including_worktrees_and_detached() {
        let root = std::env::temp_dir().join(format!("cmux-git-{}", std::process::id()));
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("sub/dir")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        assert_eq!(git_branch(&repo.join("sub/dir")).as_deref(), Some("feature/x"));
        let wt = root.join("wt");
        let wt_git = root.join("gitdirs/wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        std::fs::write(wt_git.join("HEAD"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
        assert_eq!(git_branch(&wt).as_deref(), Some("0123456"));
        assert_eq!(git_branch(Path::new("/")), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dedups_branch_lines_and_formats() {
        let t = |b: &str, c: &str| TermInfo { pid: None, cwd: Some(c.into()), branch: Some(b.into()) };
        let lines = branch_lines(&[t("main", "/h/a"), t("main", "/h/a"), t("x", "/h/b")], "/h");
        assert_eq!(lines.len(), 2);
        assert_eq!(format_branch_line(&lines[0].0, &lines[0].1), "main · ~/a");
        assert_eq!(format_branch_line(&None, &["/tmp".into()]), "/tmp");
    }

    #[test]
    fn ports_follow_process_ancestry() {
        let listeners = vec![
            Listener { port: 8123, pids: vec![300] },
            Listener { port: 22, pids: vec![] },
            Listener { port: 5000, pids: vec![999] },
        ];
        let mut terms = HashMap::new();
        terms.insert(100, "ws-a".to_string());
        let parents: HashMap<i32, i32> = [(300, 200), (200, 100), (999, 1)].into();
        let got = assign_ports(&listeners, &terms, |p| parents.get(&p).copied());
        assert_eq!(got.get("ws-a"), Some(&vec![8123]));
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn parses_gh_output() {
        let pr = parse_gh_pr(r#"{"number":12,"state":"OPEN","url":"https://x/pull/12"}"#).unwrap();
        assert_eq!((pr.number, pr.state.as_str()), (12, "open"));
        assert!(parse_gh_pr("no pull requests found").is_none());
    }

    #[test]
    fn proc_parent_of_self() {
        let me = std::process::id() as i32;
        assert!(proc_parent(me).is_some());
    }
}
