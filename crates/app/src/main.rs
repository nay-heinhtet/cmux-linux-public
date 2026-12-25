mod app;
mod canvas;
mod cef_host;
mod find;
mod guard;
mod hibernation;
mod hints;
mod import;
mod hooks;
mod app_extras;
mod browser_extras;
mod i18n;
mod tray;
mod sleepy;
mod tab_menu;
mod layouts;
mod right_sidebar;
mod viewers;
mod term_extras;
mod wsmeta;
mod settings_ui;
mod layout;
mod mathserver;
mod look;
mod meta;
mod restore;
mod sandbox;
mod notifications;
mod palette;
mod server;
mod shortcuts;
mod ssh;
mod sidebar;
mod terminal;
mod test_action;
mod dock;
mod window;

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

const APP_ID: &str = "com.cmuxterm.CmuxLinux";

/// This program's path. After an upgrade or rebuild replaces the binary,
/// Linux reports the old one as "<path> (deleted)"; the new file at the same
/// path is what helpers (attach guards, CEF subprocesses) should run.
pub fn self_exe() -> String {
    let p = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| "cmux-linux".into());
    match p.strip_suffix(" (deleted)") {
        Some(live) if std::path::Path::new(live).exists() => live.to_string(),
        _ => p,
    }
}

fn session_from_args() -> (String, Vec<String>) {
    let mut session = std::env::var("CMUX_LINUX_SESSION").unwrap_or_else(|_| "main".into());
    let mut rest = vec![std::env::args().next().unwrap_or_default()];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--session" {
            if let Some(s) = args.next() {
                session = s;
            }
        } else if let Some(s) = a.strip_prefix("--session=") {
            session = s.into();
        } else {
            rest.push(a);
        }
    }
    (session, rest)
}

fn main() -> glib::ExitCode {
    // Chromium subprocesses re-run this binary with --type=…
    cef_host::run_subprocess_if_needed();
    let raw: Vec<String> = std::env::args().collect();
    // Debug helper: cmux-linux --cdp <ws-url> '<json command>' prints the reply.
    if raw.get(1).map(String::as_str) == Some("--cdp") && raw.len() >= 4 {
        let (mut ws, _) = tungstenite::connect(raw[2].as_str()).expect("connect");
        let mut cmd: serde_json::Value = serde_json::from_str(&raw[3]).expect("json");
        cmd["id"] = 1.into();
        ws.send(tungstenite::Message::text(cmd.to_string())).expect("send");
        while let Ok(m) = ws.read() {
            if let tungstenite::Message::Text(t) = m
                && t.as_str().contains("\"id\":1")
            {
                println!("{}", t.as_str());
                break;
            }
        }
        std::process::exit(0);
    }
    if raw.get(1).map(String::as_str) == Some("--attach-guard") {
        let rest: Vec<String> = raw.iter().skip(2).skip_while(|a| *a == "--").cloned().collect();
        guard::run(&rest);
    }
    let (session, gtk_args) = session_from_args();
    // One app instance per session, so a test session never joins `main`.
    let app_id = if session == "main" { APP_ID.to_string() } else { format!("{APP_ID}.s_{}", session.replace('-', "_")) };
    let gtk_app = adw::Application::builder().application_id(app_id).flags(gio::ApplicationFlags::empty()).build();
    let state: Rc<RefCell<Option<Rc<app::App>>>> = Rc::new(RefCell::new(None));
    {
        let state = state.clone();
        gtk_app.connect_startup(move |a| {
            load_css();
            let app = app::App::new(a, &session);
            install_app_actions(a, &app);
            *state.borrow_mut() = Some(app);
        });
    }
    {
        let state = state.clone();
        gtk_app.connect_activate(move |_| {
            let Some(app) = state.borrow().clone() else { return };
            if app.windows.borrow().is_empty() {
                app.start();
            } else if let Some(w) = app.windows.borrow().first() {
                w.window.present();
            }
        });
    }
    let code = gtk_app.run_with_args(&gtk_args);
    // Closing the last window ends the app without `quit`; flush the browser.
    cef_host::shutdown();
    if let Some(app) = state.borrow().as_ref() {
        app.stop_ssh_tunnels();
    }
    code
}

fn install_app_actions(a: &adw::Application, app: &Rc<app::App>) {
    let add = |name: &str, f: Box<dyn Fn(&Rc<app::App>)>| {
        let act = gio::SimpleAction::new(name, None);
        let w = Rc::downgrade(app);
        act.connect_activate(move |_, _| {
            if let Some(app) = w.upgrade() {
                f(&app);
            }
        });
        a.add_action(&act);
    };
    add("new-window", Box::new(|app| app.new_window()));
    add("new-blank-window", Box::new(|app| app.new_blank_window()));
    add("quit", Box::new(|app| app.request_quit()));
    add("settings", Box::new(|app| {
        let w = app.windows.borrow().iter().find(|w| w.window.is_active()).or(app.windows.borrow().first()).cloned();
        if let Some(w) = w {
            app.show_settings(&w);
        }
    }));
    add("about", Box::new(|app| app.show_about()));
    add("sleepy", Box::new(|app| app.sleepy_mode()));
    add("send-feedback", Box::new(|app| app.send_feedback()));
    add("toggle-windows", Box::new(|app| app.toggle_windows()));
    add("install-cli", Box::new(|app| {
        let w = app.windows.borrow().iter().find(|w| w.window.is_active()).or(app.windows.borrow().first()).cloned();
        if let Some(w) = w {
            app.install_cli(&w);
        }
    }));
    add("check-updates", Box::new(|app| {
        let w = app.windows.borrow().iter().find(|w| w.window.is_active()).or(app.windows.borrow().first()).cloned();
        app.check_updates(w);
    }));
    // Test hooks, reachable over D-Bus (`gapplication action <id> <name> <arg>`).
    // They let the automated checks drive the real window without a fake
    // input tool, which this KDE session does not have.
    let open = gio::SimpleAction::new("open-notification", Some(glib::VariantTy::STRING));
    let w = Rc::downgrade(app);
    open.connect_activate(move |_, p| {
        if let (Some(app), Some(t)) = (w.upgrade(), p.and_then(|p| p.str().map(str::to_string))) {
            app.open_notification_target(&t);
        }
    });
    a.add_action(&open);
    let shot = gio::SimpleAction::new("screenshot", Some(glib::VariantTy::STRING));
    let w = Rc::downgrade(app);
    shot.connect_activate(move |_, p| {
        if let (Some(app), Some(path)) = (w.upgrade(), p.and_then(|p| p.str().map(str::to_string))) {
            app.screenshot(&path);
        }
    });
    a.add_action(&shot);
    let run = gio::SimpleAction::new("test-action", Some(glib::VariantTy::STRING));
    let w = Rc::downgrade(app);
    run.connect_activate(move |_, p| {
        if let (Some(app), Some(cmd)) = (w.upgrade(), p.and_then(|p| p.str().map(str::to_string))) {
            app.test_action(&cmd);
        }
    });
    a.add_action(&run);
}

/// Writes the app's own symbolic icons where GTK's icon theme can find them,
/// so they look the same under Breeze, Adwaita or any other theme.
fn install_icons() {
    let base = cmux_linux_core::state::home().join(".local/share/cmux-linux/icons");
    let dir = base.join("hicolor/scalable/actions");
    let _ = std::fs::create_dir_all(&dir);
    for (name, svg) in [
        ("cmux-split-right-symbolic.svg", include_str!("../icons/cmux-split-right-symbolic.svg")),
        ("cmux-split-down-symbolic.svg", include_str!("../icons/cmux-split-down-symbolic.svg")),
        ("cmux-bell-symbolic.svg", include_str!("../icons/cmux-bell-symbolic.svg")),
    ] {
        let _ = std::fs::write(dir.join(name), svg);
    }
    // The app icon, for runs that are not installed from the package.
    let apps = base.join("hicolor/256x256/apps");
    let _ = std::fs::create_dir_all(&apps);
    let _ = std::fs::write(apps.join("com.cmuxterm.CmuxLinux.png"), include_bytes!("../../../packaging/icons/256x256/com.cmuxterm.CmuxLinux.png"));
    // Settings page icons: Adwaita has them, some desktop themes do not.
    for name in ["preferences-system-notifications", "web-browser", "user-info", "software-update-available", "preferences-system", "avatar-default", "view-pin"] {
        let src = std::path::Path::new("/usr/share/icons/Adwaita/symbolic").join(format!("*/{name}-symbolic.svg"));
        if let Some(f) = glob_one(&src) {
            let _ = std::fs::copy(f, dir.join(format!("{name}-symbolic.svg")));
        }
    }
    if let Some(d) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&d).add_search_path(&base);
    }
}

fn load_css() {
    install_icons();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// The first file matching `<dir>/*/<name>` (one wildcard level).
fn glob_one(pattern: &std::path::Path) -> Option<std::path::PathBuf> {
    let name = pattern.file_name()?;
    let root = pattern.parent()?.parent()?;
    std::fs::read_dir(root).ok()?.flatten().map(|e| e.path().join(name)).find(|p| p.exists())
}
