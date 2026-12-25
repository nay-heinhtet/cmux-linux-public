//! `cmux` for Linux: the Mac app's CLI surface, against the cmux-tui server
//! that cmux-linux is a client of.
//!
//! Mac commands (`new-workspace`, `new-split`, `send`, `send-key`,
//! `read-screen`, `notify`, `list-panes`, `browser …`, …) are translated into
//! server requests with the Mac output conventions (`OK surface:N
//! workspace:N`, `* ` for the selected row, `--json`). Commands that change
//! what the GUI shows (select a workspace, focus a pane, flash) are also sent
//! to the running app over D-Bus. Anything else is passed to `cmux-tui`
//! unchanged, so its resource commands (`workspace create`, `pane split`, …)
//! work as `cmux workspace create`, etc.

mod canvas;
mod chief;
mod hibernate;
mod tmux;

use cmux::raw::{Client, ClientConfig, default_socket_path};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

const FRONTEND: &str = "cmux-linux";

struct Ctx {
    session: String,
    socket: PathBuf,
    json: bool,
    client: Option<Client>,
}

type R<T> = Result<T, String>;

fn main() -> ExitCode {
    let mut args: VecDeque<String> = std::env::args().skip(1).collect();
    let mut session = std::env::var("CMUX_LINUX_SESSION").unwrap_or_else(|_| "main".into());
    let mut socket: Option<PathBuf> = std::env::var_os("CMUX_SOCKET_PATH")
        .or_else(|| std::env::var_os("CMUX_TUI_SOCKET"))
        .map(PathBuf::from);
    let mut json = false;
    let mut rest = Vec::new();
    let mut explicit_session = false;
    // The tmux shim and Claude Teams pass their arguments through untouched.
    let raw_tail = matches!(args.front().map(String::as_str), Some("__tmux-compat" | "claude-teams"));
    while let Some(a) = args.pop_front() {
        if raw_tail {
            rest.push(a);
            rest.extend(args.drain(..));
            break;
        }
        match a.as_str() {
            "--json" => json = true,
            "--session" => {
                session = args.pop_front().unwrap_or_default();
                explicit_session = true;
            }
            "--socket" => socket = args.pop_front().map(PathBuf::from),
            "--id-format" | "--password" => {
                args.pop_front();
            }
            _ => rest.push(a),
        }
    }
    if explicit_session {
        socket = None;
    }
    // A terminal's own socket names its session.
    if let Some(s) = &socket
        && !explicit_session
        && let Some(name) = s.file_stem().and_then(|n| n.to_str())
    {
        session = name.to_string();
    }
    let socket = socket.unwrap_or_else(|| default_socket_path(&session));
    let mut ctx = Ctx { session, socket, json, client: None };
    if rest.first().map(String::as_str) == Some("__tmux-compat") {
        rest.remove(0);
        return match tmux::compat(&mut ctx, rest) {
            Ok(code) => ExitCode::from(code as u8),
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    match run(&mut ctx, rest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------- plumbing ----------

impl Ctx {
    fn call(&mut self, cmd: &str, params: Value) -> R<Value> {
        if self.client.is_none() {
            let cfg = ClientConfig::from_socket_path(&self.socket);
            let mut c = Client::connect(cfg).map_err(|e| format!("cannot connect to {}: {e}", self.socket.display()))?;
            c.identify_server().map_err(|e| e.to_string())?;
            self.client = Some(c);
        }
        let mut m = match params {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        m.insert("cmd".into(), json!(cmd));
        let v = self.client.as_mut().unwrap().request_raw(m).map_err(|e| e.to_string())?;
        if v.get("ok") == Some(&Value::Bool(false)) {
            return Err(v.get("error").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| v.to_string()));
        }
        Ok(v.get("data").cloned().unwrap_or(v))
    }

    fn tree(&mut self) -> R<Value> {
        let mut tree = self.call("list-workspaces", Value::Null)?;
        // The app's Dock shells live in a workspace of their own, hidden here too.
        if let Some(list) = tree["workspaces"].as_array_mut() {
            list.retain(|w| w["name"] != cmux_linux_core::model::DOCK_WORKSPACE);
        }
        Ok(tree)
    }

    /// Asks the running GUI to do something (GApplication action over D-Bus).
    fn app(&self, action: &str, arg: &str) -> bool {
        let id = if self.session == "main" {
            "com.cmuxterm.CmuxLinux".to_string()
        } else {
            format!("com.cmuxterm.CmuxLinux.s_{}", self.session.replace('-', "_"))
        };
        let path = format!("/{}", id.replace('.', "/"));
        let param = format!("[<'{}'>]", arg.replace('\'', "\\'"));
        Command::new("gdbus")
            .args(["call", "--session", "--dest", &id, "--object-path", &path, "--method", "org.freedesktop.Application.ActivateAction", "test-action", &format!("[<'{action} {}'>]", arg.replace('\'', "\\'")), "{}"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
            && !param.is_empty()
    }

    fn print_ok(&self, payload: Value, text: String) {
        if self.json {
            println!("{}", serde_json::to_string_pretty(&payload).unwrap());
        } else {
            println!("{text}");
        }
    }
}

/// Pulls `--name value` (or `--name=value`) out of args.
fn opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        return if i < args.len() { Some(args.remove(i)) } else { None };
    }
    let prefix = format!("{name}=");
    let i = args.iter().position(|a| a.starts_with(&prefix))?;
    Some(args.remove(i)[prefix.len()..].to_string())
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|a| a == name) {
        Some(i) => {
            args.remove(i);
            true
        }
        None => false,
    }
}

fn tabs(ws: &Value) -> Vec<(Value, Value, Value)> {
    let mut out = Vec::new();
    for sc in ws["screens"].as_array().into_iter().flatten() {
        for p in sc["panes"].as_array().into_iter().flatten() {
            for t in p["tabs"].as_array().into_iter().flatten() {
                out.push((sc.clone(), p.clone(), t.clone()));
            }
        }
    }
    out
}

fn ws_list(tree: &Value) -> Vec<Value> {
    tree["workspaces"].as_array().cloned().unwrap_or_default()
}

fn ws_title(ws: &Value) -> String {
    ws["name"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| format!("Workspace {}", ws["id"]))
}

/// Unescapes `\n`, `\t`, `\r`, `\e`, `\\` the way the Mac `cmux send` does.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('e') => out.push('\x1b'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

// ---------- resolution ----------

struct Target {
    ws: Value,
    pane: Value,
    tab: Value,
}

impl Ctx {
    fn resolve_ws(&mut self, tree: &Value, handle: Option<&str>) -> R<Value> {
        let list = ws_list(tree);
        if let Some(h) = handle {
            let h = h.trim();
            let by = |f: &dyn Fn(&Value) -> bool| list.iter().find(|w| f(w)).cloned();
            let found = if let Some(n) = h.strip_prefix("workspace:") {
                by(&|w: &Value| w["id"].to_string() == n)
            } else if let Ok(i) = h.parse::<usize>() {
                list.get(i).cloned()
            } else {
                by(&|w: &Value| w["key"] == h || w["resource_id"] == h || w["name"] == h)
            };
            return found.ok_or_else(|| format!("workspace not found: {h}"));
        }
        // The caller's own terminal, then the GUI's focus, then the default.
        if let Some(t) = self.caller(tree) {
            return Ok(t.ws);
        }
        if let Some(t) = self.gui_focus(tree) {
            return Ok(t.ws);
        }
        list.iter().find(|w| w["active"] == true).or(list.first()).cloned().ok_or_else(|| "no workspaces".into())
    }

    fn caller(&self, tree: &Value) -> Option<Target> {
        let tid = std::env::var("CMUX_TUI_TERMINAL_ID").ok()?;
        let sid = std::env::var("CMUX_SURFACE_ID").ok();
        for w in ws_list(tree) {
            for (_, p, t) in tabs(&w) {
                if t["terminal_resource_id"] == tid.as_str() || sid.as_deref().is_some_and(|s| t["surface"].to_string() == s) {
                    return Some(Target { ws: w.clone(), pane: p, tab: t });
                }
            }
        }
        None
    }

    fn gui_focus(&mut self, tree: &Value) -> Option<Target> {
        let f = self.call("client-focus", json!({"client_id": FRONTEND})).ok()?;
        let pane = f["pane"].as_u64()?;
        let idx = f["tab"].as_u64().unwrap_or(0) as usize;
        for w in ws_list(tree) {
            for sc in w["screens"].as_array().into_iter().flatten() {
                for p in sc["panes"].as_array().into_iter().flatten() {
                    if p["id"].as_u64() == Some(pane) {
                        let tab = p["tabs"].get(idx).or(p["tabs"].get(0))?.clone();
                        return Some(Target { ws: w.clone(), pane: p.clone(), tab });
                    }
                }
            }
        }
        None
    }

    /// Resolves the surface a command acts on.
    fn resolve_target(&mut self, args: &mut Vec<String>) -> R<Target> {
        let tree = self.tree()?;
        let surface = opt(args, "--surface").or_else(|| opt(args, "--panel")).or_else(|| opt(args, "--tab"));
        let pane = opt(args, "--pane");
        let ws_h = opt(args, "--workspace");
        if let Some(h) = surface {
            let n = h.strip_prefix("surface:").or(h.strip_prefix("tab:")).unwrap_or(&h).to_string();
            for w in ws_list(&tree) {
                for (_, p, t) in tabs(&w) {
                    if t["surface"].to_string() == n || t["tab_resource_id"] == n.as_str() || t["terminal_resource_id"] == n.as_str() {
                        return Ok(Target { ws: w.clone(), pane: p, tab: t });
                    }
                }
            }
            return Err(format!("surface not found: {h}"));
        }
        let ws = if ws_h.is_some() || pane.is_some() { self.resolve_ws(&tree, ws_h.as_deref())? } else { Value::Null };
        if let Some(h) = pane {
            let n = h.strip_prefix("pane:").unwrap_or(&h).to_string();
            let search = if ws.is_null() { ws_list(&tree) } else { vec![ws.clone()] };
            for w in search {
                for sc in w["screens"].as_array().into_iter().flatten() {
                    for (i, p) in sc["panes"].as_array().into_iter().flatten().enumerate() {
                        if p["id"].to_string() == n || p["resource_id"] == n.as_str() || i.to_string() == n {
                            let at = p["active_tab"].as_u64().unwrap_or(0) as usize;
                            let tab = p["tabs"].get(at).cloned().unwrap_or(Value::Null);
                            return Ok(Target { ws: w.clone(), pane: p.clone(), tab });
                        }
                    }
                }
            }
            return Err(format!("pane not found: {h}"));
        }
        if !ws.is_null() {
            // That workspace's focused pane (GUI focus when it is there).
            if let Some(t) = self.gui_focus(&tree).filter(|t| t.ws["key"] == ws["key"]) {
                return Ok(t);
            }
            if let Some(t) = self.caller(&tree).filter(|t| t.ws["key"] == ws["key"]) {
                return Ok(t);
            }
            let sc = ws["screens"].as_array().and_then(|s| s.iter().find(|s| s["active"] == true).or(s.first())).cloned();
            let sc = sc.ok_or("workspace has no panes")?;
            let ap = sc["active_pane"].clone();
            let p = sc["panes"].as_array().and_then(|ps| ps.iter().find(|p| p["id"] == ap).or(ps.first())).cloned().ok_or("workspace has no panes")?;
            let at = p["active_tab"].as_u64().unwrap_or(0) as usize;
            let tab = p["tabs"].get(at).cloned().unwrap_or(Value::Null);
            return Ok(Target { ws, pane: p, tab });
        }
        if let Some(t) = self.caller(&tree) {
            return Ok(t);
        }
        if let Some(t) = self.gui_focus(&tree) {
            return Ok(t);
        }
        let ws = self.resolve_ws(&tree, None)?;
        let mut a = vec!["--workspace".to_string(), ws["key"].as_str().unwrap_or_default().to_string()];
        self.resolve_target(&mut a)
    }
}

// ---------- commands ----------

fn run(ctx: &mut Ctx, mut args: Vec<String>) -> R<()> {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return Ok(());
    }
    // `cmux <path>`: open a folder (or a file's folder) as a workspace.
    let first = args[0].clone();
    if args.len() == 1 && (first.contains('/') || first == ".") && std::path::Path::new(&first).exists() {
        let p = std::fs::canonicalize(&first).map_err(|e| e.to_string())?;
        let dir = if p.is_dir() { p } else { p.parent().unwrap().to_path_buf() };
        let mut a = vec!["--cwd".to_string(), dir.to_string_lossy().to_string()];
        return new_workspace(ctx, &mut a);
    }
    let cmd = args.remove(0);
    let a = &mut args;
    match cmd.as_str() {
        "version" | "--version" | "-v" => println!("cmux-linux {}", env!("CARGO_PKG_VERSION")),
        "ping" => {
            ctx.call("ping", Value::Null)?;
            println!("PONG");
        }
        "identify" => {
            let tree = ctx.tree()?;
            let info = ctx.call("identify", Value::Null)?;
            let caller = ctx.caller(&tree);
            let focus = ctx.gui_focus(&tree);
            let t = |x: &Option<Target>| x.as_ref().map(|t| json!({
                "workspace_ref": format!("workspace:{}", t.ws["id"]), "workspace_id": t.ws["key"],
                "pane_ref": format!("pane:{}", t.pane["id"]), "surface_ref": format!("surface:{}", t.tab["surface"]),
            }));
            let v = json!({"socket_path": ctx.socket, "session": ctx.session, "server": info, "caller": t(&caller), "focused": t(&focus)});
            println!("{}", serde_json::to_string_pretty(&v).unwrap());
        }
        "capabilities" => {
            let info = ctx.call("identify", Value::Null)?;
            println!("{}", serde_json::to_string_pretty(&info["capabilities"]).unwrap());
        }
        "list-workspaces" => {
            let tree = ctx.tree()?;
            let cur = ctx.resolve_ws(&tree, None).ok().map(|w| w["key"].clone());
            let list = ws_list(&tree);
            if ctx.json {
                let v: Vec<Value> = list.iter().enumerate().map(|(i, w)| json!({
                    "ref": format!("workspace:{}", w["id"]), "id": w["key"], "index": i, "title": ws_title(w),
                    "selected": cur.as_ref() == Some(&w["key"]),
                })).collect();
                println!("{}", serde_json::to_string_pretty(&v).unwrap());
            } else if list.is_empty() {
                println!("No workspaces");
            } else {
                for w in &list {
                    let sel = cur.as_ref() == Some(&w["key"]);
                    println!("{}workspace:{}  {}{}", if sel { "* " } else { "  " }, w["id"], ws_title(w), if sel { "  [selected]" } else { "" });
                }
            }
        }
        "current-workspace" => {
            let tree = ctx.tree()?;
            let w = ctx.resolve_ws(&tree, None)?;
            ctx.print_ok(json!({"workspace_ref": format!("workspace:{}", w["id"]), "workspace_id": w["key"], "title": ws_title(&w)}), format!("workspace:{}  {}", w["id"], ws_title(&w)));
        }
        "new-workspace" => new_workspace(ctx, a)?,
        "select-workspace" => {
            let h = opt(a, "--workspace").or(a.first().cloned());
            let tree = ctx.tree()?;
            let w = ctx.resolve_ws(&tree, h.as_deref())?;
            let key = w["key"].as_str().unwrap_or_default().to_string();
            if !ctx.app("select-workspace-key", &key) {
                ctx.call("select-workspace", json!({"workspace": w["id"]}))?;
            }
            println!("OK workspace:{}", w["id"]);
        }
        "close-workspace" => {
            let h = opt(a, "--workspace").or(a.first().cloned());
            let tree = ctx.tree()?;
            let w = ctx.resolve_ws(&tree, h.as_deref())?;
            let terms: Vec<String> = tabs(&w).iter().filter_map(|(_, _, t)| t["terminal_id"].as_str().map(str::to_string)).collect();
            ctx.call("close-workspace", json!({"key": w["key"]}))?;
            for t in terms {
                let _ = ctx.call("close-terminal", json!({"terminal_id": t}));
            }
            println!("OK workspace:{}", w["id"]);
        }
        "rename-workspace" | "rename-window" => {
            let h = opt(a, "--workspace");
            let name = a.join(" ");
            if name.is_empty() {
                return Err("usage: cmux rename-workspace [--workspace <handle>] <name>".into());
            }
            let tree = ctx.tree()?;
            let w = ctx.resolve_ws(&tree, h.as_deref())?;
            ctx.call("rename-workspace", json!({"key": w["key"], "name": name}))?;
            println!("OK workspace:{}", w["id"]);
        }
        "list-panes" => {
            let h = opt(a, "--workspace");
            let tree = ctx.tree()?;
            let w = ctx.resolve_ws(&tree, h.as_deref())?;
            let focused = ctx.gui_focus(&tree).map(|t| t.pane["id"].clone());
            let mut rows = Vec::new();
            for sc in w["screens"].as_array().into_iter().flatten() {
                for p in sc["panes"].as_array().into_iter().flatten() {
                    let f = focused.as_ref() == Some(&p["id"]);
                    rows.push(json!({"ref": format!("pane:{}", p["id"]), "id": p["resource_id"], "focused": f,
                        "surfaces": p["tabs"].as_array().map(|t| t.len()).unwrap_or(0), "zoomed": sc["zoomed_pane"] == p["id"]}));
                    if !ctx.json {
                        println!("{}pane:{}  [{} surface{}]{}", if f { "* " } else { "  " }, p["id"], rows.last().unwrap()["surfaces"],
                            if rows.last().unwrap()["surfaces"] == 1 { "" } else { "s" }, if f { "  [focused]" } else { "" });
                    }
                }
            }
            if ctx.json {
                println!("{}", serde_json::to_string_pretty(&rows).unwrap());
            } else if rows.is_empty() {
                println!("No panes");
            }
        }
        "list-pane-surfaces" | "list-panels" => {
            let t = ctx.resolve_target(a)?;
            let list: Vec<Value> = t.pane["tabs"].as_array().cloned().unwrap_or_default();
            if ctx.json {
                let v: Vec<Value> = list.iter().map(|s| json!({"ref": format!("surface:{}", s["surface"]), "type": if s["kind"] == "browser" { "browser" } else { "terminal" }, "title": s["title"], "selected": s["surface"] == t.tab["surface"]})).collect();
                println!("{}", serde_json::to_string_pretty(&v).unwrap());
            } else {
                for s in &list {
                    let sel = s["surface"] == t.tab["surface"];
                    let title = s["name"].as_str().or(s["title"].as_str()).unwrap_or("");
                    println!("{}surface:{}  {}  {}{}", if sel { "* " } else { "  " }, s["surface"], if s["kind"] == "browser" { "browser" } else { "terminal" }, title, if sel { "  [selected]" } else { "" });
                }
            }
        }
        "tree" => {
            let tree = ctx.tree()?;
            if ctx.json {
                println!("{}", serde_json::to_string_pretty(&tree).unwrap());
                return Ok(());
            }
            for w in ws_list(&tree) {
                println!("workspace:{}  {}", w["id"], ws_title(&w));
                for sc in w["screens"].as_array().into_iter().flatten() {
                    for p in sc["panes"].as_array().into_iter().flatten() {
                        println!("  pane:{}", p["id"]);
                        for t in p["tabs"].as_array().into_iter().flatten() {
                            let title = t["name"].as_str().or(t["title"].as_str()).unwrap_or("");
                            println!("    surface:{}  {}  {}", t["surface"], if t["kind"] == "browser" { "browser" } else { "terminal" }, title);
                        }
                    }
                }
            }
        }
        "focus-pane" | "select-tab" | "focus-panel" => {
            if let Some(p) = a.first().cloned().filter(|x| !x.starts_with("--")) {
                a.remove(0);
                a.push(if cmd == "focus-pane" { "--pane".into() } else { "--surface".into() });
                a.push(p);
            }
            let t = ctx.resolve_target(a)?;
            let s = t.tab["surface"].as_u64().ok_or("pane has no surface")?;
            if !ctx.app("focus-surface", &s.to_string()) {
                ctx.call("focus-pane", json!({"pane": t.pane["id"]}))?;
            }
            println!("OK pane:{} surface:{}", t.pane["id"], s);
        }
        "new-split" => {
            let dir = a.iter().position(|x| !x.starts_with("--")).map(|i| a.remove(i)).unwrap_or_else(|| "right".into());
            let command = opt(a, "--command");
            let t = ctx.resolve_target(a)?;
            let (dir, swap) = match dir.as_str() {
                "right" | "r" => ("right", false),
                "down" | "d" => ("down", false),
                "left" | "l" => ("right", true),
                "up" | "u" => ("down", true),
                o => return Err(format!("unknown direction {o} (use left, right, up or down)")),
            };
            let v = ctx.call("split", json!({"pane": t.pane["id"], "dir": dir}))?;
            let s = v["surface"].clone();
            if swap {
                // Left/up: the new pane goes before the current one.
                let tree = ctx.tree()?;
                if let Some(np) = ws_list(&tree).iter().flat_map(tabs).find(|(_, _, tb)| tb["surface"] == s).map(|(_, p, _)| p["id"].clone()) {
                    let _ = ctx.call("swap-pane", json!({"pane": np, "target": t.pane["id"]}));
                }
            }
            if let Some(c) = command {
                ctx.call("send", json!({"surface": s, "text": format!("{c}\n")}))?;
            }
            ctx.print_ok(json!({"surface_ref": format!("surface:{s}"), "workspace_ref": format!("workspace:{}", t.ws["id"])}), format!("OK surface:{s} workspace:{}", t.ws["id"]));
        }
        "new-pane" => {
            let dir = opt(a, "--direction").unwrap_or_else(|| "right".into());
            let kind = opt(a, "--type").unwrap_or_else(|| "terminal".into());
            let url = opt(a, "--url");
            let command = opt(a, "--command");
            let t = ctx.resolve_target(a)?;
            let d = if matches!(dir.as_str(), "down" | "up") { "down" } else { "right" };
            let v = ctx.call("split", json!({"pane": t.pane["id"], "dir": d}))?;
            let mut s = v["surface"].clone();
            if kind == "browser" {
                let tree = ctx.tree()?;
                let np = ws_list(&tree).iter().flat_map(tabs).find(|(_, _, tb)| tb["surface"] == s).map(|(_, p, tb)| (p["id"].clone(), tb["terminal_id"].clone()));
                if let Some((np, tid)) = np {
                    let b = ctx.call("new-browser-tab", json!({"pane": np, "url": normalize_url(url.as_deref().unwrap_or("about:blank"))}))?;
                    let _ = ctx.call("close-surface", json!({"surface": s}));
                    let _ = ctx.call("close-terminal", json!({"terminal_id": tid}));
                    s = b["surface"].clone();
                }
            } else if let Some(c) = command {
                ctx.call("send", json!({"surface": s, "text": format!("{c}\n")}))?;
            }
            println!("OK surface:{s} workspace:{}", t.ws["id"]);
        }
        "new-surface" | "new-tab" => {
            let kind = opt(a, "--type").unwrap_or_else(|| "terminal".into());
            let url = opt(a, "--url");
            let cwd = opt(a, "--working-directory").or_else(|| opt(a, "--cwd"));
            let command = opt(a, "--command");
            let t = ctx.resolve_target(a)?;
            let v = if kind == "browser" {
                ctx.call("new-browser-tab", json!({"pane": t.pane["id"], "url": normalize_url(url.as_deref().unwrap_or("about:blank"))}))?
            } else {
                let mut p = json!({"pane": t.pane["id"]});
                if let Some(c) = cwd {
                    p["cwd"] = json!(c);
                }
                ctx.call("new-tab", p)?
            };
            if let Some(c) = command {
                ctx.call("send", json!({"surface": v["surface"], "text": format!("{c}\n")}))?;
            }
            println!("OK surface:{} workspace:{}", v["surface"], t.ws["id"]);
        }
        "close-surface" | "close-tab" => {
            let t = ctx.resolve_target(a)?;
            ctx.call("close-surface", json!({"surface": t.tab["surface"]}))?;
            if let Some(tid) = t.tab["terminal_id"].as_str() {
                let _ = ctx.call("close-terminal", json!({"terminal_id": tid}));
            }
            println!("OK surface:{}", t.tab["surface"]);
        }
        "rename-tab" => {
            let title = opt(a, "--title");
            let t = ctx.resolve_target(a)?;
            let name = title.unwrap_or_else(|| a.join(" "));
            ctx.call("rename-surface", json!({"surface": t.tab["surface"], "name": name}))?;
            println!("OK surface:{}", t.tab["surface"]);
        }
        "send" | "send-panel" => {
            let paste = flag(a, "--paste");
            flag(a, "--force");
            let t = ctx.resolve_target(a)?;
            let text = unescape(&a.join(" "));
            ctx.call("send", json!({"surface": t.tab["surface"], "text": text, "paste": paste}))?;
            println!("OK");
        }
        "send-key" | "send-key-panel" | "send-keys" => {
            flag(a, "--force");
            let t = ctx.resolve_target(a)?;
            if a.is_empty() {
                return Err("usage: cmux send-key [--surface <handle>] <key>".into());
            }
            let keys: Vec<String> = a.iter().map(|k| normalize_key(k)).collect();
            let tid = t.tab["terminal_resource_id"].as_str().ok_or("not a terminal")?.to_string();
            let mut c = Command::new(tui_bin());
            c.args(["--session", &ctx.session, "--quiet", "terminal", &tid, "keys"]).args(&keys);
            let st = c.status().map_err(|e| e.to_string())?;
            if !st.success() {
                return Err("send-key failed".into());
            }
            println!("OK");
        }
        "read-screen" | "capture-pane" => {
            let scrollback = flag(a, "--scrollback");
            let lines = opt(a, "--lines").and_then(|l| l.parse::<usize>().ok());
            let t = ctx.resolve_target(a)?;
            let s = t.tab["surface"].clone();
            let mut text = String::new();
            if scrollback || lines.is_some() {
                let first = ctx.call("read-scrollback", json!({"surface": s, "start": 0, "count": 0}))?;
                let total = first["total"].as_u64().unwrap_or(0);
                let want = lines.map(|l| l as u64).unwrap_or(total);
                let start = total.saturating_sub(want);
                let page = ctx.call("read-scrollback", json!({"surface": s, "start": start, "count": (total - start).min(65535)}))?;
                for r in page["rows"].as_array().into_iter().flatten() {
                    let line: String = r["runs"].as_array().into_iter().flatten().filter_map(|x| x["text"].as_str()).collect();
                    text.push_str(line.trim_end());
                    text.push('\n');
                }
            }
            let screen = ctx.call("read-screen", json!({"surface": s}))?;
            text.push_str(screen["text"].as_str().unwrap_or(""));
            if let Some(l) = lines {
                let all: Vec<&str> = text.lines().collect();
                text = all[all.len().saturating_sub(l)..].join("\n");
            }
            if ctx.json {
                println!("{}", json!({"surface_ref": format!("surface:{s}"), "text": text}));
            } else {
                println!("{}", text.trim_end_matches('\n'));
            }
        }
        "notify" => {
            let title = opt(a, "--title").unwrap_or_else(|| "Notification".into());
            let body = opt(a, "--body").unwrap_or_default();
            let level = opt(a, "--level").unwrap_or_else(|| "info".into());
            if flag(a, "--clear") {
                let t = ctx.resolve_target(a)?;
                let _ = ctx.call("ack-tab-notifications", json!({"surface": t.tab["surface"]}));
                println!("OK");
                return Ok(());
            }
            let has_target = a.iter().any(|x| x == "--surface" || x == "--workspace" || x == "--pane");
            let t = if has_target || std::env::var_os("CMUX_TUI_TERMINAL_ID").is_some() { ctx.resolve_target(a).ok() } else { None };
            let mut p = json!({"title": title, "body": body, "level": level});
            if let Some(t) = &t {
                p["surface"] = t.tab["surface"].clone();
            }
            let v = ctx.call("notify", p)?;
            ctx.print_ok(v.clone(), format!("OK notification:{}", v["notification"]));
        }
        "list-notifications" => passthrough(ctx, vec!["notification".into(), "list".into()])?,
        "clear-notifications" => {
            let params = json!({"machine": "current", "session": "current"});
            let out = Command::new(tui_bin())
                .args(["--session", &ctx.session, "--json", "raw", "operation", "notification.clear", "--params-json", &params.to_string(), "--mutation", "--idempotency-key", &format!("cli-{}", std::process::id())])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
            }
            println!("OK");
        }
        "jump-to-unread" => {
            if !ctx.app("win", "jump-to-unread") {
                return Err("cmux-linux is not running".into());
            }
            println!("OK");
        }
        "trigger-flash" => {
            let t = ctx.resolve_target(a)?;
            ctx.app("flash", &t.tab["surface"].to_string());
            println!("OK");
        }
        "new-window" => {
            ctx.app("win", "new-window");
            println!("OK");
        }
        "zoom" | "toggle-zoom" => {
            let t = ctx.resolve_target(a)?;
            let v = ctx.call("zoom-pane", json!({"pane": t.pane["id"], "mode": "toggle"}))?;
            println!("OK pane:{} zoomed={}", t.pane["id"], v["zoomed"]);
        }
        "resize-pane" => {
            let amount: f64 = opt(a, "--amount").and_then(|x| x.parse().ok()).unwrap_or(5.0);
            let d = ["-L", "-R", "-U", "-D"].iter().find(|f| a.contains(&f.to_string())).copied().unwrap_or("-R");
            a.retain(|x| !["-L", "-R", "-U", "-D"].contains(&x.as_str()));
            let t = ctx.resolve_target(a)?;
            let tree = ctx.tree()?;
            let layout: cmux_linux_core::model::Tree = serde_json::from_value(tree).map_err(|e| e.to_string())?;
            let pid = t.pane["id"].as_u64().unwrap_or(0);
            let (_, sc, _) = layout.locate_pane(pid).ok_or("pane not found")?;
            use cmux_linux_core::model::ResizeDir as RD;
            let dir = match d { "-L" => RD::Left, "-U" => RD::Up, "-D" => RD::Down, _ => RD::Right };
            let (split, ratio) = sc.layout.as_ref().and_then(|l| l.resize_target(pid, dir, amount / 100.0)).ok_or("no divider on that axis")?;
            ctx.call("set-split-ratio", json!({"split": split, "ratio": ratio}))?;
            println!("OK");
        }
        "browser" | "open-browser" => browser(ctx, &cmd, a)?,
        "ssh" => ssh(ctx, a)?,
        "claude-teams" => tmux::claude_teams(ctx, std::mem::take(a))?,
        "canvas" => canvas::run(ctx, a)?,
        "math" => {
            // cmux math open [file.md]: typeset math pane beside the current pane.
            let sub = if a.is_empty() { "open".to_string() } else { a.remove(0) };
            if sub != "open" {
                return Err(format!("unknown math command '{sub}' (use: cmux math open [file.md])").into());
            }
            let file = a.first().map(|f| std::fs::canonicalize(f).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| f.clone())).unwrap_or_default();
            if !ctx.app("math-pane", &file) {
                return Err("the cmux-linux app is not running".into());
            }
            println!("OK");
        }
        "chief" => chief::run(ctx, a)?,
        "agent" if matches!(a.first().map(String::as_str), Some("hibernate" | "wake" | "hibernated")) => {
            let sub = a.remove(0);
            match sub.as_str() {
                "hibernate" => hibernate::hibernate(ctx, a)?,
                "wake" => hibernate::wake(ctx, a)?,
                _ => hibernate::list(ctx)?,
            }
        }
        "settings" => settings_cmd(ctx, std::mem::take(a))?,
        "auth" => auth_cmd(std::mem::take(a))?,
        "app" => {
            // `cmux app toggle-windows` (bind it to a desktop shortcut for
            // the Mac Show/Hide All Windows hotkey), `about`, `install-cli`.
            let sub = a.first().cloned().unwrap_or_default();
            if !matches!(sub.as_str(), "toggle-windows" | "about" | "install-cli") {
                return Err("usage: cmux app toggle-windows|about|install-cli".into());
            }
            if !ctx.app(&sub, "") {
                return Err("the cmux app is not running for this session".into());
            }
        }
        "agent-hibernation" => {
            let sub = if a.is_empty() { "status".to_string() } else { a.remove(0) };
            match sub.as_str() {
                "hibernate" => hibernate::hibernate(ctx, a)?,
                "wake" => hibernate::wake(ctx, a)?,
                "list" => hibernate::list(ctx)?,
                "on" | "off" | "status" => {
                    use cmux_linux_core::settings as st;
                    let path = settings_path();
                    if sub != "status" {
                        st::write_key(&path, "terminal.agentHibernation.enabled", &st::SetValue::Bool(sub == "on"))?;
                    }
                    let on = st::Settings::load(&path).bool("terminal.agentHibernation.enabled");
                    println!("Agent hibernation: {}", if on { "on" } else { "off" });
                }
                o => return Err(format!("unknown agent-hibernation command {o} (on, off, status, list, hibernate, wake)")),
            }
        }
        "notification" | "workspace" | "screen" | "pane" | "tab" | "terminal" | "agent" | "attention" | "sidebar"
        | "server" | "session" | "machine" | "client" | "projection" | "provider" | "raw" | "remote" | "skill" => {
            let mut all = vec![cmd];
            all.extend(args);
            passthrough(ctx, all)?
        }
        other => {
            let mut all = vec![other.to_string()];
            all.extend(args);
            passthrough(ctx, all)?
        }
    }
    Ok(())
}

/// `cmux ssh [--ssh-arg A]... [--name N] [--command CMD] user@host`:
/// a workspace whose terminal is an SSH session. The app routes the
/// workspace's browser panes through an SSH SOCKS tunnel to the same host.
fn ssh(ctx: &mut Ctx, a: &mut Vec<String>) -> R<()> {
    let mut ssh_args = Vec::new();
    while let Some(v) = opt(a, "--ssh-arg") {
        ssh_args.push(v);
    }
    let name = opt(a, "--name");
    let command = opt(a, "--command");
    let target = a.iter().find(|x| !x.starts_with("--")).cloned().ok_or("usage: cmux ssh [--ssh-arg ARG]... [--command CMD] user@host")?;
    let v = ctx.call("create-workspace", json!({"name": name.clone().unwrap_or_else(|| target.clone())}))?;
    let key = v["key"].as_str().unwrap_or_default().to_string();
    let mut argv = vec!["ssh".to_string()];
    argv.extend(ssh_args.iter().cloned());
    argv.push("-t".into());
    argv.push(target.clone());
    if let Some(c) = &command {
        // Run once, then stay in a login shell on the remote.
        argv.push(format!("{c}; exec \"${{SHELL:-/bin/sh}}\" -l"));
    }
    let term = ctx.call("create-terminal", json!({"key": key, "argv": argv}))?;
    // Record the SSH workspace for the app (shared projection, CAS retry).
    for _ in 0..5 {
        let cur = ctx.call("get-frontend-projection", json!({"frontend": FRONTEND, "scope": "shared", "subject_key": "ssh-workspaces"}))?;
        let rev = cur["projection_revision"].as_u64().unwrap_or(0);
        let mut map = cur["projection"].as_object().cloned().unwrap_or_default();
        map.insert(key.clone(), json!({"target": target, "ssh_args": ssh_args}));
        let mut req = json!({"frontend": FRONTEND, "scope": "shared", "subject_key": "ssh-workspaces", "schema_version": 1,
            "projection": map, "origin": "cmux-cli", "mutation_id": format!("ssh-{}-{}", std::process::id(), key)});
        if rev > 0 {
            req["expected_projection_revision"] = json!(rev);
        }
        if ctx.call("put-frontend-projection", req).is_ok() {
            break;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(150));
    ctx.app("select-workspace-key", &key);
    ctx.print_ok(
        json!({"workspace_ref": format!("workspace:{}", v["workspace"]), "workspace_id": key, "surface_ref": format!("surface:{}", term["surface"])}),
        format!("OK workspace:{}", v["workspace"]),
    );
    Ok(())
}

fn new_workspace(ctx: &mut Ctx, a: &mut Vec<String>) -> R<()> {
    let name = opt(a, "--name");
    let cwd = opt(a, "--cwd").map(|c| {
        let p = std::path::Path::new(&c);
        std::fs::canonicalize(p).map(|p| p.to_string_lossy().to_string()).unwrap_or(c)
    });
    let command = opt(a, "--command");
    let focus = opt(a, "--focus").map(|f| matches!(f.as_str(), "1" | "true" | "yes" | "on")).unwrap_or(true);
    let mut p = json!({});
    if let Some(n) = &name {
        p["name"] = json!(n);
    }
    let v = ctx.call("create-workspace", p)?;
    let key = v["key"].as_str().unwrap_or_default().to_string();
    let mut t = json!({"key": key});
    if let Some(c) = &cwd {
        t["cwd"] = json!(c);
    }
    let term = ctx.call("create-terminal", t)?;
    if let Some(c) = command {
        ctx.call("send", json!({"surface": term["surface"], "text": format!("{c}\n")}))?;
    }
    if focus {
        // Give the GUI a moment to see the new workspace, then show it.
        std::thread::sleep(std::time::Duration::from_millis(150));
        ctx.app("select-workspace-key", &key);
    }
    ctx.print_ok(
        json!({"workspace_ref": format!("workspace:{}", v["workspace"]), "workspace_id": key, "surface_ref": format!("surface:{}", term["surface"])}),
        format!("OK workspace:{}", v["workspace"]),
    );
    Ok(())
}

fn browser(ctx: &mut Ctx, cmd: &str, a: &mut Vec<String>) -> R<()> {
    let verb = if cmd == "open-browser" { "open".to_string() } else if a.is_empty() { "status".into() } else { a.remove(0) };
    if verb == "import" {
        // Cookies from an installed Chromium-family browser (the app does it).
        let from = opt(a, "--from").or_else(|| opt(a, "--browser")).unwrap_or_default();
        let mut domains = Vec::new();
        while let Some(d) = opt(a, "--domain") {
            domains.push(d);
        }
        if !ctx.app("import-cookies", &format!("{from}|{}", domains.join(","))) {
            return Err("the cmux-linux app is not running for this session".into());
        }
        println!("OK import requested (the app shows the result)");
        return Ok(());
    }
    let find_browser = |ctx: &mut Ctx, a: &mut Vec<String>| -> R<Target> {
        let t = ctx.resolve_target(a)?;
        if t.tab["kind"] == "browser" {
            return Ok(t);
        }
        // The first browser tab in the same workspace.
        for (_, p, tb) in tabs(&t.ws) {
            if tb["kind"] == "browser" {
                return Ok(Target { ws: t.ws.clone(), pane: p, tab: tb });
            }
        }
        Err("no browser tab in this workspace (use `cmux browser open <url>`)".into())
    };
    match verb.as_str() {
        "open" | "new" => {
            let url = normalize_url(a.iter().find(|x| !x.starts_with("--")).map(String::as_str).unwrap_or("about:blank"));
            a.retain(|x| x.starts_with("--"));
            let mut b = vec!["--type".to_string(), "browser".into(), "--url".into(), url];
            b.append(a);
            run(ctx, std::iter::once("new-pane".to_string()).chain(b).collect())
        }
        "navigate" | "goto" => {
            let url = a.iter().find(|x| !x.starts_with("--")).cloned().ok_or("usage: cmux browser navigate <url>")?;
            a.retain(|x| *x != url);
            let t = find_browser(ctx, a)?;
            ctx.call("browser-navigate", json!({"surface": t.tab["surface"], "url": normalize_url(&url)}))?;
            println!("OK surface:{}", t.tab["surface"]);
            Ok(())
        }
        "back" | "forward" | "reload" => {
            let t = find_browser(ctx, a)?;
            ctx.call(&format!("browser-{verb}"), json!({"surface": t.tab["surface"]}))?;
            println!("OK surface:{}", t.tab["surface"]);
            Ok(())
        }
        "get-url" | "url" | "status" => {
            let t = find_browser(ctx, a)?;
            let tree = ctx.tree()?;
            let cur = ws_list(&tree).iter().flat_map(tabs).find(|(_, _, tb)| tb["surface"] == t.tab["surface"]).map(|(_, _, tb)| tb);
            let tab = cur.unwrap_or(t.tab);
            if verb == "status" {
                println!("{}", serde_json::to_string_pretty(&json!({"surface_ref": format!("surface:{}", tab["surface"]), "url": tab["url"], "title": tab["title"], "status": tab["browser_status"]})).unwrap());
            } else {
                println!("{}", tab["url"].as_str().unwrap_or(""));
            }
            Ok(())
        }
        // Everything else (snapshot, click, fill, eval, …) is agent-browser,
        // which drives this workspace's browser through the cmux provider.
        _ => {
            let st = Command::new("agent-browser").arg(&verb).args(a.iter()).status().map_err(|e| format!("agent-browser: {e}"))?;
            if st.success() { Ok(()) } else { Err(format!("agent-browser {verb} failed")) }
        }
    }
}

fn normalize_url(u: &str) -> String {
    let t = u.trim();
    if t.contains("://") || ["about:", "file:", "data:", "chrome:"].iter().any(|p| t.starts_with(p)) {
        t.into()
    } else if t.starts_with("localhost") || t.starts_with("127.0.0.1") {
        format!("http://{t}")
    } else {
        format!("https://{t}")
    }
}

/// Mac key names (`enter`, `ctrl-c`, `cmd-k`) to cmux-tui key chords.
fn normalize_key(k: &str) -> String {
    let lower = k.to_lowercase();
    let mapped = lower.replace("ctrl-", "ctrl+").replace("control-", "ctrl+").replace("alt-", "alt+").replace("option-", "alt+").replace("shift-", "shift+").replace("cmd-", "super+");
    match mapped.as_str() {
        "return" => "enter".into(),
        "esc" => "escape".into(),
        "bs" => "backspace".into(),
        o if o.starts_with("c-") && o.len() == 3 => format!("ctrl+{}", &o[2..]),
        o => o.to_string(),
    }
}

/// The app's settings file (`CMUX_LINUX_CONFIG` overrides it).
fn settings_path() -> PathBuf {
    if let Some(p) = std::env::var_os("CMUX_LINUX_CONFIG") {
        return p.into();
    }
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| cmux_linux_core::state::home().join(".config")).join("cmux/config.toml")
}

fn tui_bin() -> String {
    std::env::var("CMUX_LINUX_SERVER_BIN").unwrap_or_else(|_| "cmux-tui".into())
}

fn passthrough(ctx: &Ctx, args: Vec<String>) -> R<()> {
    let mut c = Command::new(tui_bin());
    c.arg("--session").arg(&ctx.session);
    if ctx.json {
        c.arg("--json");
    }
    c.args(&args);
    let st = c.status().map_err(|e| format!("cannot run {}: {e}", tui_bin()))?;
    if st.success() {
        Ok(())
    } else {
        std::process::exit(st.code().unwrap_or(1));
    }
}

fn print_help() {
    println!(
        "cmux (Linux) — control cmux-linux and its cmux-tui session

Usage: cmux [--session <name>] [--socket <path>] [--json] <command> [options]
       cmux <path>                      open a folder as a new workspace

Workspaces:   list-workspaces, current-workspace, new-workspace [--name --cwd --command],
              select-workspace <h>, rename-workspace <name>, close-workspace <h>
Panes & tabs: list-panes, list-pane-surfaces, new-split <left|right|up|down>,
              new-pane [--direction --type terminal|browser --url], new-surface [--type --url],
              focus-pane <h>, select-tab <h>, close-surface, rename-tab <title>, zoom, resize-pane -L|-R|-U|-D
Input/output: send [--surface h] <text>, send-key [--surface h] <key...>, read-screen [--lines n --scrollback]
Notify:       notify --title t --body b, list-notifications, clear-notifications, jump-to-unread
Browser:      browser open|navigate|back|forward|reload|get-url|status, browser <agent-browser command>
Other:        tree, identify, ping, capabilities, new-window, trigger-flash, version

Handles: workspace:N, pane:N, surface:N, UUIDs, resource ids or 0-based indexes.
Any other command is passed to cmux-tui (e.g. `cmux workspace create`, `cmux pane list`)."
    );
}

/// `cmux settings list|get KEY|set KEY VALUE|path`: the Settings window's
/// keys in config.toml (the app reloads on change).
fn settings_cmd(ctx: &Ctx, mut a: Vec<String>) -> R<()> {
    use cmux_linux_core::settings::{self as st, Kind, SetValue};
    let path = settings_path();
    let s = st::Settings::load(&path);
    let show = |sp: &st::Spec| match sp.kind {
        Kind::Bool(_) => s.bool(sp.key).to_string(),
        Kind::Int(..) => s.int(sp.key).to_string(),
        _ => s.str(sp.key),
    };
    let sub = if a.is_empty() { "list".to_string() } else { a.remove(0) };
    match sub.as_str() {
        "path" => println!("{}", path.display()),
        "list" => {
            if ctx.json {
                let m: serde_json::Map<String, serde_json::Value> = st::SPECS.iter().map(|sp| (sp.key.to_string(), serde_json::json!(show(sp)))).collect();
                println!("{}", serde_json::Value::Object(m));
            } else {
                for sp in st::SPECS {
                    println!("{} = {}", sp.key, show(sp));
                }
            }
        }
        "get" => {
            let k = a.first().ok_or("usage: cmux settings get KEY")?;
            let sp = st::spec_for(k).ok_or(format!("unknown setting {k} (cmux settings list)"))?;
            println!("{}", show(sp));
        }
        "set" | "unset" => {
            let k = a.first().ok_or("usage: cmux settings set KEY VALUE")?;
            let sp = st::spec_for(k).ok_or(format!("unknown setting {k} (cmux settings list)"))?;
            let raw = if sub == "unset" { String::new() } else { a.get(1).cloned().ok_or("missing value")? };
            let v = match sp.kind {
                _ if sub == "unset" => SetValue::Str(String::new()),
                Kind::Bool(_) => SetValue::Bool(matches!(raw.as_str(), "true" | "on" | "yes" | "1")),
                Kind::Int(_, lo, hi) => SetValue::Int(raw.parse::<i64>().map_err(|_| format!("{k} takes a number"))?.clamp(lo, hi)),
                Kind::Choice(_, opts) if !opts.contains(&raw.as_str()) => return Err(format!("{k} is one of: {}", opts.join(", "))),
                _ => SetValue::Str(raw),
            };
            st::write_key(&path, k, &v)?;
            println!("OK {k}");
        }
        o => return Err(format!("unknown settings command {o} (list, get, set, unset, path)")),
    }
    Ok(())
}

/// `cmux auth status|sign-in|sign-out|callback URL` (Mac `cmux auth`, the
/// `cmux://auth-callback` handler). sign-in prints and opens the cmux.com
/// link; the browser returns to `cmux auth callback` via the desktop file.
fn auth_cmd(mut a: Vec<String>) -> R<()> {
    use cmux_linux_core::account;
    let sub = if a.is_empty() { "status".to_string() } else { a.remove(0) };
    match sub.as_str() {
        "status" => match account::load() {
            Some(t) => println!("Signed in{}", account::identity(&t.access).map(|(w, _)| format!(" as {w}")).unwrap_or_default()),
            None => println!("Not signed in"),
        },
        "sign-in" | "login" => {
            let state = uuid::Uuid::new_v4().to_string();
            let p = account::pending_state_path();
            std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&p, &state).map_err(|e| e.to_string())?;
            let url = account::sign_in_url(&state);
            println!("{url}");
            if !a.iter().any(|x| x == "--no-open") {
                let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
            }
        }
        "callback" => {
            let url = a.first().ok_or("usage: cmux auth callback cmux://auth-callback?...")?;
            let state = std::fs::read_to_string(account::pending_state_path()).ok();
            let t = account::parse_callback(url, state.as_deref().map(str::trim))?;
            let place = account::store(&t)?;
            let _ = std::fs::remove_file(account::pending_state_path());
            println!("Signed in (tokens saved to the {place})");
        }
        "sign-out" | "logout" => {
            account::sign_out();
            println!("Signed out");
        }
        o => return Err(format!("unknown auth command {o} (status, sign-in, sign-out, callback)")),
    }
    Ok(())
}
