//! First-run offer to install agent hooks (`cmux agent hook install`).

use crate::app::App;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::hooks::{self, HookStatus};
use std::rc::Rc;

fn flag_path() -> std::path::PathBuf {
    cmux_linux_core::state::state_dir().join("hooks-offered")
}

impl App {
    pub fn hook_status(&self) -> Option<HookStatus> {
        let out = std::process::Command::new(crate::server::cmux_tui_bin())
            .args(["--json", "agent", "hook", "status"])
            .output()
            .ok()?;
        hooks::parse_status(&String::from_utf8_lossy(&out.stdout))
    }

    /// Shows the offer once per user; later from the menu.
    pub fn maybe_offer_hooks(self: &Rc<Self>, win: &Rc<Win>) {
        if flag_path().exists() || std::env::var_os("CMUX_LINUX_NO_ONBOARDING").is_some() {
            return;
        }
        let _ = std::fs::create_dir_all(cmux_linux_core::state::state_dir());
        let _ = std::fs::write(flag_path(), b"1");
        self.show_hook_dialog(win);
    }

    pub fn show_hook_dialog(self: &Rc<Self>, win: &Rc<Win>) {
        let status = self.hook_status();
        let detected = hooks::detect(&std::env::var("PATH").unwrap_or_default());
        let state_of = |id: &str| {
            status
                .as_ref()
                .and_then(|s| s.providers.iter().find(|p| p.provider == id))
                .map(|p| p.state.clone())
                .unwrap_or_else(|| "unknown".into())
        };
        let d = adw::AlertDialog::new(
            Some("Connect Your Coding Agents"),
            Some("cmux installs hooks so agents report when they are working, waiting for you, or done. That drives the pane rings, the notification panel and the sidebar. Restart running agents afterwards."),
        );
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let mut checks = Vec::new();
        let mut shown: Vec<&str> = detected.clone();
        if !shown.contains(&"claude") {
            shown.insert(0, "claude");
        }
        for id in shown {
            let state = state_of(id);
            let row = adw::ActionRow::new();
            row.set_title(hooks::display_name(id));
            let on_path = detected.contains(&id);
            row.set_subtitle(&match (state.as_str(), on_path) {
                ("installed", _) => "Installed".to_string(),
                (_, false) => "Not found on PATH".to_string(),
                (s, true) => format!("Not installed ({s})"),
            });
            let check = gtk::CheckButton::new();
            check.set_active(state != "installed" && on_path);
            check.set_sensitive(state != "installed");
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            list.append(&row);
            checks.push((id.to_string(), check));
        }
        d.set_extra_child(Some(&list));
        d.add_response("later", "Not Now");
        d.add_response("install", "Install Hooks");
        d.set_response_appearance("install", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("install"));
        d.set_close_response("later");
        let this = Rc::downgrade(self);
        let w = Rc::downgrade(win);
        let checks2 = checks.clone();
        d.connect_response(None, move |_, r| {
            if r != "install" {
                return;
            }
            let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) else { return };
            let chosen: Vec<String> = checks2.iter().filter(|(_, c)| c.is_active()).map(|(id, _)| id.clone()).collect();
            app.install_hooks(&win, &chosen);
        });
        *self.hook_checks.borrow_mut() = checks;
        d.present(Some(&win.window));
        *self.hook_dialog.borrow_mut() = Some(d);
    }

    pub fn install_hooks(self: &Rc<Self>, win: &Rc<Win>, providers: &[String]) {
        if providers.is_empty() {
            return;
        }
        let mut cmd = std::process::Command::new(crate::server::cmux_tui_bin());
        cmd.args(["agent", "hook", "install"]).args(providers);
        let msg = match cmd.output() {
            Ok(o) if o.status.success() => {
                format!("Installed hooks for {}. Restart running agents to pick them up.", providers.iter().map(|p| hooks::display_name(p)).collect::<Vec<_>>().join(", "))
            }
            Ok(o) => format!("Hook install failed: {}", String::from_utf8_lossy(&o.stderr).trim()),
            Err(e) => format!("Hook install failed: {e}"),
        };
        let t = adw::Toast::new(&msg);
        win.toasts.add_toast(t);
    }

    /// Test hook: tick exactly `ids` in the open dialog, then press Install.
    pub fn answer_hook_dialog(self: &Rc<Self>, ids: &[&str]) {
        for (id, c) in self.hook_checks.borrow().iter() {
            c.set_active(ids.contains(&id.as_str()));
        }
        if let Some(d) = self.hook_dialog.borrow_mut().take() {
            d.emit_by_name::<()>("response", &[&"install"]);
            d.force_close();
        }
    }
}
