//! Terminal extras: copy mode, paste last screenshot / clipboard image,
//! jump to last prompt, send Ctrl-F, close-tab confirmation for busy
//! tabs, fork conversation, and the text box input.

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::rc::Rc;

/// Shells and the attach client: closing their tab needs no question.
const IDLE: &[&str] = &["bash", "zsh", "fish", "sh", "dash", "ksh", "tcsh", "nu", "xonsh", "login", "cmux-tui"];

/// Lines that look like a shell prompt (no OSC 133 marks reach the app).
pub fn is_prompt_line(l: &str) -> bool {
    let t = l.trim_end();
    !t.is_empty() && (t.ends_with('$') || t.ends_with('#') || t.ends_with('%') || t.ends_with('❯') || t.ends_with('>') || t.contains("]$ ") || t.contains("$ "))
        && t.len() < 400
}

/// Index of the last prompt line before the final (current) one.
pub fn last_prompt(lines: &[String]) -> Option<usize> {
    let end = lines.iter().rposition(|l| !l.trim().is_empty())?;
    (0..end).rev().find(|i| is_prompt_line(&lines[*i]))
}

/// The newest image in the screenshot folders (Spectacle, GNOME).
pub fn last_screenshot() -> Option<std::path::PathBuf> {
    let home = cmux_linux_core::state::home();
    let pics = std::process::Command::new("xdg-user-dir").arg("PICTURES").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| home.join("Pictures"));
    let dirs: Vec<std::path::PathBuf> = match std::env::var_os("CMUX_LINUX_SCREENSHOT_DIR") {
        Some(d) => vec![d.into()],
        None => vec![pics.join("Screenshots"), pics.clone(), home.join("Desktop")],
    };
    let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for d in dirs {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
                continue;
            }
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                best = Some((t, p));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

impl App {
    fn send_text(&self, surface: u64, text: &str) {
        if let Err(e) = self.server.call("send", json!({"surface": surface, "text": text})) {
            self.error(&format!("Send failed: {e}"));
        }
    }

    /// Types a local image path into the terminal (uploaded first for ssh
    /// workspaces), the way Claude Code takes pasted images.
    pub fn paste_image_path(self: &Rc<Self>, win: &Rc<Win>, path: &std::path::Path) {
        let Some(s) = self.current_surface(win) else { return };
        if self.upload_to_remote(s, vec![path.to_path_buf()]) {
            return;
        }
        self.send_text(s, &format!("{} ", shell_quote(&path.to_string_lossy())));
    }

    /// Mac `pasteLastScreenshot`.
    pub fn paste_last_screenshot(self: &Rc<Self>, win: &Rc<Win>) {
        match last_screenshot() {
            Some(p) => self.paste_image_path(win, &p),
            None => win.toasts.add_toast(adw::Toast::new(&tr("No screenshot found"))),
        }
    }

    /// Ctrl+Shift+V with an image on the clipboard: save it and paste its path.
    pub fn paste_clipboard_image(self: &Rc<Self>, win: &Rc<Win>) -> bool {
        let Some(d) = gdk::Display::default() else { return false };
        let cb = d.clipboard();
        // Any image type (PNG, JPEG, WebP…); GTK decodes it to a texture.
        let f = cb.formats();
        if !f.contains_type(gdk::Texture::static_type()) && !f.mime_types().iter().any(|m| m.starts_with("image/")) {
            return false;
        }
        let (this, w) = (self.clone(), win.clone());
        cb.read_texture_async(None::<&gtk::gio::Cancellable>, move |r| {
            let Ok(Some(tex)) = r else { return };
            let dir = glib::user_runtime_dir().join("cmux-images");
            let _ = std::fs::create_dir_all(&dir);
            let p = dir.join(format!("paste-{}.png", glib::real_time()));
            if tex.save_to_png(&p).is_ok() {
                this.paste_image_path(&w, &p);
            }
        });
        true
    }

    /// Mac `jumpToLastPrompt`: scrolls the view so the previous prompt is on top.
    pub fn jump_to_last_prompt(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(s) = self.current_surface(win) else { return };
        let lines = self.history_lines(s);
        let Some(i) = last_prompt(&lines) else { return };
        let rows_from_bottom = lines.len().saturating_sub(i) as i64;
        let tid = self.tree.borrow().locate_surface(s).and_then(|(_, _, p, k)| p.tabs[k].terminal_id.clone());
        let Some(tid) = tid else { return };
        let params = json!({"machine": "current", "session": "current", "terminal": tid, "delta_rows": -rows_from_bottom});
        if let Err(e) = self.raw_operation("terminal.viewport.scroll", params, false) {
            eprintln!("cmux-linux: jump to prompt: {e}");
        }
    }

    /// Mac copy mode: the terminal's history as text to select with the
    /// keyboard and copy.
    pub fn show_copy_mode(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(s) = self.current_surface(win) else { return };
        let text = self.history_lines(s).join("\n");
        let dialog = adw::Dialog::new();
        dialog.set_title(&tr("Copy Mode"));
        dialog.set_content_width(900);
        dialog.set_content_height(600);
        let tv = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let copy = gtk::Button::with_label(&tr("Copy"));
        copy.add_css_class("suggested-action");
        header.pack_end(&copy);
        tv.add_top_bar(&header);
        let view = gtk::TextView::new();
        view.set_editable(false);
        view.set_cursor_visible(true);
        view.set_monospace(true);
        view.buffer().set_text(&text);
        let end = view.buffer().end_iter();
        view.buffer().place_cursor(&end);
        let sc = gtk::ScrolledWindow::new();
        sc.set_child(Some(&view));
        tv.set_content(Some(&sc));
        dialog.set_child(Some(&tv));
        let (v, d) = (view.clone(), dialog.clone());
        let do_copy = move || {
            let b = v.buffer();
            if let Some((a, z)) = b.selection_bounds()
                && let Some(disp) = gdk::Display::default()
            {
                disp.clipboard().set_text(&b.text(&a, &z, false));
            }
            d.close();
        };
        let dc = do_copy.clone();
        copy.connect_clicked(move |_| dc());
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, k, _, m| {
            // y / Enter / Ctrl+C copy the selection, like tmux copy mode.
            if k == gdk::Key::y || k == gdk::Key::Return || (k == gdk::Key::c && m.contains(gdk::ModifierType::CONTROL_MASK)) {
                do_copy();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        view.add_controller(keys);
        dialog.present(Some(&win.window));
        let v = view.clone();
        glib::idle_add_local_once(move || {
            let mut it = v.buffer().end_iter();
            v.scroll_to_iter(&mut it, 0.0, false, 0.0, 1.0);
            v.grab_focus();
        });
    }

    /// The program running in a terminal, when it is something other than the
    /// shell.
    pub fn busy_program(&self, surface: u64) -> Option<String> {
        let v = self.server.call("process-info", json!({"surface": surface})).ok()?;
        let path = v.get("foreground_executable").and_then(Value::as_str)?;
        let name = std::path::Path::new(path).file_name()?.to_string_lossy().into_owned();
        (!IDLE.contains(&name.as_str())).then_some(name)
    }

    /// Mac close-tab confirmation: asks when something other than the shell
    /// runs in the tab.
    pub fn request_close_tab(self: &Rc<Self>, win: &Rc<Win>, surface: u64) {
        match self.busy_program(surface) {
            Some(prog) if self.cfg().bool("app.warnBeforeClosingTab") => {
                let this = self.clone();
                self.ask(win, &tr("Close Tab?"), &format!("{} {prog}.", tr("This tab is still running")), &[("cancel", &tr("Cancel"), false), ("close", &tr("Close"), true)], move |r| {
                    if r == "close" {
                        this.close_tab(surface);
                    }
                });
            }
            _ => self.close_tab(surface),
        }
    }

    /// Mac Fork Conversation: a new tab resuming the agent's session as a
    /// fork (`claude --resume <id> --fork-session`) in the same folder.
    pub fn fork_conversation(self: &Rc<Self>, surface: u64) {
        let tree = self.tree.borrow().clone();
        let Some((_, _, pane, i)) = tree.locate_surface(surface) else { return };
        let Some(tid) = pane.tabs[i].terminal_resource_id.clone() else { return };
        let out = std::process::Command::new(crate::server::cmux_tui_bin()).args(["--session", &self.server.session, "agent", "list", "--json"]).output();
        let list: Value = out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or(Value::Null);
        let sid = list.as_array().and_then(|a| {
            a.iter().find(|x| x["terminal_id"] == tid.as_str() && x["extra"]["agent"] == "claude").and_then(|x| x["extra"]["agent_session_id"].as_str().map(str::to_string))
        });
        let Some(sid) = sid else { return self.error(&tr("No Claude session in this tab to fork")) };
        let info = self.server.call("process-info", json!({"surface": surface})).unwrap_or(Value::Null);
        let cwd = info.get("foreground_cwd").or(info.get("cwd")).and_then(Value::as_str).unwrap_or("").to_string();
        let program = std::env::var("CMUX_CUSTOM_CLAUDE_PATH").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "claude".into());
        let script = format!("\"$0\" --resume \"$1\" --fork-session\n{}", crate::restore::INTEGRATED_SHELL);
        let argv = json!(["/bin/sh", "-c", script, program, sid]);
        let mut req = json!({"pane": pane.id, "argv": argv});
        if !cwd.is_empty() {
            req["cwd"] = json!(cwd);
        }
        match self.server.call("run", req) {
            Ok(v) => {
                if let Some(s) = v.get("surface").and_then(Value::as_u64) {
                    let name = pane.tabs[i].name.clone().unwrap_or_else(|| "Claude".into());
                    let _ = self.server.call("rename-surface", json!({"surface": s, "name": format!("{name} (fork)")}));
                }
                self.refresh_now();
            }
            Err(e) => self.error(&format!("Fork failed: {e}")),
        }
    }

    /// Mac text box: compose text, then send it to the terminal. Submit
    /// actions cycle between Send (with Return) and Insert (no Return).
    pub fn show_text_box(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(s) = self.current_surface(win) else { return };
        let dialog = adw::Dialog::new();
        dialog.set_title(&tr("Text Box"));
        dialog.set_content_width(640);
        dialog.set_content_height(260);
        let tv = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        let mode = std::rc::Rc::new(std::cell::Cell::new(true));
        let send = gtk::Button::with_label(&tr("Send"));
        send.add_css_class("suggested-action");
        let cycle = gtk::Button::from_icon_name("view-more-symbolic");
        cycle.set_tooltip_text(Some(&tr("Cycle Submit Action")));
        header.pack_end(&send);
        header.pack_end(&cycle);
        let attach = gtk::Button::from_icon_name("mail-attachment-symbolic");
        attach.set_tooltip_text(Some(&tr("Attach File…")));
        header.pack_start(&attach);
        tv.add_top_bar(&header);
        let view = gtk::TextView::new();
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_top_margin(8);
        view.set_left_margin(8);
        let sc = gtk::ScrolledWindow::new();
        sc.set_child(Some(&view));
        tv.set_content(Some(&sc));
        dialog.set_child(Some(&tv));
        let (m, b) = (mode.clone(), send.clone());
        cycle.connect_clicked(move |_| {
            m.set(!m.get());
            b.set_label(&tr(if m.get() { "Send" } else { "Insert" }));
        });
        let (this, v, d, m) = (self.clone(), view.clone(), dialog.clone(), mode.clone());
        let submit = Rc::new(move || {
            let b = v.buffer();
            let t = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
            if !t.is_empty() {
                this.send_text(s, &format!("{t}{}", if m.get() { "\r" } else { "" }));
            }
            d.close();
        });
        let sb = submit.clone();
        send.connect_clicked(move |_| sb());
        let keys = gtk::EventControllerKey::new();
        let sk = submit.clone();
        keys.connect_key_pressed(move |_, k, _, mods| {
            if (k == gdk::Key::Return || k == gdk::Key::KP_Enter) && !mods.contains(gdk::ModifierType::SHIFT_MASK) {
                sk();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        view.add_controller(keys);
        let v2 = view.clone();
        let w2 = win.window.clone();
        attach.connect_clicked(move |_| {
            let fd = gtk::FileDialog::new();
            let v3 = v2.clone();
            fd.open(Some(&w2), None::<&gtk::gio::Cancellable>, move |r| {
                if let Ok(f) = r
                    && let Some(p) = f.path()
                {
                    v3.buffer().insert_at_cursor(&format!("{} ", shell_quote(&p.to_string_lossy())));
                }
            });
        });
        dialog.present(Some(&win.window));
        view.grab_focus();
    }

    fn active_win(&self) -> Option<Rc<Win>> {
        self.windows.borrow().iter().find(|w| w.window.is_active()).or(self.windows.borrow().first()).cloned()
    }

    pub fn register_term_extras(self: &Rc<Self>) {
        let (a1, a2, a3) = (Rc::downgrade(self), Rc::downgrade(self), Rc::downgrade(self));
        crate::terminal::set_hooks(crate::terminal::Hooks {
            image_paste: Box::new(move || {
                let Some(app) = a1.upgrade() else { return false };
                app.active_win().is_some_and(|w| app.paste_clipboard_image(&w))
            }),
            open_in_browser: Box::new(move |u| {
                if let Some(app) = a2.upgrade()
                    && let Some(w) = app.active_win()
                {
                    app.open_url_in_browser(&w, u);
                }
            }),
            menu: Box::new(move |surface| {
                let Some(app) = a3.upgrade() else { return vec![] };
                let mut v: Vec<(String, Rc<dyn Fn()>)> = Vec::new();
                let w = Rc::downgrade(&app);
                v.push((tr("Copy Mode"), Rc::new(move || {
                    if let Some(app) = w.upgrade()
                        && let Some(win) = app.active_win()
                    {
                        app.show_copy_mode(&win);
                    }
                })));
                let w = Rc::downgrade(&app);
                v.push((tr("Paste Last Screenshot"), Rc::new(move || {
                    if let Some(app) = w.upgrade()
                        && let Some(win) = app.active_win()
                    {
                        app.paste_last_screenshot(&win);
                    }
                })));
                if app.meta.borrow().agents.contains_key(&surface) {
                    let w = Rc::downgrade(&app);
                    v.push((tr("Fork Conversation"), Rc::new(move || {
                        if let Some(app) = w.upgrade() {
                            app.fork_conversation(surface);
                        }
                    })));
                }
                v
            }),
        });
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("toggleTerminalCopyMode".into(), Rc::new(|app, win, _| app.show_copy_mode(win)));
        ex.insert("pasteLastScreenshot".into(), Rc::new(|app, win, _| app.paste_last_screenshot(win)));
        ex.insert("jumpToLastPrompt".into(), Rc::new(|app, win, _| app.jump_to_last_prompt(win)));
        ex.insert("sendCtrlFToTerminal".into(), Rc::new(|app, win, _| {
            if let Some(s) = app.current_surface(win) {
                app.send_text(s, "\x06");
            }
        }));
        ex.insert("focusTextBoxInput".into(), Rc::new(|app, win, _| app.show_text_box(win)));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_previous_prompt() {
        let l: Vec<String> = ["[o@h tmp]$ ls", "a b", "[o@h tmp]$ make", "ok", "[o@h tmp]$"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::last_prompt(&l), Some(2));
        assert_eq!(super::shell_quote("/tmp/a b.png"), "'/tmp/a b.png'");
    }
}
