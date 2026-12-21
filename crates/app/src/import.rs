//! Browser import (Mac Settings > Browser > Import, `browser.import`):
//! cookies from an installed Chromium-family browser profile into this app's
//! browser profile, so sites signed in there open signed in here.

use crate::app::App;
use crate::window::Win;
use cmux_linux_core::cookies;
use std::rc::Rc;

fn config_root() -> std::path::PathBuf {
    std::env::var_os("CMUX_LINUX_BROWSER_CONFIG_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| cmux_linux_core::state::home().join(".config"))
}

impl App {
    /// `query` is "browser[/profile]" (case-insensitive prefix match, e.g.
    /// "chrome" or "chrome/Profile 1"); `domains` limits hosts.
    pub fn import_browser_cookies(self: &Rc<Self>, win: &Rc<Win>, query: &str, domains: Vec<String>) {
        let all = cookies::profiles(&config_root());
        let (bq, pq) = query.split_once('/').map(|(b, p)| (b.to_lowercase(), Some(p.to_lowercase()))).unwrap_or((query.to_lowercase(), None));
        let pick = all.iter().find(|p| {
            (bq.is_empty() || p.browser.to_lowercase().contains(&bq) || p.keyring_app.contains(&bq)) && pq.as_ref().is_none_or(|q| p.profile.to_lowercase() == *q)
        });
        let toast = |win: &Rc<Win>, msg: &str| {
            eprintln!("cmux-linux: import: {msg}");
            win.toasts.add_toast(adw::Toast::new(msg));
        };
        let Some(profile) = pick.cloned() else {
            let names: Vec<String> = all.iter().map(|p| format!("{}/{}", p.browser, p.profile)).collect();
            toast(win, &format!("No browser profile matches \"{query}\" (found: {})", if names.is_empty() { "none".into() } else { names.join(", ") }));
            return;
        };
        let (cookies, failed) = match cookies::read_cookies(&profile, &domains) {
            Ok(c) => c,
            Err(e) => return toast(win, &format!("Import from {} failed: {e}", profile.browser)),
        };
        let label = format!("{} ({})", profile.browser, profile.profile);
        let w = Rc::downgrade(win);
        crate::cef_host::import_cookies(&self.server.session, cookies, move |r| {
            let Some(win) = w.upgrade() else { return };
            let msg = match r {
                Ok(n) if failed > 0 => format!("Imported {n} cookies from {label}; {failed} could not be decrypted"),
                Ok(n) => format!("Imported {n} cookies from {label}"),
                Err(e) => format!("Import from {label} failed: {e}"),
            };
            toast(&win, &msg);
        });
    }

    pub fn register_import(self: &Rc<Self>) {
        self.extra_actions.borrow_mut().insert("importBrowserData".into(), Rc::new(|app, win, _| app.import_browser_cookies(win, "", Vec::new())));
    }
}
