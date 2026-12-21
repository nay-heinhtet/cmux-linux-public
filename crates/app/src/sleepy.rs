//! Sleepy Mode (Mac `SleepyModeController`): a full-screen keep-awake
//! scene. It inhibits idle and suspend while shown, shows a mascot, the
//! clock and how many agents are working; any key or click wakes it, and
//! "Lock" locks the desktop session (`loginctl lock-session`).
//! Settings: `[sleepyMode] theme, mascot, showClock, showStatus, showMoon,
//! showStars, showZs`.

use crate::app::App;
use crate::i18n::tr;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::rc::Rc;

/// (background, foreground) per Mac `SleepyTheme`.
pub fn theme_colors(theme: &str) -> (&'static str, &'static str) {
    match theme {
        "blossom" => ("#3b1f2b", "#ffc6d9"),
        "mint" => ("#12302a", "#b5f5dc"),
        "mono" => ("#111111", "#dddddd"),
        _ => ("#0f1530", "#c9d6ff"),
    }
}

pub fn mascot_face(m: &str) -> &'static str {
    match m {
        "cat" => "(=ᵕ‿ᵕ=)",
        "ghost" => "( ᵕ  ᵕ )",
        "logoFace" => "❯ ᵕ‿ᵕ",
        _ => "(ᵕ‿ᵕ)",
    }
}

impl App {
    pub fn sleepy_mode(self: &Rc<Self>) {
        let cfg = self.cfg();
        let get = |k: &str, d: bool| crate::settings_ui::cfg().table().get("sleepyMode").and_then(|t| t.get(k)).and_then(|v| v.as_bool()).unwrap_or(d);
        let gets = |k: &str, d: &str| cfg.table().get("sleepyMode").and_then(|t| t.get(k)).and_then(|v| v.as_str()).unwrap_or(d).to_string();
        let (bg, fg) = theme_colors(&gets("theme", "cmux"));
        let win = adw::Window::new();
        win.set_application(Some(&self.gtk_app));
        win.set_title(Some("cmux Sleepy Mode"));
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!(".cmux-sleepy {{ background: {bg}; color: {fg}; }} .cmux-sleepy .face {{ font-size: 64px; }} .cmux-sleepy .clock {{ font-size: 42px; font-weight: 300; }}"));
        gtk::style_context_add_provider_for_display(&gdk::Display::default().unwrap(), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);
        win.add_css_class("cmux-sleepy");
        let b = gtk::Box::new(gtk::Orientation::Vertical, 18);
        b.set_valign(gtk::Align::Center);
        b.set_halign(gtk::Align::Center);
        let sky = format!("{}{}", if get("showMoon", true) { "☾  " } else { "" }, if get("showStars", true) { "✦   ·   ✧   ·   ✦" } else { "" });
        if !sky.is_empty() {
            b.append(&gtk::Label::new(Some(&sky)));
        }
        let face = gtk::Label::new(Some(&format!("{}{}", mascot_face(&gets("mascot", "cmux")), if get("showZs", true) { "  z z Z" } else { "" })));
        face.add_css_class("face");
        b.append(&face);
        let clock = gtk::Label::new(None);
        clock.add_css_class("clock");
        let status = gtk::Label::new(None);
        if get("showClock", true) {
            b.append(&clock);
        }
        if get("showStatus", true) {
            b.append(&status);
        }
        let lock = gtk::Button::with_label(&tr("Lock Screen"));
        lock.set_halign(gtk::Align::Center);
        lock.add_css_class("pill");
        b.append(&lock);
        let hint = gtk::Label::new(Some(&tr("Press any key or click to wake")));
        hint.add_css_class("dim-label");
        b.append(&hint);
        win.set_content(Some(&b));
        let tick = {
            let (clock, status, this) = (clock.clone(), status.clone(), Rc::downgrade(self));
            move || {
                if let Ok(now) = glib::DateTime::now_local()
                    && let Ok(t) = now.format("%H:%M")
                {
                    clock.set_text(&t);
                }
                if let Some(app) = this.upgrade() {
                    let m = app.meta.borrow();
                    let working = m.agents.values().filter(|s| *s == "working").count();
                    let waiting = m.agents.values().filter(|s| *s == "blocked").count();
                    status.set_text(&format!("{working} {} · {waiting} {}", tr("working"), tr("waiting for you")));
                }
            }
        };
        tick();
        let ww = win.downgrade();
        glib::timeout_add_seconds_local(1, move || {
            if ww.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            tick();
            glib::ControlFlow::Continue
        });
        // Keep the machine and display awake while shown.
        let cookie = self.gtk_app.inhibit(Some(&win), gtk::ApplicationInhibitFlags::IDLE | gtk::ApplicationInhibitFlags::SUSPEND, Some("cmux Sleepy Mode"));
        eprintln!("cmux-linux: sleepy mode on (inhibit cookie {cookie})");
        let app = self.gtk_app.clone();
        win.connect_close_request(move |_| {
            app.uninhibit(cookie);
            eprintln!("cmux-linux: sleepy mode off");
            glib::Propagation::Proceed
        });
        lock.connect_clicked(|_| {
            let _ = std::process::Command::new("loginctl").arg("lock-session").spawn();
        });
        let keys = gtk::EventControllerKey::new();
        let w1 = win.downgrade();
        keys.connect_key_pressed(move |_, _, _, _| {
            if let Some(w) = w1.upgrade() {
                w.close();
            }
            glib::Propagation::Stop
        });
        win.add_controller(keys);
        let click = gtk::GestureClick::new();
        let w2 = win.downgrade();
        click.connect_released(move |g, _, x, y| {
            // The Lock button handles its own clicks.
            if let Some(w) = w2.upgrade()
                && w.pick(x, y, gtk::PickFlags::DEFAULT).is_none_or(|p| p.ancestor(gtk::Button::static_type()).is_none())
            {
                g.set_state(gtk::EventSequenceState::Claimed);
                w.close();
            }
        });
        win.add_controller(click);
        win.fullscreen();
        win.present();
    }

    pub fn register_sleepy(self: &Rc<Self>) {
        self.extra_actions.borrow_mut().insert("sleepyMode".into(), Rc::new(|app, _, _| app.sleepy_mode()));
    }
}
