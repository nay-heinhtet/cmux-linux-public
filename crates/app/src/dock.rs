//! The Dock shell: one per window, owned by the server so that it outlives the
//! app. All of them sit in one workspace the app never shows.

use crate::app::{App, new_id};
use crate::window::Win;
use cmux_linux_core::model::{DOCK_WORKSPACE, Tab};
use serde_json::{Value, json};
use std::rc::Rc;

fn tab_name(win_id: &str) -> String {
    format!("dock:{win_id}")
}

impl App {
    /// The window's live Dock shell, if it has one.
    pub fn dock_tab(&self, win_id: &str) -> Option<Tab> {
        let name = tab_name(win_id);
        self.tree.borrow().dock_tabs().find(|t| !t.dead && t.name.as_deref() == Some(&name)).cloned()
    }

    /// The window's Dock shell, started in `cwd` when there is none.
    pub fn ensure_dock_shell(self: &Rc<Self>, win_id: &str, cwd: Option<String>) -> Option<Tab> {
        if let Some(t) = self.dock_tab(win_id) {
            return Some(t);
        }
        let held = self.tree.borrow().dock.first().map(|(_, w)| (w.key.clone(), w.main_screen().and_then(|s| s.panes.first()).map(|p| p.id)));
        let (key, pane) = match held {
            Some(h) => h,
            None => {
                let made = self.server.call("create-workspace", json!({"name": DOCK_WORKSPACE, "origin": self.origin, "mutation_id": new_id()}));
                (made.ok()?.get("key")?.as_str()?.to_string(), None)
            }
        };
        let (cmd, mut params) = match pane {
            Some(p) => ("new-tab", json!({"pane": p})),
            None => ("create-terminal", json!({"key": key})),
        };
        if let Some(c) = cwd.filter(|c| std::path::Path::new(c).is_dir()) {
            params["cwd"] = json!(c);
        }
        let surface = self.server.call(cmd, params).ok()?.get("surface").and_then(Value::as_u64)?;
        let _ = self.server.call("rename-surface", json!({"surface": surface, "name": tab_name(win_id)}));
        self.refresh_now();
        self.dock_tab(win_id)
    }

    /// Ends the window's Dock shell and whatever runs in it.
    pub fn end_dock_shell(self: &Rc<Self>, win_id: &str) {
        let Some(t) = self.dock_tab(win_id) else { return };
        self.forget_dock_view(win_id);
        let _ = self.server.call("close-surface", json!({"surface": t.surface}));
        if let Some(id) = t.terminal_id {
            let _ = self.server.call("close-terminal", json!({"terminal_id": id}));
        }
        self.refresh_now();
    }

    /// Closing one window (not Quit) ends its Dock shell, asking first when a
    /// program runs in it. True keeps the window open for now.
    pub fn hold_window_close(self: &Rc<Self>, win_id: &str) -> bool {
        // The last window is restored on the next launch, so its shell stays.
        if self.is_quitting() || self.windows.borrow().len() <= 1 {
            return false;
        }
        let Some(tab) = self.dock_tab(win_id) else { return false };
        let Some(program) = self.busy_program(tab.surface) else {
            self.end_dock_shell(win_id);
            return false;
        };
        let Some(win) = self.win(win_id) else { return false };
        let (this, id) = (self.clone(), win_id.to_string());
        let body = format!("Its Dock shell is still running {program}.");
        self.ask(&win.clone(), "Close Window?", &body, &[("cancel", "Cancel", false), ("close", "Close", true)], move |r| {
            if r == "close" {
                this.end_dock_shell(&id);
                if let Some(w) = this.win(&id) {
                    Win::close(&w);
                }
            }
        });
        true
    }
}
