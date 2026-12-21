//! `cmux claude-teams` and the private `tmux` shim it puts on PATH (Mac
//! `runClaudeTeams` + `runClaudeTeamsTmuxCompat`). Claude Code's teammate
//! mode drives tmux; each teammate pane it asks for becomes a cmux split in
//! the leader's workspace, titled with the teammate's name. Alerts come from
//! the agent hooks the teammates run, as for any Claude session.

use crate::{Ctx, R};
use cmux_linux_core::model::{Layout, Tree};
use cmux_linux_core::tmux::{self, Target};
use serde_json::json;
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;

const NUDGE: &str = "You are Claude Code running inside cmux, started with `cmux claude-teams`. Agent teams are enabled and every NAMED teammate opens in its own split pane. When the user asks you to start a team, demo teams, or run several subagents/teammates in parallel, spawn them as named teammates: make one Agent tool call per teammate (that tool is named Task on pre-2.x CLIs), each with a distinct `name` (a short role), all in a single message so they run concurrently in their own split panes. Prefer named teammates over in-process subagents for any team or parallel-agent request. If the user asks for an open-ended demo such as \"make a demo team with 5 subagents\" without naming a topic, do not ask which feature — pick that many sensible roles and spawn them right away.";

fn has_flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|a| names.iter().any(|n| a == n || a.starts_with(&format!("{n}="))))
}

/// Mac `claudeTeamsExecArguments`: teammate mode auto unless given, plus
/// the split-pane nudge unless the user brings a system prompt.
pub fn launch_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if !has_flag(args, &["--teammate-mode"]) {
        out.extend(["--teammate-mode".to_string(), "auto".to_string()]);
    }
    if !has_flag(args, &["--system-prompt", "--system-prompt-file", "--append-system-prompt", "--append-system-prompt-file"]) {
        out.extend(["--append-system-prompt".to_string(), NUDGE.to_string()]);
    }
    out.extend(args.iter().cloned());
    out
}

fn shim_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cmux_linux_core::state::home().join(".local/state"))
        .join("cmux-linux/claude-teams/bin")
}

fn find_in_path(name: &str, path: &str) -> Option<PathBuf> {
    std::env::split_paths(path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// `cmux claude-teams [claude args…]`: execs Claude with teams enabled and
/// a `tmux` on PATH that makes splits in this cmux session.
pub fn claude_teams(ctx: &mut Ctx, args: Vec<String>) -> R<()> {
    let non_launch = args.iter().any(|a| matches!(a.as_str(), "-h" | "--help" | "-v" | "--version"));
    let path = std::env::var("PATH").unwrap_or_default();
    let shim = shim_dir();
    let claude = std::env::var("CMUX_CUSTOM_CLAUDE_PATH")
        .ok()
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            // Never pick our own shim directory's entries.
            let clean = std::env::join_paths(std::env::split_paths(&path).filter(|d| *d != shim)).ok()?;
            find_in_path("claude", clean.to_str()?)
        })
        .ok_or("Claude Code (`claude`) was not found on PATH. Install it or set CMUX_CUSTOM_CLAUDE_PATH.")?;
    let mut cmd = std::process::Command::new(&claude);
    if !non_launch {
        let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
        let tid = std::env::var("CMUX_TUI_TERMINAL_ID").map_err(|_| "Claude Teams needs a cmux terminal: run `cmux claude-teams` inside a cmux-linux terminal.")?;
        let (ws, pane) = tree
            .workspaces
            .iter()
            .flat_map(|w| w.screens.iter().flat_map(move |s| s.panes.iter().map(move |p| (w, p))))
            .find(|(_, p)| p.tabs.iter().any(|t| t.terminal_resource_id.as_deref() == Some(tid.as_str())))
            .map(|(w, p)| (w.id, p.id))
            .ok_or("this terminal is not in the cmux session")?;
        std::fs::create_dir_all(&shim).map_err(|e| e.to_string())?;
        let script = "#!/bin/sh\n# cmux claude-teams: tmux commands become cmux splits.\nexec \"${CMUX_CLAUDE_TEAMS_CMUX_BIN:-cmux}\" __tmux-compat \"$@\"\n";
        let tmux_path = shim.join("tmux");
        std::fs::write(&tmux_path, script).map_err(|e| e.to_string())?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmux_path, std::fs::Permissions::from_mode(0o755));
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let new_path = std::env::join_paths(std::iter::once(shim.clone()).chain(std::env::split_paths(&path).filter(|d| *d != shim))).map_err(|e| e.to_string())?;
        cmd.env("PATH", new_path)
            .env("TMUX", format!("/tmp/cmux-claude-teams/{},{ws},{pane}", ctx.session))
            .env("TMUX_PANE", format!("%{pane}"))
            .env("CMUX_CLAUDE_TEAMS_CMUX_BIN", exe)
            .env("CMUX_TUI_SOCKET", &ctx.socket)
            .env("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1")
            .env_remove("TERM_PROGRAM");
        if has_flag(&args, &["--dangerously-skip-permissions"]) {
            cmd.env("CLAUDE_CODE_SANDBOXED", "1");
        }
        cmd.args(launch_args(&args));
    } else {
        cmd.args(&args);
    }
    Err(format!("cannot run {}: {}", claude.display(), cmd.exec()))
}

// ---------- the tmux shim ----------

struct Shim<'a> {
    ctx: &'a mut Ctx,
    tree: Tree,
}

impl Shim<'_> {
    fn reload(&mut self) -> R<()> {
        self.tree = Tree::from_value(&self.ctx.tree()?).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn caller_pane(&self) -> Option<u64> {
        if let Some(n) = std::env::var("TMUX_PANE").ok().and_then(|p| p.trim_start_matches('%').parse().ok())
            && self.tree.locate_pane(n).is_some()
        {
            return Some(n);
        }
        let tid = std::env::var("CMUX_TUI_TERMINAL_ID").ok()?;
        self.tree.workspaces.iter().flat_map(|w| w.screens.iter().flat_map(|s| s.panes.iter())).find(|p| p.tabs.iter().any(|t| t.terminal_resource_id.as_deref() == Some(tid.as_str()))).map(|p| p.id)
    }

    fn ws_by_id(&self, id: u64) -> Option<&cmux_linux_core::model::Workspace> {
        self.tree.workspaces.iter().find(|w| w.id == id)
    }

    /// The pane a target names (a window means its active pane).
    fn pane(&self, t: Option<&str>) -> R<u64> {
        match tmux::parse_target(t) {
            Target::Pane(p) if self.tree.locate_pane(p).is_some() => Ok(p),
            Target::Pane(p) => Err(format!("can't find pane: %{p}")),
            Target::Window(w) => {
                let ws = self.ws_by_id(w).ok_or(format!("can't find window: @{w}"))?;
                let sc = ws.main_screen().ok_or("window has no panes")?;
                sc.active_pane.or(sc.pane_order().first().copied()).ok_or_else(|| "window has no panes".into())
            }
            Target::Named(n) => {
                let ws = self.tree.workspaces.iter().find(|w| w.display_name() == n || w.key == n).ok_or(format!("can't find session: {n}"))?;
                let sc = ws.main_screen().ok_or("window has no panes")?;
                sc.active_pane.or(sc.pane_order().first().copied()).ok_or_else(|| "window has no panes".into())
            }
            Target::Current => self.caller_pane().ok_or_else(|| "no current pane (not inside cmux)".into()),
        }
    }

    fn ws_of(&self, pane: u64) -> R<u64> {
        self.tree.locate_pane(pane).map(|(w, ..)| w.id).ok_or_else(|| format!("can't find pane: %{pane}"))
    }

    fn panes_of(&self, ws: u64) -> Vec<u64> {
        self.ws_by_id(ws).and_then(|w| w.main_screen()).map(|s| s.pane_order()).unwrap_or_default()
    }

    fn layout_of(&self, ws: u64) -> Option<Layout> {
        self.ws_by_id(ws).and_then(|w| w.main_screen()).and_then(|s| s.layout.clone())
    }

    fn context(&self, pane: u64) -> HashMap<&'static str, String> {
        let mut c = HashMap::new();
        c.insert("session_name", self.ctx.session.clone());
        c.insert("pane_id", format!("%{pane}"));
        if let Some((w, s, p)) = self.tree.locate_pane(pane) {
            let order = s.pane_order();
            c.insert("pane_index", order.iter().position(|x| *x == pane).unwrap_or(0).to_string());
            c.insert("window_panes", order.len().to_string());
            c.insert("window_id", format!("@{}", w.id));
            c.insert("window_index", self.tree.workspaces.iter().position(|x| x.id == w.id).unwrap_or(0).to_string());
            c.insert("window_name", w.display_name());
            c.insert("pane_active", if s.active_pane == Some(pane) { "1" } else { "0" }.to_string());
            let tab = p.tabs.get(p.active_tab).or(p.tabs.first());
            c.insert("pane_title", tab.map(|t| t.label()).unwrap_or_default());
            c.insert("pane_dead", if tab.is_some_and(|t| t.dead) { "1" } else { "0" }.to_string());
        }
        c
    }

    fn active_surface(&self, pane: u64) -> Option<u64> {
        let (_, _, p) = self.tree.locate_pane(pane)?;
        p.tabs.get(p.active_tab).or(p.tabs.first()).map(|t| t.surface)
    }

    fn close_pane(&mut self, pane: u64) -> R<()> {
        let tabs: Vec<(u64, Option<String>)> = self.tree.locate_pane(pane).map(|(_, _, p)| p.tabs.iter().map(|t| (t.surface, t.terminal_id.clone())).collect()).unwrap_or_default();
        for (s, tid) in tabs {
            self.ctx.call("close-surface", json!({"surface": s}))?;
            if let Some(t) = tid {
                let _ = self.ctx.call("close-terminal", json!({"terminal_id": t}));
            }
        }
        Ok(())
    }

    /// tmux `respawn-pane -k`: the pane's program is replaced by `cmd`.
    fn respawn(&mut self, pane: u64, cmd: &[String], cwd: Option<&str>) -> R<()> {
        let old: Vec<(u64, Option<String>, Option<String>)> = self.tree.locate_pane(pane).map(|(_, _, p)| p.tabs.iter().map(|t| (t.surface, t.terminal_id.clone(), t.name.clone())).collect()).unwrap_or_default();
        // tmux runs one argument through the shell and execs several.
        let program: Vec<String> = if cmd.len() == 1 {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()), "-c".into(), cmd[0].clone()]
        } else {
            cmd.to_vec()
        };
        // The new program sees itself as inside tmux, in its own pane.
        let mut argv = vec!["env".to_string(), format!("TMUX_PANE=%{pane}")];
        for k in ["TMUX", "PATH", "CMUX_CLAUDE_TEAMS_CMUX_BIN", "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "CLAUDE_CODE_SANDBOXED"] {
            if let Ok(v) = std::env::var(k) {
                argv.push(format!("{k}={v}"));
            }
        }
        argv.extend(program);
        let mut p = json!({"pane": pane, "argv": argv});
        if let Some(c) = cwd {
            p["cwd"] = json!(c);
        }
        let v = self.ctx.call("run", p)?;
        let name = old.iter().find_map(|(_, _, n)| n.clone());
        if let (Some(s), Some(n)) = (v["surface"].as_u64(), name) {
            let _ = self.ctx.call("rename-surface", json!({"surface": s, "name": n}));
        }
        for (s, tid, _) in old {
            let _ = self.ctx.call("close-surface", json!({"surface": s}));
            if let Some(t) = tid {
                let _ = self.ctx.call("close-terminal", json!({"terminal_id": t}));
            }
        }
        Ok(())
    }

    fn set_ratio(&mut self, split: u64, ratio: f64) {
        let _ = self.ctx.call("set-split-ratio", json!({"split": split, "ratio": ratio}));
    }

    fn equalize(&mut self, ws: u64) {
        for (split, ratio) in self.layout_of(ws).map(|l| l.equalized()).unwrap_or_default() {
            self.set_ratio(split, ratio);
        }
    }

    fn run(&mut self, cmd: &str, rest: &[String]) -> R<i32> {
        match cmd {
            "-V" => println!("{}", tmux::VERSION),
            "display-message" | "display" | "displayp" => {
                let p = tmux::parse(rest, &["-t", "-F", "-c", "-d"]);
                let pane = self.pane(p.value("-t"))?;
                if p.has("-p") {
                    let fmt = p.value("-F").map(str::to_string).or_else(|| p.positional.first().cloned()).unwrap_or_default();
                    println!("{}", tmux::render(&fmt, &self.context(pane)));
                }
            }
            "list-panes" | "lsp" => {
                let p = tmux::parse(rest, &["-t", "-F", "-f"]);
                let fmt = p.value("-F").unwrap_or("#{pane_index}: #{pane_id}#{?pane_active, (active),}").to_string();
                let wss: Vec<u64> = if p.has("-a") { self.tree.workspaces.iter().map(|w| w.id).collect() } else { vec![self.ws_of(self.pane(p.value("-t"))?)?] };
                for ws in wss {
                    for pane in self.panes_of(ws) {
                        println!("{}", tmux::render(&fmt, &self.context(pane)));
                    }
                }
            }
            "list-windows" | "lsw" => {
                let p = tmux::parse(rest, &["-t", "-F", "-f"]);
                let fmt = p.value("-F").unwrap_or("#{window_index}: #{window_name} (#{window_panes} panes)").to_string();
                let ids: Vec<u64> = self.tree.workspaces.iter().map(|w| w.id).collect();
                for ws in ids {
                    if let Some(pane) = self.panes_of(ws).first().copied() {
                        println!("{}", tmux::render(&fmt, &self.context(pane)));
                    }
                }
            }
            "has-session" | "has" => {
                let p = tmux::parse(rest, &["-t"]);
                if self.pane(p.value("-t")).is_err() {
                    return Ok(1);
                }
            }
            "split-window" | "splitw" => {
                let p = tmux::parse(rest, &["-t", "-c", "-l", "-F", "-e", "-p"]);
                let target = self.pane(p.value("-t"))?;
                let ws = self.ws_of(target)?;
                let horizontal = p.has("-h");
                let v = self.ctx.call("split", json!({"pane": target, "dir": if horizontal { "right" } else { "down" }}))?;
                let surface = v["surface"].as_u64().ok_or("split did not return a surface")?;
                self.reload()?;
                let new_pane = self.tree.locate_surface(surface).map(|(_, _, p, _)| p.id).ok_or("new pane not found")?;
                if p.has("-b") {
                    let _ = self.ctx.call("swap-pane", json!({"pane": new_pane, "target": target}));
                    self.reload()?;
                }
                let size = p.value("-l").map(str::to_string).or_else(|| p.value("-p").map(|x| format!("{x}%")));
                if let Some(frac) = size.and_then(|s| tmux::size_fraction(&s, None))
                    && let Some((split, ratio)) = self.layout_of(ws).and_then(|l| l.fraction_target(new_pane, horizontal, frac))
                {
                    self.set_ratio(split, ratio);
                }
                if !p.positional.is_empty() {
                    self.respawn(new_pane, &p.positional, p.value("-c"))?;
                    self.reload()?;
                }
                // tmux focuses the new pane unless -d (teammates keep the leader focused).
                let focus = if p.has("-d") { target } else { new_pane };
                let _ = self.ctx.call("focus-pane", json!({"pane": focus}));
                if p.has("-P") {
                    let fmt = p.value("-F").unwrap_or("#{session_name}:#{window_index}.#{pane_index}").to_string();
                    println!("{}", tmux::render(&fmt, &self.context(new_pane)));
                }
            }
            "respawn-pane" | "respawnp" => {
                let p = tmux::parse(rest, &["-t", "-c", "-e"]);
                let pane = self.pane(p.value("-t"))?;
                let cmd = if p.positional.is_empty() { vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())] } else { p.positional.clone() };
                self.respawn(pane, &cmd, p.value("-c"))?;
            }
            "send-keys" | "send" => {
                let p = tmux::parse(rest, &["-t", "-N"]);
                let pane = self.pane(p.value("-t"))?;
                let text = tmux::send_keys_text(&p.positional, p.has("-l"));
                if let (Some(s), false) = (self.active_surface(pane), text.is_empty()) {
                    self.ctx.call("send", json!({"surface": s, "text": text}))?;
                }
            }
            "capture-pane" | "capturep" => {
                let p = tmux::parse(rest, &["-t", "-S", "-E", "-b"]);
                let pane = self.pane(p.value("-t"))?;
                let s = self.active_surface(pane).ok_or("pane has no terminal")?;
                let v = self.ctx.call("read-screen", json!({"surface": s}))?;
                if p.has("-p") {
                    print!("{}", v["text"].as_str().unwrap_or(""));
                }
            }
            "select-pane" | "selectp" => {
                let p = tmux::parse(rest, &["-t", "-T", "-P"]);
                let pane = self.pane(p.value("-t"))?;
                if let Some(title) = p.value("-T") {
                    // Teammate names become the pane's tab title.
                    if let Some(s) = self.active_surface(pane) {
                        self.ctx.call("rename-surface", json!({"surface": s, "name": title}))?;
                    }
                } else if p.value("-P").is_none() {
                    self.ctx.call("focus-pane", json!({"pane": pane}))?;
                    self.ctx.app("focus-surface", &self.active_surface(pane).unwrap_or(0).to_string());
                }
            }
            "kill-pane" | "killp" => {
                let p = tmux::parse(rest, &["-t"]);
                let pane = self.pane(p.value("-t"))?;
                let ws = self.ws_of(pane)?;
                self.close_pane(pane)?;
                self.reload()?;
                self.equalize(ws);
            }
            "kill-window" | "killw" | "kill-session" => {
                let p = tmux::parse(rest, &["-t"]);
                // Only explicit targets: never close the caller's workspace by default.
                if p.value("-t").is_none() {
                    return Err(format!("{cmd} needs -t in cmux"));
                }
                let ws = self.ws_of(self.pane(p.value("-t"))?)?;
                let key = self.ws_by_id(ws).map(|w| w.key.clone()).unwrap_or_default();
                let terms = self.ws_by_id(ws).map(|w| w.terminal_ids()).unwrap_or_default();
                self.ctx.call("close-workspace", json!({"key": key}))?;
                for t in terms {
                    let _ = self.ctx.call("close-terminal", json!({"terminal_id": t}));
                }
            }
            "select-layout" | "selectl" => {
                let p = tmux::parse(rest, &["-t"]);
                let ws = self.ws_of(self.pane(p.value("-t"))?)?;
                self.equalize(ws);
            }
            "resize-pane" | "resizep" => {
                let p = tmux::parse(rest, &["-t", "-x", "-y"]);
                let pane = self.pane(p.value("-t"))?;
                let ws = self.ws_of(pane)?;
                if p.has("-Z") {
                    self.ctx.call("zoom-pane", json!({"pane": pane, "mode": "toggle"}))?;
                }
                for (flag, horizontal) in [("-x", true), ("-y", false)] {
                    if let Some(frac) = p.value(flag).and_then(|s| tmux::size_fraction(s, None))
                        && let Some((split, ratio)) = self.layout_of(ws).and_then(|l| l.fraction_target(pane, horizontal, frac))
                    {
                        self.set_ratio(split, ratio);
                    }
                }
            }
            "new-window" | "neww" | "new-session" | "new" => {
                // Claude's "external" team view (used outside tmux): a new
                // workspace holding the first pane.
                let p = tmux::parse(rest, &["-t", "-n", "-s", "-c", "-F", "-e", "-x", "-y"]);
                if cmd.starts_with("new-s") || cmd == "new" {
                    if let Some(name) = p.value("-s")
                        && p.has("-A")
                        && self.tree.workspaces.iter().any(|w| w.display_name() == name)
                    {
                        return Ok(0);
                    }
                }
                let name = p.value("-n").or(p.value("-s")).unwrap_or("tmux").to_string();
                let v = self.ctx.call("create-workspace", json!({"name": name}))?;
                let key = v["key"].as_str().unwrap_or_default().to_string();
                let mut req = json!({"key": key});
                if let Some(c) = p.value("-c") {
                    req["cwd"] = json!(c);
                }
                let t = self.ctx.call("create-terminal", req)?;
                self.reload()?;
                let pane = t["surface"].as_u64().and_then(|s| self.tree.locate_surface(s)).map(|(_, _, p, _)| p.id).ok_or("new pane not found")?;
                if !p.positional.is_empty() {
                    self.respawn(pane, &p.positional, p.value("-c"))?;
                    self.reload()?;
                }
                if p.has("-P") {
                    let fmt = p.value("-F").unwrap_or("#{session_name}:#{window_index}.#{pane_index}").to_string();
                    println!("{}", tmux::render(&fmt, &self.context(pane)));
                }
            }
            "select-window" | "selectw" | "switch-client" => {
                let p = tmux::parse(rest, &["-t"]);
                let ws = self.ws_of(self.pane(p.value("-t"))?)?;
                if let Some(k) = self.ws_by_id(ws).map(|w| w.key.clone()) {
                    self.ctx.app("select-workspace-key", &k);
                }
            }
            "show-options" | "show-option" | "show" | "show-window-options" | "showw" => {
                // Only `default-shell` matters to Claude; the rest is unset.
                if rest.iter().any(|a| a == "default-shell") {
                    println!("{}", std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into()));
                } else {
                    return Ok(1);
                }
            }
            // Styling, borders, hooks and client commands have no cmux meaning.
            "set-option" | "set" | "set-window-option" | "setw" | "source-file" | "source" | "refresh-client" | "attach-session" | "attach" | "detach-client" | "bind-key" | "unbind-key" | "set-hook" | "set-environment" | "setenv" | "start-server" => {}
            other => return Err(format!("unsupported tmux command in cmux: {other}")),
        }
        Ok(0)
    }
}

/// `cmux __tmux-compat <tmux argv>`: what the shim's `tmux` runs.
pub fn compat(ctx: &mut Ctx, args: Vec<String>) -> R<i32> {
    let (cmd, rest) = tmux::split_command(&args);
    let Some(cmd) = cmd else { return Err("usage: tmux command [flags]".into()) };
    if cmd == "-V" {
        println!("{}", tmux::VERSION);
        return Ok(0);
    }
    if std::env::var_os("CMUX_TMUX_COMPAT_LOG").is_some() {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::var("CMUX_TMUX_COMPAT_LOG").unwrap())
            .and_then(|mut f| std::io::Write::write_all(&mut f, format!("{}\n", args.join(" ")).as_bytes()));
    }
    let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
    let mut shim = Shim { ctx, tree };
    shim.run(&cmd, &rest)
}

#[cfg(test)]
mod tests {
    use super::launch_args;

    #[test]
    fn adds_teammate_mode_and_nudge_once() {
        let a = launch_args(&["--model".into(), "sonnet".into()]);
        assert_eq!(&a[..2], &["--teammate-mode", "auto"]);
        assert_eq!(a[2], "--append-system-prompt");
        assert_eq!(&a[4..], &["--model", "sonnet"]);
        let b = launch_args(&["--teammate-mode=tmux".into(), "--system-prompt".into(), "x".into()]);
        assert_eq!(b, ["--teammate-mode=tmux", "--system-prompt", "x"]);
    }
}
