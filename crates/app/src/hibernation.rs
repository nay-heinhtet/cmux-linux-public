//! Wakes hibernated agents when their tab comes on screen (Mac: visiting a
//! hibernated tab resumes it). Hibernation itself is `cmux agent hibernate`;
//! the records are the shared `hibernated` projection it writes.

use crate::app::App;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::rc::Rc;

impl App {
    pub fn sync_hibernation(&self) {
        let v = self
            .server
            .call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": "hibernated"}))
            .ok();
        let set: HashSet<u64> = v
            .as_ref()
            .and_then(|v| v.get("projection"))
            .and_then(Value::as_object)
            .map(|m| m.keys().filter_map(|k| k.parse().ok()).collect())
            .unwrap_or_default();
        self.waking.borrow_mut().retain(|s| set.contains(s));
        *self.hibernated.borrow_mut() = set;
    }

    /// Surfaces a window shows right now: each visible workspace's panes'
    /// selected tabs.
    fn on_screen_surfaces(&self) -> Vec<u64> {
        let tree = self.tree.borrow();
        let mut out = Vec::new();
        for w in self.windows.borrow().iter() {
            let Some(key) = w.selected.borrow().clone() else { continue };
            let Some(ws) = tree.workspace(&key) else { continue };
            let Some(sc) = ws.main_screen() else { continue };
            for p in &sc.panes {
                let chosen = w.selected_tab.borrow().get(&p.id).copied().filter(|s| p.tabs.iter().any(|t| t.surface == *s));
                if let Some(s) = chosen.or_else(|| p.tabs.get(p.active_tab).map(|t| t.surface)) {
                    out.push(s);
                }
            }
        }
        out
    }

    pub fn wake_visible_hibernated(self: &Rc<Self>) {
        if self.hibernated.borrow().is_empty() {
            return;
        }
        for s in self.on_screen_surfaces() {
            if self.hibernated.borrow().contains(&s) && self.waking.borrow_mut().insert(s) {
                self.wake_surface(s);
            }
        }
    }

    /// Runs `cmux agent wake` (it verifies the resume and posts a
    /// notification if the agent does not report back).
    pub fn wake_surface(&self, surface: u64) {
        self.run_cli(&["agent", "wake", &format!("surface:{surface}")]);
    }

    /// Runs this session's `cmux` CLI (installed next to the app) in the
    /// background.
    pub fn run_cli(&self, args: &[&str]) {
        let exe = std::path::PathBuf::from(crate::self_exe());
        let cli = exe.parent().map(|d| d.join("cmux")).filter(|p| p.is_file()).unwrap_or_else(|| "cmux".into());
        let mut c = std::process::Command::new(cli);
        c.args(["--session", &self.server.session]).args(args).stdout(std::process::Stdio::null());
        match c.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(e) => eprintln!("cmux-linux: cannot run cmux {args:?}: {e}"),
        }
    }

    pub fn register_chief(self: &Rc<Self>) {
        self.extra_actions.borrow_mut().insert("openChief".into(), Rc::new(|app, _, _| app.run_cli(&["chief", "open"])));
    }
}

/// Routine hibernation settings (`[agent_hibernation]` in config.toml, Mac
/// `terminal.agentHibernation`). Off by default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Routine {
    pub enabled: bool,
    pub idle_seconds: u64,
    pub max_live: usize,
}

impl Routine {
    pub fn from_settings(t: &toml::Table) -> Self {
        let s = cmux_linux_core::settings::Settings(t.clone());
        Routine {
            enabled: s.bool("terminal.agentHibernation.enabled"),
            idle_seconds: s.int("terminal.agentHibernation.idleSeconds") as u64,
            max_live: s.int("terminal.agentHibernation.maxLiveTerminals") as usize,
        }
    }
}

/// Which live idle agents to hibernate: the oldest-idle off-screen ones,
/// just enough to get back to `max_live`. Each candidate must have been
/// quiet for the idle window plus a 60 s confirmation window.
/// `agents` is (surface, idle, updated_at_ms, on_screen).
pub fn routine_picks(r: Routine, agents: &[(u64, bool, u64, bool)], now_ms: u64) -> Vec<u64> {
    if !r.enabled || agents.len() <= r.max_live {
        return Vec::new();
    }
    let quiet_ms = (r.idle_seconds + 60) * 1000;
    let mut c: Vec<_> = agents.iter().filter(|(_, idle, at, vis)| *idle && !*vis && now_ms.saturating_sub(*at) >= quiet_ms).collect();
    c.sort_by_key(|(_, _, at, _)| *at);
    c.into_iter().take(agents.len() - r.max_live).map(|(s, ..)| *s).collect()
}

impl App {
    pub fn start_routine_hibernation(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        gtk::glib::timeout_add_seconds_local(15, move || {
            let Some(app) = this.upgrade() else { return gtk::glib::ControlFlow::Break };
            let r = Routine::from_settings(&app.settings.borrow());
            if r.enabled {
                app.routine_pass(r);
            }
            gtk::glib::ControlFlow::Continue
        });
    }

    fn routine_pass(self: &Rc<Self>, r: Routine) {
        let out = std::process::Command::new(crate::server::cmux_tui_bin()).args(["--session", &self.server.session, "agent", "list", "--json"]).output();
        let Ok(list) = out.map(|o| serde_json::from_slice::<Value>(&o.stdout).unwrap_or(Value::Null)) else { return };
        let on_screen: HashSet<u64> = self.on_screen_surfaces().into_iter().collect();
        let tree = self.tree.borrow().clone();
        let by_terminal: std::collections::HashMap<String, u64> = tree
            .workspaces
            .iter()
            .flat_map(|w| w.all_tabs().filter_map(|(_, t)| t.terminal_resource_id.clone().map(|id| (id, t.surface))))
            .collect();
        let agents: Vec<(u64, bool, u64, bool)> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["extra"]["agent"] == "claude")
            .filter_map(|a| {
                let s = *by_terminal.get(a["terminal_id"].as_str()?)?;
                let at = a["updated_at_ms"].as_str().and_then(|x| x.parse().ok()).or(a["updated_at_ms"].as_u64()).unwrap_or(0);
                Some((s, a["state"] == "idle", at, on_screen.contains(&s)))
            })
            .collect();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        for s in routine_picks(r, &agents, now) {
            let exe = std::path::PathBuf::from(crate::self_exe());
            let cli = exe.parent().map(|d| d.join("cmux")).filter(|p| p.is_file()).unwrap_or_else(|| "cmux".into());
            if let Ok(mut child) = std::process::Command::new(cli).args(["--session", &self.server.session, "agent", "hibernate", &format!("surface:{s}")]).stdout(std::process::Stdio::null()).spawn() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_oldest_idle_background_over_limit() {
        let r = Routine { enabled: true, idle_seconds: 5, max_live: 2 };
        let now = 1_000_000;
        // (surface, idle, updated, on_screen)
        let a = [(1, true, 100_000, false), (2, true, 50_000, false), (3, false, 10_000, false), (4, true, 990_000, false), (5, true, 1_000, true)];
        // 5 live, limit 2: up to 3 picks; 3 is busy, 4 too recent, 5 on screen.
        assert_eq!(routine_picks(r, &a, now), vec![2, 1]);
        assert!(routine_picks(Routine { enabled: false, ..r }, &a, now).is_empty());
        assert!(routine_picks(Routine { max_live: 12, ..r }, &a, now).is_empty());
    }
}
