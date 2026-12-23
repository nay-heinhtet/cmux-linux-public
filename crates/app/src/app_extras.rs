//! App-level extras: About with licenses, Send Feedback, Install the
//! `cmux` command, Show/Hide All Windows, Reopen Previous Session.

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use std::rc::Rc;

/// Where users of this port report problems; never the upstream tracker.
pub const REPO: &str = "https://github.com/nay-heinhtet/cmux-linux-public";

impl App {
    /// Mac About window (`Sources/App/About`, `AboutLicenseContent`).
    pub fn show_about(&self) {
        let d = adw::AboutDialog::new();
        d.set_application_name("cmux-linux");
        d.set_comments("Unofficial Linux port of cmux. Not made, supported or endorsed by Manaflow, Inc.");
        d.set_application_icon("com.cmuxterm.CmuxLinux");
        d.set_version(&format!("{} (unofficial Linux port)", cmux_linux_core::update::BASE_VERSION));
        d.set_developer_name("nay-heinhtet");
        d.set_copyright("© 2026 nay-heinhtet\n© 2024-present Manaflow, Inc. (cmux)");
        d.set_website(REPO);
        d.add_acknowledgement_section(Some("Based on cmux by"), &["Manaflow, Inc. https://cmux.com"]);
        d.set_issue_url(&format!("{REPO}/issues/new"));
        d.set_license_type(gtk::License::Gpl30);
        d.add_legal_section("cmux", None, gtk::License::Custom, Some(include_str!("../resources/LICENSE")));
        d.add_legal_section(&tr("Third-Party Licenses"), None, gtk::License::Custom, Some(include_str!("../resources/THIRD_PARTY_LICENSES.md")));
        d.add_legal_section("Math view and themes", None, gtk::License::Custom, Some(include_str!("../resources/THIRD_PARTY_LICENSES_LINUX.md")));
        d.add_legal_section(
            "Linux port",
            None,
            gtk::License::Custom,
            Some("Built with gtk4-rs, libadwaita-rs, vte4-rs (MIT), CEF and cef-rs (BSD-3-Clause), serde, toml, rusqlite (MIT/Apache-2.0)."),
        );
        let parent = self.windows.borrow().iter().find(|w| w.window.is_active()).or(self.windows.borrow().first()).map(|w| w.window.clone());
        d.present(parent.as_ref());
    }

    pub fn send_feedback(&self) {
        crate::app::open_uri(&format!("{REPO}/issues/new"));
    }

    /// Mac `CmuxCLIPathInstaller`: puts `cmux` on PATH (~/.local/bin).
    pub fn install_cli(&self, win: &Rc<Win>) {
        let msg = match install_cli_at(&cmux_linux_core::state::home().join(".local/bin/cmux")) {
            Ok(p) => format!("{} {}", tr("Installed"), p),
            Err(e) => format!("{}: {e}", tr("Could not install the cmux command")),
        };
        win.toasts.add_toast(adw::Toast::new(&msg));
    }

    /// Mac Show/Hide All Windows (a global hotkey there; on Wayland bind
    /// `cmux app toggle-windows` in the desktop's shortcut settings).
    pub fn toggle_windows(&self) {
        let wins = self.windows.borrow();
        let any_visible = wins.iter().any(|w| w.window.is_visible() && !w.window.is_suspended());
        for w in wins.iter() {
            if any_visible {
                w.window.set_visible(false);
            } else {
                w.window.set_visible(true);
                w.window.present();
            }
        }
    }

    pub fn register_app_extras(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("sendFeedback".into(), Rc::new(|app, _, _| app.send_feedback()));
        ex.insert("showHideAllWindows".into(), Rc::new(|app, _, _| app.toggle_windows()));
        // Windows are restored at every launch (feature 11), so this
        // re-applies the last saved windows file.
        ex.insert("reopenPreviousSession".into(), Rc::new(|app, win, _| {
            app.refresh_now();
            win.toasts.add_toast(adw::Toast::new(&tr("The previous session is restored at launch")));
        }));
    }
}

/// Writes a launcher that runs this build's `cmux`, unless one is there.
pub fn install_cli_at(dest: &std::path::Path) -> Result<String, String> {
    let exe = std::path::PathBuf::from(crate::self_exe());
    let cli = exe.with_file_name("cmux");
    if !cli.exists() {
        return Err(format!("{} not found", cli.display()));
    }
    if let Ok(cur) = std::fs::read_to_string(dest) {
        if cur.contains("cmux launcher") || cur.contains("cmux-linux launcher") {
            return Ok(format!("{} (already installed)", dest.display()));
        }
        return Err(format!("{} already exists", dest.display()));
    }
    std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(dest, format!("#!/bin/sh\n# cmux-linux launcher\nexec '{}' \"$@\"\n", cli.display())).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    Ok(dest.display().to_string())
}
