//! Settings (Mac `Sources/Settings`, `CmuxSettingsFileStore+Live`): a
//! Settings window over config.toml, live reload when the file changes,
//! and the parts that act on settings (quit and close confirmations,
//! appearance, language, update checks, account sign-in).

use crate::app::{App, settings_path};
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::{
    account,
    settings::{self as st, Kind, SetValue, Settings},
    update,
};
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

thread_local! {
    static CFG: RefCell<Settings> = RefCell::new(Settings::default());
    static MONITOR: RefCell<Option<gio::FileMonitor>> = const { RefCell::new(None) };
}

thread_local! {
    /// Workspace key -> its folder, from the sidebar poller (for `{activeDirectory}`).
    static DIRS: RefCell<std::collections::HashMap<String, String>> = RefCell::new(Default::default());
}

pub fn set_workspace_dir(key: &str, dir: Option<&str>) {
    DIRS.with(|d| match dir {
        Some(x) => {
            d.borrow_mut().insert(key.to_string(), x.to_string());
        }
        None => {
            d.borrow_mut().remove(key);
        }
    });
}

/// The sidebar shows `~/…`; callers get a real folder or nothing.
pub fn workspace_dir(key: &str) -> Option<String> {
    let d = DIRS.with(|d| d.borrow().get(key).cloned())?;
    let home = cmux_linux_core::state::home();
    let full = match d.strip_prefix('~') {
        Some(rest) => format!("{}{rest}", home.display()),
        None => d,
    };
    std::path::Path::new(&full).is_dir().then_some(full)
}

/// The sidebar's display form of a workspace folder (for titles).
pub fn workspace_dir_label(key: &str) -> Option<String> {
    DIRS.with(|d| d.borrow().get(key).cloned())
}

/// The current settings (cheap clone of a small table).
pub fn cfg() -> Settings {
    CFG.with(|c| c.borrow().clone())
}

impl App {
    pub fn cfg(&self) -> Settings {
        cfg()
    }

    /// Watches config.toml's folder (saves replace the file) and reapplies.
    pub fn watch_settings(self: &Rc<Self>) {
        let path = settings_path();
        let Some(dir) = path.parent() else { return };
        let _ = std::fs::create_dir_all(dir);
        let Ok(m) = gio::File::for_path(dir).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, None::<&gio::Cancellable>) else { return };
        let name = path.file_name().map(|n| n.to_os_string());
        let this = Rc::downgrade(self);
        let pending = Rc::new(std::cell::Cell::new(false));
        m.connect_changed(move |_, f, other, _| {
            let hit = |x: Option<&gio::File>| x.and_then(|x| x.basename()).map(|b| b.into_os_string()) == name;
            if !(hit(Some(f)) || hit(other)) || pending.replace(true) {
                return;
            }
            let (this, pending) = (this.clone(), pending.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
                pending.set(false);
                if let Some(app) = this.upgrade() {
                    app.load_settings();
                    app.apply_settings();
                }
            });
        });
        MONITOR.with(|s| *s.borrow_mut() = Some(m));
    }

    /// Applies every setting that has a live effect.
    pub fn apply_settings(self: &Rc<Self>) {
        let s = Settings(self.settings.borrow().clone());
        CFG.with(|c| *c.borrow_mut() = s.clone());
        adw::StyleManager::default().set_color_scheme(match s.str("app.appearance").as_str() {
            "light" => adw::ColorScheme::ForceLight,
            "dark" => adw::ColorScheme::ForceDark,
            _ => adw::ColorScheme::Default,
        });
        crate::i18n::set_language(&s.str("app.language"));
        crate::terminal::set_copy_on_select(s.bool("terminal.copyOnSelect"));
        crate::cef_host::set_search(&s.str("browser.defaultSearchEngine"), &s.str("browser.customSearchEngineURLTemplate"));
        let hide_close = s.bool("app.hideTabCloseButton");
        fn walk(w: &gtk::Widget, show: bool) {
            if w.has_css_class("cmux-tab-close") {
                w.set_visible(show);
            }
            let mut c = w.first_child();
            while let Some(x) = c {
                walk(&x, show);
                c = x.next_sibling();
            }
        }
        for w in self.windows.borrow().iter() {
            walk(w.window.upcast_ref(), !hide_close);
        }
        self.rerender();
        self.refresh_sidebars();
        let tree = self.tree.borrow().clone();
        for w in self.windows.borrow().iter() {
            w.show_selected(&tree);
        }
    }

    /// Mac `app.confirmQuit`: always, dirty-only (an agent is working or
    /// waiting), or never.
    pub fn request_quit(self: &Rc<Self>) {
        let busy = self.meta.borrow().agents.values().any(|s| s == "working" || s == "blocked");
        let ask = match cfg().str("app.confirmQuit").as_str() {
            "never" => false,
            "dirty-only" => busy,
            _ => true,
        };
        let win = self.windows.borrow().iter().find(|w| w.window.is_active()).or(self.windows.borrow().first()).cloned();
        match win {
            Some(w) if ask => {
                let stops = cfg().bool("app.quitStopsServer");
                let body = match (busy, stops) {
                    (true, true) => tr("An agent is still working. Quitting ends every terminal and agent."),
                    (false, true) => tr("Quitting ends every terminal and agent."),
                    (true, false) => tr("An agent is still working. Terminals keep running in the cmux server."),
                    (false, false) => tr("Terminals keep running in the cmux server."),
                };
                let this = self.clone();
                self.ask(&w, &tr("Quit cmux?"), &body, &[("cancel", &tr("Cancel"), false), ("quit", &tr("Quit"), true)], move |r| {
                    if r == "quit" {
                        this.quit();
                    }
                });
            }
            _ => self.quit(),
        }
    }

    /// Mac `app.warnBeforeClosingWorkspace`.
    pub fn request_close_workspace(self: &Rc<Self>, win: &Win, key: &str) {
        if !cfg().bool("app.warnBeforeClosingWorkspace") {
            return self.close_workspace(key);
        }
        let name = self.tree.borrow().workspace(key).map(|w| w.display_name()).unwrap_or_default();
        let (this, key) = (self.clone(), key.to_string());
        self.ask(win, &format!("{} “{name}”?", tr("Close Workspace")), &tr("Its terminals will be closed."), &[("cancel", &tr("Cancel"), false), ("close", &tr("Close"), true)], move |r| {
            if r == "close" {
                this.close_workspace(&key);
            }
        });
    }

    // ---- Settings window ----

    pub fn show_settings(self: &Rc<Self>, win: &Rc<Win>) {
        let dialog = adw::PreferencesDialog::new();
        dialog.set_title(&tr("Settings"));
        dialog.set_search_enabled(true);
        let s = cfg();
        let mut pages: Vec<(&str, adw::PreferencesPage, adw::PreferencesGroup)> = Vec::new();
        for sp in st::SPECS {
            if !pages.iter().any(|(p, ..)| *p == sp.page) {
                let page = adw::PreferencesPage::new();
                page.set_title(&tr(sp.page));
                page.set_icon_name(Some(match sp.page {
                    "General" => "preferences-system-symbolic",
                    "Sidebar" => "sidebar-show-symbolic",
                    "Terminal" => "utilities-terminal-symbolic",
                    "Notifications" => "preferences-system-notifications-symbolic",
                    "Browser" => "web-browser-symbolic",
                    "Chief" => "user-info-symbolic",
                    _ => "software-update-available-symbolic",
                }));
                let group = adw::PreferencesGroup::new();
                page.add(&group);
                pages.push((sp.page, page, group));
            }
            let group = &pages.iter().find(|(p, ..)| *p == sp.page).unwrap().2;
            group.add(&setting_row(sp, &s));
        }
        for (name, page, _) in &pages {
            if *name == "Updates" {
                page.add(&self.updates_group(win));
            }
            dialog.add(page);
        }
        dialog.add(&self.account_page());
        let foot = adw::PreferencesGroup::new();
        foot.set_description(Some(&format!("{} {}", tr("Saved to"), settings_path().display())));
        if let Some((_, p, _)) = pages.first() {
            p.add(&foot);
        }
        dialog.present(Some(&win.window));
    }

    fn updates_group(self: &Rc<Self>, win: &Rc<Win>) -> adw::PreferencesGroup {
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::new();
        row.set_title(&format!("cmux {} ({})", update::BASE_VERSION, tr("Linux port")));
        row.set_subtitle(&format!("{} github.com/{}", tr("Releases from"), update::REPOSITORY));
        let b = gtk::Button::with_label(&tr("Check Now"));
        b.set_valign(gtk::Align::Center);
        let (this, w) = (self.clone(), win.clone());
        b.connect_clicked(move |_| this.check_updates(Some(w.clone())));
        row.add_suffix(&b);
        g.add(&row);
        g
    }

    fn account_page(self: &Rc<Self>) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::new();
        page.set_title(&tr("Account"));
        page.set_icon_name(Some("avatar-default-symbolic"));
        let g = adw::PreferencesGroup::new();
        g.set_description(Some(&tr("Sign in to cmux to use Cloud, Devices, Mobile and Hive. Sign-in happens on cmux.com in your browser.")));
        let row = adw::ActionRow::new();
        let tokens = account::load();
        match tokens.as_ref().and_then(|t| account::identity(&t.access)) {
            Some((who, _)) => {
                row.set_title(&who);
                row.set_subtitle(&tr("Signed in"));
            }
            None if tokens.is_some() => row.set_title(&tr("Signed in")),
            None => row.set_title(&tr("Not signed in")),
        }
        let b = gtk::Button::with_label(&tr(if tokens.is_some() { "Sign Out" } else { "Sign In…" }));
        b.set_valign(gtk::Align::Center);
        let signed_in = tokens.is_some();
        let this = self.clone();
        b.connect_clicked(move |b| {
            if signed_in {
                account::sign_out();
                b.set_sensitive(false);
                this.toast_all(&tr("Signed out"));
            } else {
                this.start_sign_in();
            }
        });
        row.add_suffix(&b);
        g.add(&row);
        let cloud = adw::ActionRow::new();
        cloud.set_title(&tr("Cloud, Devices, Mobile, Hive"));
        cloud.set_subtitle(&tr("Not available on Linux yet: they need a signed-in cmux account and plan (see PARITY.md)."));
        g.add(&cloud);
        page.add(&g);
        page
    }

    /// Opens the cmux.com sign-in page; the browser comes back through
    /// `cmux://auth-callback`, handled by `cmux auth callback`.
    pub fn start_sign_in(&self) {
        let state = uuid::Uuid::new_v4().to_string();
        let p = account::pending_state_path();
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(&p, &state);
        crate::app::open_uri(&account::sign_in_url(&state));
    }

    pub fn toast_all(&self, text: &str) {
        for w in self.windows.borrow().iter() {
            w.toasts.add_toast(adw::Toast::new(text));
        }
    }

    // ---- updates ----

    /// Checks GitHub releases. `report` shows the result even when up to date.
    pub fn check_updates(self: &Rc<Self>, report: Option<Rc<Win>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(update::fetch_latest(&std::env::var("CMUX_LINUX_UPDATE_REPO").unwrap_or_else(|_| update::REPOSITORY.into())));
        });
        let this = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(200), move || {
            let Ok(res) = rx.try_recv() else { return glib::ControlFlow::Continue };
            let Some(app) = this.upgrade() else { return glib::ControlFlow::Break };
            match res {
                Ok(r) if update::is_newer(update::BASE_VERSION, &r.tag) => {
                    eprintln!("cmux-linux: update: {} is available ({})", r.tag, r.url);
                    let w = report.clone().or_else(|| app.windows.borrow().first().cloned());
                    if let Some(w) = w {
                        let t = adw::Toast::new(&format!("cmux {} {}", r.tag.trim_start_matches('v'), tr("is available")));
                        t.set_button_label(Some(&tr("Release Notes")));
                        let url = r.linux_asset.clone().filter(|_| false).unwrap_or(r.url.clone());
                        t.connect_button_clicked(move |_| crate::app::open_uri(&url));
                        t.set_timeout(0);
                        w.toasts.add_toast(t);
                    }
                }
                Ok(r) => {
                    eprintln!("cmux-linux: update: up to date (latest {})", r.tag);
                    if let Some(w) = &report {
                        w.toasts.add_toast(adw::Toast::new(&format!("{} ({} {})", tr("cmux is up to date"), tr("latest"), r.tag)));
                    }
                }
                Err(e) => {
                    eprintln!("cmux-linux: update check failed: {e}");
                    if let Some(w) = &report {
                        w.toasts.add_toast(adw::Toast::new(&format!("{}: {e}", tr("Update check failed"))));
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    /// Daily background check while `updates.automaticallyCheck` is on.
    pub fn start_update_checks(self: &Rc<Self>) {
        if std::env::var_os("CMUX_LINUX_NO_UPDATE_CHECK").is_some() {
            return;
        }
        let this = Rc::downgrade(self);
        let tick = move || {
            if let Some(app) = this.upgrade() {
                if cfg().bool("updates.automaticallyCheck") {
                    app.check_updates(None);
                }
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        };
        let first = tick.clone();
        glib::timeout_add_seconds_local_once(30, move || {
            first();
        });
        glib::timeout_add_seconds_local(24 * 3600, tick);
    }
}

fn save(key: &'static str, v: SetValue) {
    if let Err(e) = st::write_key(&settings_path(), key, &v) {
        eprintln!("cmux-linux: settings: {key}: {e}");
    }
}

fn setting_row(sp: &'static st::Spec, s: &Settings) -> gtk::Widget {
    let sub = if sp.subtitle.is_empty() { String::new() } else { tr(sp.subtitle) };
    match sp.kind {
        Kind::Bool(_) => {
            let r = adw::SwitchRow::new();
            r.set_title(&tr(sp.title));
            r.set_subtitle(&sub);
            r.set_active(s.bool(sp.key));
            r.connect_active_notify(move |r| save(sp.key, SetValue::Bool(r.is_active())));
            r.upcast()
        }
        Kind::Int(_, lo, hi) => {
            let r = adw::SpinRow::with_range(lo as f64, hi as f64, 1.0);
            r.set_title(&tr(sp.title));
            r.set_subtitle(&sub);
            r.set_value(s.int(sp.key) as f64);
            r.connect_value_notify(move |r| save(sp.key, SetValue::Int(r.value() as i64)));
            r.upcast()
        }
        Kind::Choice(_, opts) => {
            let r = adw::ComboRow::new();
            r.set_title(&tr(sp.title));
            r.set_subtitle(&sub);
            let list = gtk::StringList::new(opts);
            r.set_model(Some(&list));
            let cur = s.str(sp.key);
            r.set_selected(opts.iter().position(|o| *o == cur).unwrap_or(0) as u32);
            r.connect_selected_notify(move |r| {
                if let Some(o) = opts.get(r.selected() as usize) {
                    save(sp.key, SetValue::Str((*o).to_string()));
                }
            });
            r.upcast()
        }
        Kind::Text(_) => {
            let r = adw::EntryRow::new();
            r.set_title(&tr(sp.title));
            r.set_text(&s.str(sp.key));
            r.set_show_apply_button(true);
            if !sub.is_empty() {
                r.set_tooltip_text(Some(&sub));
            }
            r.connect_apply(move |r| save(sp.key, SetValue::Str(r.text().to_string())));
            r.upcast()
        }
    }
}
