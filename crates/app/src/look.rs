//! Terminal look from the Ghostty config, applied to every VTE and reloaded
//! when the config, its theme or the desktop light/dark mode changes.

use crate::app::App;
use crate::terminal::TermView;
use adw::prelude::*;
use cmux_linux_core::ghostty::{self, Rgb, TerminalLook};
use gtk::{gdk, gio, glib};
use std::path::PathBuf;
use std::rc::Rc;
use vte4::prelude::*;

/// xterm's 16 colors, used for palette slots a theme leaves unset.
const XTERM: [Rgb; 16] = [
    (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0), (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
    (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0), (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
];

pub fn theme_dirs() -> Vec<PathBuf> {
    let mut d = vec![ghostty::config_path().parent().map(|p| p.join("themes")).unwrap_or_default()];
    d.push(PathBuf::from("/usr/share/cmux-linux/themes"));
    if let Ok(exe) = std::env::current_exe()
        && let Some(prefix) = exe.parent().and_then(|p| p.parent())
    {
        d.push(prefix.join("share/cmux-linux/themes"));
    }
    d.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../resources/ghostty-themes")));
    d
}

fn rgba(c: Rgb, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0, alpha)
}

fn hex(c: Rgb) -> String {
    format!("{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

pub fn load() -> TerminalLook {
    let mut warnings = Vec::new();
    let entries = ghostty::load_entries(&ghostty::config_path(), &mut warnings);
    let dark = adw::StyleManager::default().is_dark();
    ghostty::resolve(&entries, &theme_dirs(), dark, warnings)
}

impl App {
    pub fn reload_look(self: &Rc<Self>) {
        let look = load();
        for w in &look.warnings {
            eprintln!("cmux-linux: ghostty config: {w}");
        }
        let fg = look.foreground.unwrap_or((0xff, 0xff, 0xff));
        let bg = look.background.unwrap_or((0, 0, 0));
        crate::terminal::HOST_COLORS.with(|c| *c.borrow_mut() = format!("{},{}", hex(fg), hex(bg)));
        // The attach client paints the server's default colors, so the
        // session defaults follow the theme (the server seeds them from the
        // frontend's Ghostty config the same way).
        if let Err(e) = self.server.call("set-default-colors", serde_json::json!({"fg": format!("#{}", hex(fg)), "bg": format!("#{}", hex(bg))})) {
            eprintln!("cmux-linux: set-default-colors: {e}");
        }
        // Padding is CSS on the VTE node.
        let css = format!(
            ".cmux-terminal vte-terminal {{ padding: {}px {}px; }}",
            look.padding_y.unwrap_or(2),
            look.padding_x.unwrap_or(2)
        );
        self.look_css.load_from_string(&css);
        *self.look.borrow_mut() = look;
        for w in self.windows.borrow().iter() {
            for tv in w.terms.borrow().values() {
                self.apply_look(tv);
            }
        }
        for tv in self.dock_views() {
            self.apply_look(&tv);
        }
        self.watch_look_files();
    }

    pub fn apply_look(&self, tv: &TermView) {
        let look = self.look.borrow();
        let v = &tv.vte;
        let alpha = look.background_opacity.unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        let fg = look.foreground.map(|c| rgba(c, 1.0));
        let bg = look.background.map(|c| rgba(c, alpha));
        let palette: Vec<gdk::RGBA> = (0..16).map(|i| rgba(look.palette[i].unwrap_or(XTERM[i]), 1.0)).collect();
        let refs: Vec<&gdk::RGBA> = palette.iter().collect();
        v.set_colors(fg.as_ref(), bg.as_ref(), &refs);
        v.set_color_cursor(look.cursor_color.map(|c| rgba(c, 1.0)).as_ref());
        v.set_color_cursor_foreground(look.cursor_text.map(|c| rgba(c, 1.0)).as_ref());
        v.set_color_highlight(look.selection_background.map(|c| rgba(c, 1.0)).as_ref());
        v.set_color_highlight_foreground(look.selection_foreground.map(|c| rgba(c, 1.0)).as_ref());
        let family = look.font_family.clone().unwrap_or_else(|| "Monospace".into());
        let size = look.font_size.unwrap_or(11.0) * self.font_scale(tv);
        let font = gtk::pango::FontDescription::from_string(&format!("{family} {size}"));
        v.set_font(Some(&font));
        v.set_cursor_shape(match look.cursor_style.as_deref() {
            Some("bar") => vte4::CursorShape::Ibeam,
            Some("underline") => vte4::CursorShape::Underline,
            _ => vte4::CursorShape::Block,
        });
        v.set_cursor_blink_mode(match look.cursor_blink {
            Some(true) => vte4::CursorBlinkMode::On,
            Some(false) => vte4::CursorBlinkMode::Off,
            None => vte4::CursorBlinkMode::System,
        });
        v.set_bold_is_bright(look.bold_is_bright.unwrap_or(false));
    }

    /// Per-workspace font zoom factor (Mac: workspace terminal font size).
    pub fn font_scale(&self, tv: &TermView) -> f64 {
        let tree = self.tree.borrow();
        let key = tree.locate_surface(tv.surface.get()).map(|(w, ..)| w.key.clone());
        key.and_then(|k| self.font_steps.borrow().get(&k).copied())
            .map(|s| 1.0 + 0.1 * s as f64)
            .unwrap_or(1.0)
            .max(0.3)
    }

    /// Watches the config file, its theme file and the desktop dark mode.
    fn watch_look_files(self: &Rc<Self>) {
        let mut paths = vec![ghostty::config_path()];
        if let Some(t) = self.look.borrow().theme.clone()
            && let Some(p) = ghostty::find_theme(&t, &theme_dirs())
        {
            paths.push(p);
        }
        let mut monitors = self.look_monitors.borrow_mut();
        monitors.clear();
        for p in paths {
            let Ok(m) = gio::File::for_path(&p).monitor_file(gio::FileMonitorFlags::NONE, None::<&gio::Cancellable>) else { continue };
            let this = Rc::downgrade(self);
            m.connect_changed(move |_, _, _, ev| {
                if matches!(ev, gio::FileMonitorEvent::ChangesDoneHint | gio::FileMonitorEvent::Created | gio::FileMonitorEvent::Deleted)
                    && let Some(app) = this.upgrade()
                {
                    let app2 = app.clone();
                    glib::idle_add_local_once(move || app2.reload_look());
                }
            });
            monitors.push(m);
        }
    }

    pub fn start_look(self: &Rc<Self>) {
        if let Some(d) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&d, &self.look_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        }
        let this = Rc::downgrade(self);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(app) = this.upgrade() {
                app.reload_look();
            }
        });
        self.reload_look();
    }

    /// Shows what was loaded and which options this build cannot apply.
    pub fn show_ghostty_report(self: &Rc<Self>, win: &crate::window::Win) {
        let look = self.look.borrow().clone();
        let mut body = format!("Config: {}\n", ghostty::config_path().display());
        body.push_str(&format!("Theme: {}\n", look.theme.clone().unwrap_or_else(|| "(none)".into())));
        body.push_str(&format!(
            "Font: {} {}\n",
            look.font_family.clone().unwrap_or_else(|| "Monospace".into()),
            look.font_size.unwrap_or(11.0)
        ));
        if !look.warnings.is_empty() {
            body.push_str(&format!("\nWarnings:\n  {}\n", look.warnings.join("\n  ")));
        }
        body.push_str(&format!(
            "\nNot applied on Linux (VTE has no equivalent):\n  {}",
            if look.unmapped.is_empty() { "(none)".to_string() } else { look.unmapped.join("\n  ") }
        ));
        self.ask(win, "Ghostty Configuration", &body, &[("close", "Close", false)], |_| {});
    }
}
