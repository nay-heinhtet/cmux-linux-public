//! Agent hibernation (Mac `Sources/AgentHibernation`, docs/agent-hooks.md
//! "Hibernate or wake one agent"). `cmux agent hibernate surface:N` ends an
//! idle, off-screen Claude session and leaves a tiny placeholder terminal in
//! its tab; `cmux agent wake surface:N` (or opening the tab in the app)
//! starts `claude --resume <session>` there, in the same folder. Records live
//! in the shared `hibernated` projection, keyed by the placeholder's surface.

use crate::{Ctx, FRONTEND, R};
use cmux_linux_core::model::Tree;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

const SUBJECT: &str = "hibernated";

fn records(ctx: &mut Ctx) -> R<(u64, Map<String, Value>)> {
    let cur = ctx.call("get-frontend-projection", json!({"frontend": FRONTEND, "scope": "shared", "subject_key": SUBJECT}))?;
    Ok((cur["projection_revision"].as_u64().unwrap_or(0), cur["projection"].as_object().cloned().unwrap_or_default()))
}

/// Read-modify-write of the shared record map (compare-and-swap, retried).
fn update(ctx: &mut Ctx, f: impl Fn(&mut Map<String, Value>)) -> R<()> {
    for attempt in 0..6 {
        let (rev, mut map) = records(ctx)?;
        f(&mut map);
        let mut req = json!({"frontend": FRONTEND, "scope": "shared", "subject_key": SUBJECT, "schema_version": 1,
            "projection": map, "origin": "cmux-cli", "mutation_id": format!("hib-{}-{attempt}-{}", std::process::id(), rev)});
        if rev > 0 {
            req["expected_projection_revision"] = json!(rev);
        }
        if ctx.call("put-frontend-projection", req).is_ok() {
            return Ok(());
        }
    }
    Err("could not save the hibernation record".into())
}

/// The Claude agent running in a terminal: (state, session id).
fn claude_agent(ctx: &Ctx, terminal: &str) -> Option<(String, String)> {
    let out = std::process::Command::new(crate::tui_bin())
        .args(["--session", &ctx.session, "agent", "list", "--json"])
        .output()
        .ok()?;
    let list: Value = serde_json::from_slice(&out.stdout).ok()?;
    list.as_array()?.iter().find_map(|a| {
        (a["terminal_id"] == terminal && a["extra"]["agent"] == "claude").then(|| {
            (a["state"].as_str().unwrap_or("").to_string(), a["extra"]["agent_session_id"].as_str().unwrap_or("").to_string())
        })
    })
}

/// Workspaces shown in any window of this session's app.
fn visible_workspaces(session: &str) -> Vec<String> {
    let f = cmux_linux_core::state::WindowsFile::load_from(&cmux_linux_core::state::WindowsFile::path());
    f.sessions.get(session).map(|ws| ws.iter().filter_map(|w| w.selected.clone()).collect()).unwrap_or_default()
}

/// The program the agent was started as: the first process under the
/// terminal whose command names claude (a script runs as `sh <path>`).
fn agent_program(root: u32) -> Option<String> {
    let mut queue = vec![root];
    while let Some(pid) = queue.pop() {
        let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let argv: Vec<String> = cmd.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        let named = |a: &String| std::path::Path::new(a).file_name().is_some_and(|n| n.to_string_lossy().contains("claude"));
        let pick = argv.iter().take(2).find(|a| named(a) && !a.starts_with('-'));
        if let Some(p) = pick
            && pid != root
        {
            return Some(p.clone());
        }
        let kids = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
        queue.extend(kids.split_whitespace().filter_map(|k| k.parse::<u32>().ok()));
    }
    None
}

fn surface_arg(a: &[String]) -> R<u64> {
    let s = a.iter().find(|x| !x.starts_with("--")).ok_or("usage: cmux agent hibernate|wake surface:N")?;
    s.trim_start_matches("surface:").parse().map_err(|_| format!("not a surface: {s}"))
}

fn placeholder_argv(sid: &str) -> Vec<String> {
    let text = format!(
        "\\033[2m── Claude session hibernated ──\\033[0m\\r\\n\\r\\nSession {sid} was stopped to free memory.\\r\\nIt resumes when you open this tab, or run: cmux agent wake <this surface>\\r\\n"
    );
    // A shell sleeping on a pipe: a few hundred KB instead of an agent.
    vec!["/bin/sh".into(), "-c".into(), format!("printf '{text}'; exec sleep 2147483647")]
}

pub fn hibernate(ctx: &mut Ctx, a: &[String]) -> R<()> {
    let force = a.iter().any(|x| x == "--force");
    let surface = surface_arg(a)?;
    let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
    let (ws, _, pane, idx) = tree.locate_surface(surface).ok_or(format!("surface not found: surface:{surface}"))?;
    let tab = &pane.tabs[idx];
    let terminal = tab.terminal_resource_id.clone().ok_or("not a terminal")?;
    let (state, sid) = claude_agent(ctx, &terminal).ok_or("no Claude session is reported in that terminal (agent hooks installed?)")?;
    if sid.is_empty() {
        return Err("the Claude session has no session id yet".into());
    }
    if state != "idle" {
        return Err(format!("the agent is {state}, not idle"));
    }
    if !force && visible_workspaces(&ctx.session).contains(&ws.key) {
        return Err("the agent is on screen; switch to another workspace first (or pass --force)".into());
    }
    let info = ctx.call("process-info", json!({"surface": surface}))?;
    let cwd = info["foreground_cwd"].as_str().or(info["cwd"].as_str()).unwrap_or("").to_string();
    let (pane_id, ws_key, name, old_tid) = (pane.id, ws.key.clone(), tab.name.clone(), tab.terminal_id.clone());
    let program = info["pid"]
        .as_u64()
        .and_then(|p| agent_program(p as u32))
        .or_else(|| std::env::var("CMUX_CUSTOM_CLAUDE_PATH").ok().filter(|p| !p.is_empty()))
        .unwrap_or_else(|| "claude".into());
    // Placeholder first so the pane survives, then end the agent's terminal
    // (its process group gets SIGHUP).
    let v = ctx.call("run", json!({"pane": pane_id, "argv": placeholder_argv(&sid), "cwd": cwd}))?;
    let placeholder = v["surface"].as_u64().ok_or("placeholder did not start")?;
    let label = name.clone().unwrap_or_else(|| "Claude (hibernated)".into());
    let _ = ctx.call("rename-surface", json!({"surface": placeholder, "name": format!("💤 {label}")}));
    let _ = ctx.call("move-tab", json!({"surface": placeholder, "pane": pane_id, "index": idx}));
    ctx.call("close-surface", json!({"surface": surface}))?;
    if let Some(t) = old_tid {
        let _ = ctx.call("close-terminal", json!({"terminal_id": t}));
    }
    let rec = json!({"agent": "claude", "session_id": sid, "cwd": cwd, "workspace": ws_key, "name": name, "program": program,
        "hibernated_at_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)});
    update(ctx, |m| {
        m.insert(placeholder.to_string(), rec.clone());
    })?;
    ctx.print_ok(json!({"ok": true, "surface_ref": format!("surface:{placeholder}"), "session_id": sid}), format!("OK hibernated session {sid} surface:{placeholder}"));
    Ok(())
}

pub fn wake(ctx: &mut Ctx, a: &[String]) -> R<()> {
    let surface = surface_arg(a)?;
    let verify = !a.iter().any(|x| x == "--no-verify");
    let (_, map) = records(ctx)?;
    let rec = map.get(&surface.to_string()).cloned().ok_or(format!("surface:{surface} is not hibernated"))?;
    // Claim the record first so two wakes never start two agents.
    update(ctx, |m| {
        m.remove(&surface.to_string());
    })?;
    let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
    let (_, _, pane, idx) = tree.locate_surface(surface).ok_or("placeholder tab not found")?;
    let (pane_id, ph_tid) = (pane.id, pane.tabs[idx].terminal_id.clone());
    let sid = rec["session_id"].as_str().unwrap_or_default().to_string();
    let program = rec["program"].as_str().unwrap_or("claude").to_string();
    let cwd = rec["cwd"].as_str().unwrap_or("").to_string();
    // The native resume command, then a shell, like a terminal the user typed it in.
    let argv = json!(["/bin/sh", "-c", "\"$0\" --resume \"$1\"; exec \"${SHELL:-/bin/sh}\"", program, sid]);
    let mut req = json!({"pane": pane_id, "argv": argv});
    if !cwd.is_empty() {
        req["cwd"] = json!(cwd);
    }
    let v = ctx.call("run", req)?;
    let new = v["surface"].as_u64().ok_or("resume did not start")?;
    if let Some(n) = rec["name"].as_str() {
        let _ = ctx.call("rename-surface", json!({"surface": new, "name": n}));
    }
    let _ = ctx.call("move-tab", json!({"surface": new, "pane": pane_id, "index": idx}));
    let _ = ctx.call("close-surface", json!({"surface": surface}));
    if let Some(t) = ph_tid {
        let _ = ctx.call("close-terminal", json!({"terminal_id": t}));
    }
    if !verify {
        println!("OK surface:{new}");
        return Ok(());
    }
    // Mac AgentWakeVerification: the wake counts once the agent's hooks
    // report this session in the new terminal, within 90 s.
    let tree = Tree::from_value(&ctx.tree()?).map_err(|e| e.to_string())?;
    let tid = tree.locate_surface(new).and_then(|(_, _, p, i)| p.tabs[i].terminal_resource_id.clone()).unwrap_or_default();
    let limit = std::env::var("CMUX_WAKE_TIMEOUT_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(90);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(limit) {
        if claude_agent(ctx, &tid).is_some_and(|(_, s)| s == sid) {
            ctx.print_ok(json!({"ok": true, "surface_ref": format!("surface:{new}"), "session_id": sid, "resumed": true}), format!("OK resumed session {sid} surface:{new}"));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    let _ = ctx.call("notify", json!({"surface": new, "title": "Agent didn't resume", "body": format!("claude --resume {sid} did not report back")}));
    Err(format!("the agent did not report back within {limit}s (surface:{new}); run: {program} --resume {sid}"))
}

/// The surfaces currently hibernated (for the app's auto-wake).
pub fn list(ctx: &mut Ctx) -> R<()> {
    let (_, map) = records(ctx)?;
    if ctx.json {
        println!("{}", serde_json::to_string_pretty(&map).unwrap());
    } else {
        for (k, v) in map {
            println!("surface:{k}  {}  {}", v["session_id"].as_str().unwrap_or(""), v["cwd"].as_str().unwrap_or(""));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn surface_args() {
        assert_eq!(super::surface_arg(&["surface:12".into()]).unwrap(), 12);
        assert_eq!(super::surface_arg(&["--force".into(), "7".into()]).unwrap(), 7);
        assert!(super::surface_arg(&["x".into()]).is_err());
    }
}
