//! Restore after a reboot: save layouts and scrollback while running, and
//! rebuild workspaces whose processes are gone (see `core::restore`).

use crate::app::App;
use crate::window::Win;
use cmux_linux_core::model::{Layout, SplitDir};
use cmux_linux_core::{backup, windows};
use cmux_linux_core::restore::{self, Chat, SavedLayout, SavedTab, Step};
use gtk::glib;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

const SCROLLBACK_ROWS: u64 = 3000;

/// What a rebuilt terminal runs: its saved history ($0, or /dev/null), then,
/// when it held a chat ($1), a one-key offer to resume it, then the shell.
/// A failed read (no input at all) never resumes.
const RESTORED_TAB: &str = r#"
if [ "$0" != /dev/null ]; then cat -- "$0"; printf '\033[2m── restored after restart ──\033[0m\r\n'; fi
if [ -n "$1" ]; then
  printf 'Press Enter to resume this Claude chat, or any other key for a shell. '
  if IFS= read -rsn1 key && [ -z "$key" ]; then
    printf '\n'
    claude=$(command -v claude || echo "$HOME/.local/bin/claude")
    if [ -x "$claude" ]; then "$claude" --resume "$1"; else printf 'claude was not found. Run: claude --resume %s\n' "$1"; fi
  else
    printf '\n'
  fi
fi
exec "${SHELL:-/bin/bash}"
"#;
const BACKUP_EVERY: std::time::Duration = std::time::Duration::from_secs(300);

/// Saved layouts and the workspaces they cover: one for the synced set (even
/// with no synced window open), one per blank window.
struct Store {
    subject: String,
    keys: Vec<String>,
    layouts: Rc<RefCell<BTreeMap<String, SavedLayout>>>,
}

pub fn scrollback_dir(session: &str) -> PathBuf {
    cmux_linux_core::state::state_dir().join("scrollback").join(session)
}

impl App {
    fn layout_stores(&self) -> Vec<Store> {
        let order: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        let blanks: Vec<_> = self.windows.borrow().iter().filter(|w| w.blank).cloned().collect();
        let claims: Vec<Vec<String>> = blanks.iter().map(|w| w.claims.borrow().clone()).collect();
        let mut keys = windows::store_keys(&order, &claims).into_iter();
        let synced = Store { subject: windows::SYNCED.into(), keys: keys.next().unwrap_or_default(), layouts: self.synced_layouts.clone() };
        std::iter::once(synced)
            .chain(blanks.iter().zip(keys).map(|(w, keys)| Store { subject: w.id.clone(), keys, layouts: w.saved_layouts.clone() }))
            .collect()
    }

    /// Captures layouts and scrollback for every shown workspace.
    pub fn capture_restore_state(self: &Rc<Self>) {
        // Not connected yet: every workspace looks empty, and pruning would
        // throw away the layouts a rebuild needs.
        if !self.projections_loaded.get() {
            return;
        }
        let tree = self.tree.borrow().clone();
        let chats = self.known_chats(&tree);
        let dir = scrollback_dir(&self.server.session);
        let _ = std::fs::create_dir_all(&dir);
        let mut keep_files = std::collections::HashSet::new();
        for Store { keys, layouts, .. } in self.layout_stores() {
            let mut saved = layouts.borrow_mut();
            saved.retain(|k, _| keys.contains(k));
            for key in keys {
                let Some(ws) = tree.workspace(&key) else { continue };
                let Some(screen) = ws.main_screen() else { continue };
                if screen.panes.iter().all(|p| p.tabs.is_empty()) {
                    continue; // never replace a good layout with an empty one
                }
                let pty_tabs = ws.all_tabs().filter(|(_, t)| !t.is_browser()).count();
                if saved.get(&key).is_some_and(|l| restore::needs_rebuild(l, pty_tabs)) {
                    continue; // keep the layout a rebuild still needs
                }
                let layout = SavedLayout::capture(screen, |pane, i| {
                    let t = &pane.tabs[i];
                    let cwd = (!t.is_browser()).then(|| self.surface_cwd(t.surface)).flatten();
                    if let Some(tid) = &t.terminal_resource_id
                        && !t.is_browser()
                        && let Some(bytes) = self.read_scrollback_ansi(t.surface)
                    {
                        let _ = std::fs::write(dir.join(format!("{tid}.ansi")), bytes);
                        keep_files.insert(format!("{tid}.ansi"));
                    }
                    SavedTab {
                        kind: t.kind.clone(),
                        cwd,
                        url: t.url.clone(),
                        name: t.name.clone(),
                        terminal: t.terminal_resource_id.clone(),
                        chat: None,
                    }
                });
                if let Some(mut l) = layout {
                    l.set_chats(&chats);
                    saved.insert(key, l);
                }
            }
            for l in saved.values() {
                for p in &l.panes {
                    for t in &p.tabs {
                        if let Some(tid) = &t.terminal {
                            keep_files.insert(format!("{tid}.ansi"));
                        }
                    }
                }
            }
        }
        // Drop scrollback files no saved layout refers to.
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if !keep_files.contains(&e.file_name().to_string_lossy().to_string()) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        for w in self.windows.borrow().iter() {
            self.save_projection(w);
        }
        self.maybe_backup(&dir, false);
    }

    /// The chat of each terminal: what the saved layouts remember, then the
    /// offers still waiting for their key, then what is running now.
    fn known_chats(&self, tree: &cmux_linux_core::model::Tree) -> HashMap<String, Chat> {
        let mut chats: HashMap<String, Chat> = self
            .layout_stores()
            .iter()
            .flat_map(|s| s.layouts.borrow().values().flat_map(|l| l.chats()).collect::<Vec<_>>())
            .collect();
        let pending = self.pending_chats.borrow();
        for (_, t) in tree.workspaces.iter().flat_map(|w| w.all_tabs()) {
            if let (Some(id), Some(chat)) = (&t.terminal_resource_id, pending.get(&t.surface)) {
                chats.insert(id.clone(), chat.clone());
            }
        }
        let out = std::process::Command::new(crate::server::cmux_tui_bin())
            .args(["--session", &self.server.session, "agent", "list", "--json"])
            .output();
        let list = out.ok().and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()).unwrap_or_default();
        for a in list.as_array().into_iter().flatten().filter(|a| a["extra"]["agent"] == "claude") {
            if let (Some(t), Some(s)) = (a["terminal_id"].as_str(), a["extra"]["agent_session_id"].as_str())
                && !s.is_empty()
            {
                chats.insert(t.into(), Chat { agent: "claude".into(), session: s.into(), cwd: None });
            }
        }
        chats
    }

    /// "Use Newest Backup": after going back to an older version, the layouts
    /// from the newest backup made before this start replace the current ones.
    pub fn request_newest_backup(self: &Rc<Self>, win: &Win) {
        let root = backup::root(&self.server.session);
        let Some((dir, snap)) = backup::latest_before(&root, Some(&self.started)) else {
            return self.ask(win, "Use Newest Backup", "There is no backup from before cmux started. Nothing was changed.", &[("ok", "OK", false)], |_| {});
        };
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let body = format!(
            "Replace your workspace layouts with the backup from {name} (UTC)? The current state is backed up first. Workspaces with a running program are left alone."
        );
        let this = self.clone();
        self.ask(win, "Use Newest Backup", &body, &[("cancel", "Cancel", false), ("use", "Use Backup", true)], move |r| {
            if r == "use" {
                this.use_backup(&dir, &snap);
            }
        });
    }

    fn use_backup(self: &Rc<Self>, dir: &std::path::Path, snap: &backup::Snapshot) {
        self.capture_restore_state();
        let scrollback = scrollback_dir(&self.server.session);
        self.maybe_backup(&scrollback, true);
        backup::restore_scrollback(dir, &scrollback);
        let tree = self.tree.borrow().clone();
        let (mut used, mut busy) = (0, 0);
        for Store { subject, keys, layouts } in self.layout_stores() {
            let Some(saved) = backup::layouts_for(snap, &subject) else { continue };
            for key in keys {
                let (Some(want), Some(ws)) = (saved.layouts.get(&key), tree.workspace(&key)) else { continue };
                if layouts.borrow().get(&key).is_some_and(|l| l.outline() == want.outline()) {
                    continue;
                }
                if ws.all_tabs().any(|(_, t)| !t.is_browser() && self.busy_program(t.surface).is_some()) {
                    busy += 1;
                    continue;
                }
                let idle: Vec<String> = ws.all_tabs().filter_map(|(_, t)| t.terminal_id.clone()).collect();
                layouts.borrow_mut().insert(key.clone(), want.clone());
                if let Err(e) = self.rebuild(&key, want) {
                    eprintln!("cmux-linux: rebuilding workspace {key}: {e}");
                    continue;
                }
                for id in idle {
                    let _ = self.server.call("close-terminal", json!({"terminal_id": id}));
                }
                used += 1;
            }
        }
        self.refresh_now();
        eprintln!("cmux-linux: used backup {}: {used} workspaces replaced, {busy} busy and left alone", dir.display());
    }

    /// Every 5 minutes (or now, with `now`), copies layouts and scrollback to
    /// a disk backup.
    fn maybe_backup(&self, scrollback: &std::path::Path, now: bool) {
        thread_local!(static LAST: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) });
        if !now && LAST.get().is_some_and(|t| t.elapsed() < BACKUP_EVERY) {
            return;
        }
        let snap: backup::Snapshot = self
            .layout_stores()
            .into_iter()
            .map(|st| {
                let p = windows::WindowProjection { workspaces: st.keys, layouts: st.layouts.borrow().clone(), ..Default::default() };
                (st.subject, p)
            })
            .collect();
        // Never let an empty state push out good backups.
        if snap.values().all(|p| p.layouts.is_empty()) {
            return;
        }
        LAST.set(Some(std::time::Instant::now()));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if let Err(e) = backup::write(&backup::root(&self.server.session), &backup::stamp(now), &snap, scrollback) {
            eprintln!("cmux-linux: backup: {e}");
        }
    }

    /// The server's saved state lost layouts (bad save, damaged file): take
    /// them from the newest disk backup so the rebuild still has them.
    pub fn fill_from_backup(&self, win_id: &str, proj: &mut windows::WindowProjection) {
        let Some((dir, snap)) = backup::latest(&backup::root(&self.server.session)) else { return };
        let Some(b) = backup::layouts_for(&snap, win_id) else { return };
        let added = windows::fill(proj, b);
        if added > 0 {
            backup::restore_scrollback(&dir, &scrollback_dir(&self.server.session));
            eprintln!("cmux-linux: took {added} layouts from backup {}", dir.display());
        }
    }

    /// The synced set's layouts: the saved projections, then the backup.
    pub fn gather_with_backup(&self, loaded: &[(String, windows::WindowProjection)]) -> BTreeMap<String, SavedLayout> {
        let latest = backup::latest(&backup::root(&self.server.session));
        let layouts = windows::gather_synced(loaded, latest.as_ref().map(|(_, s)| s));
        if let Some((dir, _)) = &latest
            && layouts.keys().any(|k| !loaded.iter().any(|(_, p)| p.layouts.contains_key(k)))
        {
            backup::restore_scrollback(dir, &scrollback_dir(&self.server.session));
            eprintln!("cmux-linux: took layouts from backup {}", dir.display());
        }
        layouts
    }

    /// Recent styled history plus the visible screen, as ANSI bytes.
    fn read_scrollback_ansi(&self, surface: u64) -> Option<Vec<u8>> {
        let first = self.server.call("read-scrollback", json!({"surface": surface, "start": 0, "count": 0})).ok()?;
        let total = first.get("total").and_then(Value::as_u64).unwrap_or(0);
        let mut out = Vec::new();
        let mut start = total.saturating_sub(SCROLLBACK_ROWS);
        while start < total {
            let page = self.server.call("read-scrollback", json!({"surface": surface, "start": start, "count": 1000})).ok()?;
            let rows: Vec<cmux_linux_core::render::Row> =
                serde_json::from_value(page.get("rows").cloned().unwrap_or_default()).unwrap_or_default();
            if rows.is_empty() {
                break;
            }
            start += rows.len() as u64;
            out.extend(cmux_linux_core::render::rows_to_ansi(&rows));
        }
        let screen = self.server.call("read-screen", json!({"surface": surface})).ok()?;
        let text = screen.get("text").and_then(Value::as_str).unwrap_or_default();
        out.extend(text.trim_end().replace('\n', "\r\n").into_bytes());
        out.extend(b"\r\n");
        Some(out)
    }

    /// Rebuilds every shown workspace that lost all its panes.
    pub fn rebuild_lost_layouts(self: &Rc<Self>) {
        let tree = self.tree.borrow().clone();
        let mut jobs = Vec::new();
        for Store { keys, layouts, .. } in self.layout_stores() {
            for (key, saved) in layouts.borrow().iter().filter(|(k, _)| keys.contains(k)) {
                let Some(ws) = tree.workspace(key) else { continue };
                let pty_tabs = ws.all_tabs().filter(|(_, t)| !t.is_browser()).count();
                if restore::needs_rebuild(saved, pty_tabs) {
                    jobs.push((key.clone(), saved.clone()));
                }
            }
        }
        for (key, saved) in jobs {
            if let Err(e) = self.rebuild(&key, &saved) {
                eprintln!("cmux-linux: rebuilding workspace {key}: {e}");
            }
        }
        if !self.windows.borrow().is_empty() {
            self.refresh_now();
        }
    }

    /// Builds `saved` into workspace `key` (also used by layout templates).
    pub fn rebuild_into(self: &Rc<Self>, key: &str, saved: &SavedLayout) -> Result<(), String> {
        self.rebuild(key, saved)
    }

    fn rebuild(self: &Rc<Self>, key: &str, saved: &SavedLayout) -> Result<(), String> {
        // Surviving (browser-only) panes are replaced by the saved layout.
        let leftovers: Vec<u64> =
            self.tree.borrow().workspace(key).map(|w| w.all_tabs().map(|(_, t)| t.surface).collect()).unwrap_or_default();
        for s in leftovers {
            let _ = self.server.call("close-surface", json!({"surface": s}));
        }
        let mut map: HashMap<u64, u64> = HashMap::new(); // old pane -> new pane
        let mut first_surface: HashMap<u64, u64> = HashMap::new(); // old pane -> its first new surface
        for step in saved.plan() {
            match step {
                Step::Root { pane, cwd } => {
                    let mut p = json!({"key": key});
                    if let Some(c) = cwd.filter(|c| std::path::Path::new(c).is_dir()) {
                        p["cwd"] = json!(c);
                    }
                    let v = self.server.call("create-terminal", p)?;
                    let new_pane = v.get("pane").and_then(Value::as_u64).ok_or("create-terminal returned no pane")?;
                    map.insert(pane, new_pane);
                    if let Some(s) = v.get("surface").and_then(Value::as_u64) {
                        first_surface.insert(pane, s);
                    }
                }
                Step::Split { target, dir, pane, cwd: _ } => {
                    let t = *map.get(&target).ok_or("split target missing")?;
                    let d = if dir == SplitDir::Right { "right" } else { "down" };
                    let v = self.server.call("split", json!({"pane": t, "dir": d}))?;
                    let s = v.get("surface").and_then(Value::as_u64).ok_or("split returned no surface")?;
                    self.refresh_now();
                    let new_pane = self.tree.borrow().locate_surface(s).map(|(_, _, p, _)| p.id).ok_or("new pane not found")?;
                    map.insert(pane, new_pane);
                    first_surface.insert(pane, s);
                }
            }
        }
        // Tabs: each pane holds one placeholder shell from the structure
        // steps. Add the saved tabs, then close the placeholder. A terminal
        // tab starts by printing its saved history (so the server terminal
        // itself holds it, for every client) and then runs the user's shell.
        let dir = scrollback_dir(&self.server.session);
        for p in &saved.panes {
            let (Some(&new_pane), Some(&placeholder)) = (map.get(&p.id), first_surface.get(&p.id)) else { continue };
            for t in &p.tabs {
                let chat = t.chat.as_ref().filter(|c| c.agent == "claude");
                let cwd = chat.and_then(|c| c.cwd.clone()).or_else(|| t.cwd.clone()).filter(|c| std::path::Path::new(c).is_dir());
                let surface = if t.kind == "browser" {
                    let url = t.url.clone().unwrap_or_else(|| "about:blank".into());
                    self.server.call("new-browser-tab", json!({"url": url, "pane": new_pane}))?.get("surface").and_then(Value::as_u64)
                } else {
                    let file = t.terminal.as_ref().map(|o| dir.join(format!("{o}.ansi"))).filter(|f| f.is_file());
                    let mut params = if file.is_none() && chat.is_none() {
                        json!({"pane": new_pane, "argv": [std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())]})
                    } else {
                        let history = file.map_or("/dev/null".into(), |f| f.to_string_lossy().into_owned());
                        let session = chat.map_or("", |c| c.session.as_str());
                        json!({"pane": new_pane, "argv": ["/bin/bash", "-c", RESTORED_TAB, history, session]})
                    };
                    if let Some(c) = cwd {
                        params["cwd"] = json!(c);
                    }
                    let surface = self.server.call("run", params)?.get("surface").and_then(Value::as_u64);
                    if let (Some(surface), Some(chat)) = (surface, chat) {
                        self.pending_chats.borrow_mut().insert(surface, chat.clone());
                    }
                    surface
                };
                if let (Some(surface), Some(name)) = (surface, &t.name) {
                    let _ = self.server.call("rename-surface", json!({"surface": surface, "name": name}));
                }
            }
            self.refresh_now();
            self.close_surface_and_terminal(placeholder);
        }
        self.refresh_now();
        // Ratios by shape, then zoom.
        let rebuilt: Option<Layout> = self.tree.borrow().workspace(key).and_then(|w| w.main_screen()).and_then(|s| s.layout.clone());
        if let Some(r) = rebuilt {
            for (split, ratio) in saved.ratios_for(&r) {
                self.set_split_ratio(split, ratio);
            }
        }
        if let Some(z) = saved.zoomed.and_then(|z| map.get(&z)) {
            let _ = self.server.call("zoom-pane", json!({"pane": z, "mode": "on"}));
        }
        eprintln!("cmux-linux: rebuilt workspace {key} ({} panes)", map.len());
        Ok(())
    }

    /// Periodic capture so a crash or reboot loses at most 20 s.
    pub fn start_restore_capture(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_secs(20), move || match this.upgrade() {
            Some(app) => {
                app.capture_restore_state();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }
}

