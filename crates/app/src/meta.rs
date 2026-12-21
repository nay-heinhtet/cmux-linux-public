//! Background poller for sidebar metadata: folder and git branch per
//! terminal, pull requests (`gh`), listening ports, and agent states.
//! Runs off the GTK thread on its own server connection, once a second.

use cmux::raw::{Client, ClientConfig};
use cmux_linux_core::sidebar::{self, PullRequest, TermInfo, WorkspaceMeta};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Surfaces to inspect: (workspace key, surface id), refreshed by the UI.
pub type Targets = Arc<Mutex<Vec<(String, u64)>>>;

#[derive(Debug, Clone, Default)]
pub struct MetaUpdate {
    pub workspaces: HashMap<String, WorkspaceMeta>,
    /// surface -> agent state (`working`, `blocked`, `idle`, `done`).
    pub agents: HashMap<u64, String>,
    /// Recent notifications, newest first.
    pub notifications: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body: String,
    pub level: String,
    /// `term_…` resource id of the terminal it is about.
    pub terminal: Option<String>,
    pub created_at_ms: u64,
    pub unread: bool,
    /// Client ids that acknowledged it (`notification.ack`).
    pub read_by: Vec<String>,
}

pub fn spawn(socket: PathBuf, session: String, targets: Targets, tx: async_channel::Sender<MetaUpdate>) {
    std::thread::Builder::new()
        .name("cmux-meta".into())
        .spawn(move || {
            let home = cmux_linux_core::state::home().to_string_lossy().to_string();
            let mut client: Option<Client> = None;
            let mut prs: HashMap<(PathBuf, String), (Instant, Option<PullRequest>)> = HashMap::new();
            let mut last: Option<(HashMap<String, WorkspaceMeta>, HashMap<u64, String>, Vec<Note>)> = None;
            loop {
                if client.is_none() {
                    client = Client::connect(ClientConfig::from_socket_path(&socket).with_timeout(Duration::from_secs(5)))
                        .and_then(|mut c| c.identify_server().map(|_| c))
                        .ok();
                }
                if let Some(c) = client.as_mut() {
                    match poll_once(c, &targets, &home, &mut prs) {
                        Ok(mut update) => {
                            match read_notifications(&session) {
                                Ok(n) => update.notifications = n,
                                Err(e) => eprintln!("cmux-linux: notification list: {e}"),
                            }
                            let key = (update.workspaces.clone(), update.agents.clone(), update.notifications.clone());
                            if last.as_ref() != Some(&key) {
                                last = Some(key);
                                if tx.send_blocking(update).is_err() {
                                    return;
                                }
                            }
                        }
                        Err(_) => client = None,
                    }
                }
                std::thread::sleep(Duration::from_millis(1000));
            }
        })
        .expect("spawn meta thread");
}

fn call(c: &mut Client, cmd: &str, params: Value) -> Result<Value, String> {
    let mut map: Map<String, Value> = match params {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    map.insert("cmd".into(), json!(cmd));
    let v = c.request_raw(map).map_err(|e| e.to_string())?;
    if v.get("ok") == Some(&Value::Bool(false)) {
        return Err(v.get("error").map(|e| e.to_string()).unwrap_or_default());
    }
    Ok(v.get("data").cloned().unwrap_or(v))
}

fn poll_once(
    c: &mut Client,
    targets: &Targets,
    home: &str,
    prs: &mut HashMap<(PathBuf, String), (Instant, Option<PullRequest>)>,
) -> Result<MetaUpdate, String> {
    let targets = targets.lock().unwrap().clone();
    let mut per_ws: HashMap<String, Vec<TermInfo>> = HashMap::new();
    let mut term_pids: HashMap<i32, String> = HashMap::new();
    for (ws, surface) in &targets {
        let info = match call(c, "process-info", json!({"surface": surface})) {
            Ok(v) => v,
            Err(e) if e.contains("connection") || e.contains("Closed") => return Err(e),
            Err(_) => continue,
        };
        let pid = info.get("pid").and_then(Value::as_i64).map(|p| p as i32);
        let cwd = info.get("foreground_cwd").or(info.get("cwd")).and_then(Value::as_str).map(str::to_string);
        let branch = cwd.as_deref().and_then(|d| sidebar::git_branch(Path::new(d)));
        if let Some(p) = pid {
            term_pids.insert(p, ws.clone());
        }
        per_ws.entry(ws.clone()).or_default().push(TermInfo { pid, cwd, branch });
    }
    let listeners = call(c, "machine-listening-tcp", Value::Null)
        .ok()
        .and_then(|v| v.get("stdout").and_then(Value::as_str).map(sidebar::parse_ss))
        .unwrap_or_default();
    let ports = sidebar::assign_ports(&listeners, &term_pids, sidebar::proc_parent);

    let mut workspaces = HashMap::new();
    for (ws, terms) in &per_ws {
        let mut meta = WorkspaceMeta {
            branch_lines: sidebar::branch_lines(terms, home),
            ports: ports.get(ws).cloned().unwrap_or_default(),
            folder: terms.iter().find_map(|t| t.cwd.clone()),
            ..Default::default()
        };
        // One PR lookup per (repo, branch), cached for a minute.
        let mut seen = Vec::new();
        for t in terms {
            let (Some(cwd), Some(branch)) = (&t.cwd, &t.branch) else { continue };
            let Some((root, _)) = sidebar::git_root(Path::new(cwd)) else { continue };
            let k = (root.clone(), branch.clone());
            if seen.contains(&k) {
                continue;
            }
            seen.push(k.clone());
            let fresh = prs.get(&k).is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(60));
            if !fresh {
                prs.insert(k.clone(), (Instant::now(), gh_pr(&root, branch)));
            }
            if let Some((_, Some(pr))) = prs.get(&k) {
                meta.pull_requests.push(pr.clone());
            }
        }
        workspaces.insert(ws.clone(), meta);
    }

    let mut agents = HashMap::new();
    if let Ok(v) = call(c, "list-agents", Value::Null) {
        for a in v.get("agents").and_then(Value::as_array).into_iter().flatten() {
            if let (Some(s), Some(st)) = (a.get("surface").and_then(Value::as_u64), a.get("state").and_then(Value::as_str)) {
                agents.insert(s, st.to_string());
            }
        }
    }
    Ok(MetaUpdate { workspaces, agents, notifications: Vec::new() })
}

fn gh_pr(root: &Path, branch: &str) -> Option<PullRequest> {
    let out = std::process::Command::new("gh")
        .args(["pr", "view", branch, "--json", "number,state,url"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    sidebar::parse_gh_pr(&String::from_utf8_lossy(&out.stdout))
}

/// Reads recent notifications with `cmux-tui notification list --json`.
///
/// The SDK's typed `NotificationSnapshot` rejects the server's top-level
/// `read_by` field (deny-unknown-fields), so the typed list call always
/// fails against this server; the CLI parses it correctly.
fn read_notifications(session: &str) -> Result<Vec<Note>, String> {
    let out = std::process::Command::new(crate::server::cmux_tui_bin())
        .args(["--session", session, "--json", "notification", "list"])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let mut notes: Vec<Note> = v
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let s = |k: &str| n.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
            Note {
                id: s("id"),
                title: s("title"),
                body: s("body"),
                level: s("level"),
                terminal: n.get("terminal_id").and_then(Value::as_str).map(str::to_string),
                created_at_ms: n
                    .get("created_at_ms")
                    .and_then(|v| v.as_str().and_then(|x| x.parse().ok()).or(v.as_u64()))
                    .unwrap_or(0),
                unread: n.get("unread").and_then(Value::as_bool).unwrap_or(false),
                read_by: n
                    .get("read_by")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default(),
            }
        })
        .collect();
    notes.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
    Ok(notes)
}
