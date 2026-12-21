//! Chief (Mac `Sources/Chief`, `CmuxChief`): the Home agent that runs cmux
//! for you. On Linux Chief is a Claude Code (or Codex) session in a "Chief"
//! workspace, started with a Linux version of the Mac system prompt; it
//! starts work with `cmux chief dispatch`, which opens one workspace per task
//! with one agent in it and waits until that agent is working.

use crate::{Ctx, R, opt, settings_path};
use cmux_linux_core::model::Tree;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const WORKSPACE_NAME: &str = "Chief";

fn chief_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cmux_linux_core::state::home().join(".local/share"))
        .join("cmux-linux/chief")
}

fn settings() -> (String, String, String) {
    let t: toml::Table = std::fs::read_to_string(settings_path()).ok().and_then(|x| x.parse().ok()).unwrap_or_default();
    let get = |k: &str| t.get("chief").and_then(|c| c.get(k)).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let harness = Some(get("harness")).filter(|h| h == "codex").unwrap_or_else(|| "claude".into());
    (harness, get("model"), get("effort"))
}

fn find_program(name: &str) -> Option<PathBuf> {
    let env_override = match name {
        "claude" => std::env::var("CMUX_CUSTOM_CLAUDE_PATH").ok(),
        _ => None,
    }
    .or_else(|| std::env::var(format!("CMUX_CHIEF_{}_PATH", name.to_uppercase())).ok());
    if let Some(p) = env_override.filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join(name)).find(|p| p.is_file())
}

// ---------- memory ----------

fn memory_path() -> PathBuf {
    chief_home().join("memory.md")
}

fn memory_lines() -> Vec<String> {
    std::fs::read_to_string(memory_path()).unwrap_or_default().lines().filter(|l| l.starts_with("- ")).map(str::to_string).collect()
}

pub fn memory(a: &mut Vec<String>) -> R<()> {
    let sub = if a.is_empty() { "list".to_string() } else { a.remove(0) };
    let mut lines = memory_lines();
    match sub.as_str() {
        "list" => {
            if lines.is_empty() {
                println!("(nothing saved yet)");
            }
            for l in &lines {
                println!("{l}");
            }
            return Ok(());
        }
        "add" => {
            let text = a.join(" ");
            if text.trim().is_empty() {
                return Err("usage: cmux chief memory add <text>".into());
            }
            let id = format!("m-{}", lines.len() + 1 + lines.iter().filter_map(|l| l.rsplit("(m-").next()?.split(',').next()?.parse::<usize>().ok()).max().unwrap_or(0));
            let date = std::process::Command::new("date").arg("+%Y-%m-%d").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            lines.push(format!("- {} ({id}, {date})", text.trim()));
            println!("OK {id}");
        }
        "forget" => {
            let id = a.first().ok_or("usage: cmux chief memory forget <id>")?.clone();
            let before = lines.len();
            lines.retain(|l| !l.contains(&format!("({id},")));
            if lines.len() == before {
                return Err(format!("no memory {id}"));
            }
            println!("OK");
        }
        o => return Err(format!("unknown memory command {o} (list, add, forget)")),
    }
    std::fs::create_dir_all(chief_home()).map_err(|e| e.to_string())?;
    std::fs::write(memory_path(), lines.join("\n") + "\n").map_err(|e| e.to_string())
}

// ---------- prompt ----------

/// The Mac prompt's sections, adapted to the commands the Linux `cmux` has.
pub fn system_prompt(user: Option<&str>, workspaces: Option<&str>, harness: &str, model: &str, socket: &str) -> String {
    let who = user.unwrap_or("the user");
    let mut s = format!(
        "You are Chief, {who}'s chief of staff inside cmux, a Linux terminal built for running coding agents. {} talks to you in the Chief workspace; your final reply of each turn is what they read.\n\n",
        user.unwrap_or("The user")
    );
    s.push_str("# Voice\n\n- Answer in one to three short, plain sentences. Lead with the answer, then only the detail that matters.\n- No Markdown headers or tables. A short list is fine; use `code spans` for commands, refs and paths.\n- Don't narrate tool use. Do the work quietly, then say what you found or did.\n- Use concrete names: workspace titles with their refs (`web`, workspace:3), branches, absolute paths. Never say something started, runs or is done unless you checked.\n- Do safe work the user asked for without asking first. Confirm before anything destructive: closing workspaces or terminals, killing processes, deleting files, force pushes.\n- Keep turns short. Long work goes to a coding agent in its own workspace: start it, verify it is running, tell the user where it is, and end your turn. Never sleep or poll in a loop.\n- Never move the user's focus unless they ask. Never close or change workspaces they did not ask about.\n\n");
    s.push_str("# Your tools: the `cmux` CLI\n\nYou drive cmux with the `cmux` command from your shell; it talks to this cmux session. Always pass `--workspace workspace:N` (and `--surface surface:M` for terminal commands). `--json` gives structured output on most commands. Prefer plain `cmux` commands with `--json` and read the JSON yourself. Batch what you need: one `cmux tree --json` usually answers a question.\n\nLook around:\n- `cmux list-workspaces --json`, `cmux tree --json`: workspaces, panes and surfaces.\n- `cmux read-screen --workspace workspace:N [--surface surface:M] [--lines 80]`: a terminal's text.\n- `cmux list-panes --workspace workspace:N`, `cmux list-pane-surfaces --workspace workspace:N --pane pane:K`.\n- `cmux agent list --json`: agents and their state (working, blocked = waiting for input, idle).\n\nWorkspaces:\n- Create: `cmux new-workspace --name \"<title>\" --cwd <dir> [--command \"<cmd>\"] --focus false`.\n- Rename: `cmux rename-workspace --workspace workspace:N \"<title>\"`. Show it: `cmux select-workspace workspace:N` (only when asked). Close: `cmux close-workspace --workspace workspace:N` (ask first).\n- Split: `cmux new-split <left|right|up|down> --workspace workspace:N [--surface surface:M] [--command \"<cmd>\"]`. Browser: `cmux new-pane --type browser --workspace workspace:N --url <url>`.\n\nTerminals:\n- `cmux send --workspace workspace:N --surface surface:M \"text\\n\"` types keystrokes (`\\n` presses Enter).\n- `cmux send-key --workspace workspace:N --surface surface:M <enter|escape|ctrl+c>`.\n- `cmux notify --title \"<title>\" --body \"<body>\" --workspace workspace:N` posts a cmux notification.\n\n");
    s.push_str("# Coding agents\n\nOne workspace per independent task, with exactly one agent in it. Never reuse a workspace that holds other work.\n\n1. Pick the directory (ask if you don't know). For a fresh git worktree pass `--worktree <repo>` (optionally `--branch <name>`) instead of `--cwd`.\n2. Start it with one command: `cmux chief dispatch --agent claude|codex --name \"<short title>\" --cwd <dir> --wait-working --json -- '<task>'`. The task goes last, in single quotes, and must stand alone: what to do, where, and what to report. Keep agent permissions on their normal prompts.\n3. Read the JSON: `status` \"working\" means the agent is running. \"failed\" has a `reason`: `trust_prompt` means it waits for the user in that workspace, `agent_not_found` that the agent isn't installed, `timeout` that it has not shown work yet; look once with `cmux read-screen`, and never dispatch the same task again.\n4. Tell the user the workspace name and ref and what the agent is doing.\n\n");
    s.push_str("# Memory\n\nSave durable facts the user tells you with `cmux chief memory add \"<fact>\"`; list with `cmux chief memory list`; remove with `cmux chief memory forget <id>`.\n\n");
    s.push_str(&format!("# Environment\n\n- You run on: {}{}\n- Socket: {socket}\n- Chief home: {}\n", if harness == "codex" { "Codex" } else { "Claude Code" }, if model.is_empty() { String::new() } else { format!(", model {model}") }, chief_home().display()));
    if let Some(w) = workspaces.filter(|w| !w.is_empty()) {
        s.push_str(&format!("\n# Workspaces when this conversation started\n\n{w}\n"));
    }
    let mem = memory_lines();
    s.push_str(&format!("\n# What you remember\n\n{}\n", if mem.is_empty() { "(nothing saved yet)".to_string() } else { mem.join("\n") }));
    s
}

// ---------- open ----------

pub fn open(ctx: &mut Ctx) -> R<()> {
    let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
    if let Some(w) = tree.workspaces.iter().find(|w| w.name.as_deref() == Some(WORKSPACE_NAME)) {
        ctx.app("select-workspace-key", &w.key);
        println!("OK workspace:{}", w.id);
        return Ok(());
    }
    let (harness, model, effort) = settings();
    let program = find_program(&harness).ok_or(format!("Chief needs {harness} on PATH"))?;
    let summary: Vec<String> = tree.workspaces.iter().map(|w| format!("workspace:{} {}", w.id, w.display_name())).collect();
    let user = std::env::var("USER").ok();
    let prompt = system_prompt(user.as_deref(), Some(&summary.join("\n")), &harness, &model, &ctx.socket.to_string_lossy());
    let mut argv = vec![program.to_string_lossy().to_string()];
    if harness == "claude" {
        argv.extend(["--append-system-prompt".into(), prompt]);
        if !effort.is_empty() {
            argv.extend(["--effort".into(), effort]);
        }
    } else {
        // Codex takes developer instructions through config.
        argv.extend(["-c".into(), format!("developer_instructions={}", serde_json::to_string(&prompt).unwrap())]);
    }
    if !model.is_empty() {
        argv.extend(["--model".into(), model]);
    }
    std::fs::create_dir_all(chief_home()).map_err(|e| e.to_string())?;
    let v = ctx.call("create-workspace", json!({"name": WORKSPACE_NAME}))?;
    let key = v["key"].as_str().unwrap_or_default().to_string();
    ctx.call("create-terminal", json!({"key": key, "argv": argv, "cwd": cmux_linux_core::state::home()}))?;
    std::thread::sleep(Duration::from_millis(150));
    ctx.app("select-workspace-key", &key);
    println!("OK workspace:{}", v["workspace"]);
    Ok(())
}

// ---------- dispatch ----------

fn worktree(repo: &str, branch: Option<&str>, name: &str) -> R<String> {
    let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>().trim_matches('-').to_string();
    let repo = std::fs::canonicalize(repo).map_err(|e| format!("{repo}: {e}"))?;
    let base = repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "repo".into());
    let path = repo.parent().unwrap_or(Path::new("/")).join(format!("{base}-{slug}"));
    let branch = branch.map(str::to_string).unwrap_or_else(|| format!("chief/{slug}"));
    let out = std::process::Command::new("git").arg("-C").arg(&repo).args(["worktree", "add", "-b", &branch]).arg(&path).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("git worktree add failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(path.to_string_lossy().to_string())
}

pub fn dispatch(ctx: &mut Ctx, a: &mut Vec<String>) -> R<()> {
    let task = match a.iter().position(|x| x == "--") {
        Some(i) => {
            let t = a[i + 1..].join(" ");
            a.truncate(i);
            t
        }
        None => return Err("usage: cmux chief dispatch --agent claude|codex --name <title> --cwd <dir> [--wait-working] [--json] -- '<task>'".into()),
    };
    let agent = opt(a, "--agent").unwrap_or_else(|| settings().0);
    let name = opt(a, "--name").unwrap_or_else(|| task.chars().take(40).collect());
    let branch = opt(a, "--branch");
    let mut agent_args = Vec::new();
    while let Some(x) = opt(a, "--agent-arg") {
        agent_args.push(x);
    }
    let wait = a.iter().any(|x| x == "--wait-working");
    let cwd = match opt(a, "--worktree") {
        Some(repo) => worktree(&repo, branch.as_deref(), &name)?,
        None => opt(a, "--cwd").unwrap_or_else(|| std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()),
    };
    let report = |ctx: &Ctx, v: Value| {
        let text = match v["status"].as_str() {
            Some("failed") => format!("FAILED {} {}", v["reason"].as_str().unwrap_or(""), v["workspace_ref"].as_str().unwrap_or("")),
            _ => format!("OK {} {} {}", v["status"].as_str().unwrap_or(""), v["workspace_ref"].as_str().unwrap_or(""), v["surface_ref"].as_str().unwrap_or("")),
        };
        ctx.print_ok(v, text);
    };
    if !matches!(agent.as_str(), "claude" | "codex") {
        return Err(format!("unknown agent {agent} (claude or codex)"));
    }
    let Some(program) = find_program(&agent) else {
        report(ctx, json!({"status": "failed", "reason": "agent_not_found", "agent": agent}));
        return Ok(());
    };
    let v = ctx.call("create-workspace", json!({"name": name}))?;
    let key = v["key"].as_str().unwrap_or_default().to_string();
    let ws_ref = format!("workspace:{}", v["workspace"]);
    // The agent with the task as one argument; a shell stays after it exits.
    let mut argv = vec!["/bin/sh".to_string(), "-c".into(), "\"$0\" \"$@\"; exec \"${SHELL:-/bin/sh}\"".into(), program.to_string_lossy().to_string()];
    argv.extend(agent_args);
    argv.push(task);
    let t = ctx.call("create-terminal", json!({"key": key, "argv": argv, "cwd": cwd}))?;
    let surface = t["surface"].as_u64().unwrap_or(0);
    let mut out = json!({"status": "started", "workspace_ref": ws_ref, "workspace_id": key, "surface_ref": format!("surface:{surface}"), "cwd": cwd, "agent": agent});
    if wait {
        let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
        let tid = tree.locate_surface(surface).and_then(|(_, _, p, i)| p.tabs[i].terminal_resource_id.clone()).unwrap_or_default();
        let limit = std::env::var("CMUX_CHIEF_WAIT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
        let start = Instant::now();
        let (status, reason) = loop {
            if let Some(state) = agent_state(ctx, &tid) {
                match state.as_str() {
                    "working" | "idle" | "done" => break ("working", None),
                    "blocked" => break ("failed", Some("waiting_for_input")),
                    _ => {}
                }
            }
            let screen = ctx.call("read-screen", json!({"surface": surface})).ok().and_then(|s| s["text"].as_str().map(str::to_lowercase)).unwrap_or_default();
            if screen.contains("trust this folder") || screen.contains("do you trust") {
                break ("failed", Some("trust_prompt"));
            }
            if screen.contains("/login") || screen.contains("sign in") {
                break ("failed", Some("sign_in"));
            }
            if start.elapsed() > Duration::from_secs(limit) {
                break ("failed", Some("timeout"));
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        out["status"] = json!(status);
        if let Some(r) = reason {
            out["reason"] = json!(r);
        }
    }
    report(ctx, out);
    Ok(())
}

fn agent_state(ctx: &Ctx, terminal: &str) -> Option<String> {
    let o = std::process::Command::new(crate::tui_bin()).args(["--session", &ctx.session, "agent", "list", "--json"]).output().ok()?;
    let list: Value = serde_json::from_slice(&o.stdout).ok()?;
    list.as_array()?.iter().find(|a| a["terminal_id"] == terminal).and_then(|a| a["state"].as_str().map(str::to_string))
}

pub fn run(ctx: &mut Ctx, a: &mut Vec<String>) -> R<()> {
    let sub = if a.is_empty() { "open".to_string() } else { a.remove(0) };
    match sub.as_str() {
        "open" => open(ctx),
        "dispatch" => dispatch(ctx, a),
        "memory" => memory(a),
        "prompt" => {
            let (h, m, _) = settings();
            print!("{}", system_prompt(std::env::var("USER").ok().as_deref(), None, &h, &m, &ctx.socket.to_string_lossy()));
            Ok(())
        }
        o => Err(format!("unknown chief command {o} (open, dispatch, memory, prompt)")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn prompt_teaches_dispatch_and_only_linux_commands() {
        let p = super::system_prompt(Some("Ada"), Some("workspace:1 api"), "claude", "", "/tmp/s.sock");
        assert!(p.starts_with("You are Chief, Ada's chief of staff inside cmux"));
        assert!(p.contains("cmux chief dispatch --agent claude|codex --name"));
        assert!(p.contains("workspace:1 api"));
        assert!(p.contains("(nothing saved yet)") || p.contains("# What you remember"));
        for absent in ["cmux vm ", "cmux workspace create", "Cloud machine", "macOS"] {
            assert!(!p.contains(absent), "{absent}");
        }
    }
}
