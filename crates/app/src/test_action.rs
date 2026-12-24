//! Commands the checks and helper scripts send to a running app.

use crate::app::{App, play_notification_sound};
use adw::prelude::*;
use gtk::gdk;
use serde_json::json;
use std::rc::Rc;
impl App {
    /// Drives the UI from tests: "name arg..." mirrors a menu/shortcut.
    pub fn test_action(self: &Rc<Self>, cmd: &str) {
        // "@<n> " picks window n; otherwise the active (or first) window.
        let (pick, cmd) = match cmd.strip_prefix('@').and_then(|r| r.split_once(' ')) {
            Some((n, rest)) => (n.parse::<usize>().ok(), rest),
            None => (None, cmd),
        };
        let mut parts = cmd.splitn(2, ' ');
        let name = parts.next().unwrap_or_default();
        let arg = parts.next().unwrap_or_default();
        let win = {
            let wins = self.windows.borrow();
            match pick {
                Some(n) => wins.get(n).cloned(),
                None => wins.iter().find(|w| w.window.is_active()).or(wins.first()).cloned(),
            }
        };
        let Some(win) = win else { return };
        match name {
            "win" => {
                let _ = gtk::prelude::WidgetExt::activate_action(&win.window, &format!("win.{arg}"), None);
            }
            "select" => {
                let key = arg.parse::<usize>().ok().and_then(|i| win.visible.borrow().get(i).cloned());
                if let Some(k) = key {
                    self.select_workspace(&win.id, &k);
                }
            }
            "rename" => {
                let k_sel = win.selected.borrow().clone();
                if let Some(k) = k_sel {
                    self.rename_workspace(&k, arg);
                }
            }
            "drag" => {
                // "drag <from-index> <to-index> [after]": same path as drop.
                let v: Vec<&str> = arg.split(' ').collect();
                let vis = win.visible.borrow().clone();
                if let (Some(a), Some(b)) = (v.first().and_then(|x| x.parse::<usize>().ok()), v.get(1).and_then(|x| x.parse::<usize>().ok())) {
                    self.reorder_workspace(&vis[a], &vis[b], v.get(2) == Some(&"after"));
                }
            }
            "dialog" => self.answer_dialog(arg),
            "hint-type" => {
                for c in arg.chars() {
                    if let Some(k) = gdk::Key::from_name(c.to_string()) {
                        self.hint_key(&win, k);
                    }
                }
            }
            "focus-surface" => {
                // From `cmux focus-pane`/`select-tab`: show and focus a surface.
                if let Ok(s) = arg.parse::<u64>() {
                    self.open_notification_target(&s.to_string());
                }
            }
            "import-cookies" => {
                // "import-cookies <browser[/profile]>|<domain,domain>"
                let mut it = arg.splitn(2, '|');
                let q = it.next().unwrap_or("").to_string();
                let domains = it.next().map(|d| d.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect()).unwrap_or_default();
                self.import_browser_cookies(&win, &q, domains);
            }
            "canvas-reload" => {
                // `cmux canvas` edited the shared layout.
                self.sync_canvas();
                self.rerender();
            }
            "canvas-reveal" => {
                if let (Some(k), Ok(p)) = (win.selected.borrow().clone(), arg.parse::<u64>())
                    && let Some(v) = win.views.borrow().get(&k).cloned()
                {
                    crate::canvas::reveal(&v, p);
                }
            }
            "select-workspace-key" => {
                if let Some(w) = self.window_for(arg) {
                    self.select_workspace(&w.id, arg);
                    w.window.present();
                }
            }
            "flash" => {
                if let Ok(s) = arg.parse::<u64>() {
                    self.flash_surface(s);
                }
            }
            "browser-js" => {
                if let Some(v) = self.current_browser(&win) {
                    v.run_js(arg);
                }
            }
            "browser" => self.browser_action(&win, arg),
            "upload" => {
                // "upload <path>": as if the file was dropped on the focused terminal.
                if let Some(s) = self.current_surface(&win) {
                    self.upload_to_remote(s, vec![std::path::PathBuf::from(arg)]);
                }
            }
            "ghostty-report" => self.show_ghostty_report(&win),
            "palette-type" => self.palette_test(Some(arg)),
            "find" => self.open_find(&win, Some(arg)),
            "find-step" => self.find_step(&win, arg != "prev"),
            "global-search" => self.open_global_search(&win, Some(arg)),
            "search-open" => self.search_test_open(),
            "close-search" => {
                let d = self.search_dialog.borrow_mut().take();
                if let Some((d, _)) = d {
                    d.close();
                }
            }
            "palette-run" => self.palette_test(None),
            "shortcut-selftest" => {
                let r = self.shortcut_selftest(&win);
                let _ = std::fs::write(arg, r.join("\n") + "\n");
            }
            "scroll" => {
                // "scroll <lines>": negative scrolls up in the focused terminal.
                use vte4::prelude::*;
                let n: f64 = arg.parse().unwrap_or(0.0);
                let tid = self.current_surface(&win).and_then(|s| {
                    let tree = self.tree.borrow();
                    tree.locate_surface(s).and_then(|(_, _, p, i)| p.tabs[i].terminal_resource_id.clone())
                });
                if let Some(tv) = tid.and_then(|t| win.terms.borrow().get(&t).cloned())
                    && let Some(adj) = tv.vte.vadjustment()
                {
                    adj.set_value((adj.value() + n).max(adj.lower()));
                }
            }
            "browser-url" => {
                if let Some(v) = self.current_browser(&win) {
                    v.navigate(arg);
                }
            }
            "notifications" => win.bell.popup(),
            "hooks-dialog" => self.show_hook_dialog(&win),
            "hooks-install" => self.answer_hook_dialog(&arg.split(',').collect::<Vec<_>>()),
            "key" => {
                // "key <accel>" runs the shortcut dispatcher, as a key press would.
                if let Some((k, m)) = gtk::accelerator_parse(arg) {
                    let code = gdk::Display::default()
                        .and_then(|d| d.map_keyval(k))
                        .and_then(|v| v.first().map(|kk| kk.keycode()))
                        .unwrap_or(0);
                    *self.last_shortcut.borrow_mut() = None;
                    let handled = self.dispatch_key(&win, k, code, m);
                    eprintln!("cmux-linux: key {arg} -> {}", if handled { self.last_shortcut.borrow().clone().unwrap_or_default() } else { "(not handled)".into() });
                }
            }
            "type" => {
                if let Some(s) = self.current_surface(&win) {
                    let _ = self.server.call("send", json!({"surface": s, "text": arg.replace("\\n", "\n")}));
                }
            }
            "settings-state" => {
                let titles: Vec<String> = self.windows.borrow().iter().map(|w| w.window.title().map(|t| t.to_string()).unwrap_or_default()).collect();
                let dark = adw::StyleManager::default().is_dark();
                eprintln!(
                    "cmux-linux: settings-state titles={titles:?} dark={dark} close_hidden={} search={} quit={} tr(New Tab)={}",
                    self.cfg().bool("app.hideTabCloseButton"),
                    crate::cef_host::normalize_url("hello world"),
                    self.cfg().str("app.confirmQuit"),
                    crate::i18n::tr("New Tab")
                );
            }
            "action" => {
                let mut it = arg.split_whitespace();
                let name = it.next().unwrap_or("").to_string();
                let n = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                let ok = self.run_action(&win, &name, n);
                eprintln!("cmux-linux: action {name} {n} -> {}", if ok { "ran" } else { "not handled" });
            }
            "ui-state" => {
                let wins = self.windows.borrow();
                let w = &win;
                let ws = w.selected.borrow().clone().unwrap_or_default();
                let name = self.tree.borrow().workspace(&ws).map(|x| x.display_name()).unwrap_or_default();
                let order: Vec<String> = w.visible.borrow().iter().filter_map(|k| self.tree.borrow().workspace(k).map(|x| x.display_name())).collect();
                let font = self
                    .current_surface(w)
                    .and_then(|s| w.terms.borrow().values().find(|t| t.surface.get() == s).cloned())
                    .and_then(|t| vte4::prelude::TerminalExt::font(&t.vte))
                    .map(|f| f.size() as f64 / gtk::pango::SCALE as f64)
                    .unwrap_or(0.0);
                eprintln!(
                    "cmux-linux: ui-state windows={} visible={} fullscreen={} sidebar={} ws={name:?} order={order:?} pane={:?} surface={:?} font_pt={font:.1} focus={:?}",
                    wins.len(),
                    wins.iter().filter(|x| x.window.is_visible()).count(),
                    w.window.is_fullscreen(),
                    w.split.shows_sidebar(),
                    self.current_pane(w),
                    self.current_surface(w),
                    gtk::prelude::GtkWindowExt::focus(&w.window).map(|f| f.type_().name().to_string())
                );
            }
            "row" => {
                // "row <index> <action>": a sidebar row-menu action.
                let mut it = arg.splitn(2, ' ');
                let i: usize = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let name = it.next().unwrap_or("").to_string();
                let key = win.visible.borrow().get(i).cloned();
                if let Some(k) = key {
                    if name.starts_with("m-") { self.wsmeta_action(&win, &k, &name) } else { self.row_action(&win, &k, &name) }
                    eprintln!("cmux-linux: row {i} {name}");
                }
            }
            "toggle-group" => self.toggle_group(arg),
            "toggle-windows" => self.toggle_windows(),
            "fork" => self.fork_conversation(arg.parse().unwrap_or(0)),
            "copy-mode" => self.show_copy_mode(&win),
            "right" => self.right_sidebar(&win, if arg.is_empty() { None } else { Some(arg) }),
            "right-find" => self.right_find(&win, arg),
            "right-open-first" => self.right_activate_first(&win, arg),
            "open-file" => self.open_file_viewer(&win, std::path::Path::new(arg), None),
            "diff" => self.open_diff_viewer(&win),
            "bx-eval" => self.browser_eval_log(&win, arg),
            "sleepy" => self.sleepy_mode(),
            "sound" => {
                play_notification_sound(arg);
            }
            "layout-save" => self.save_layout_template(&win, arg),
            "layout-apply" => self.apply_layout_template(&win, arg),
            "bx" => match arg {
                "screenshot" => self.browser_screenshot(&win),
                "grab" => self.browser_react_grab(&win),
                "design" => self.browser_design_mode(&win),
                "focus" => self.browser_focus_mode(&win),
                "move" => self.browser_move_to_new_workspace(&win),
                _ => {}
            },
            "diff-key" => {
                match self.extra_actions.borrow().get(arg).cloned() {
                    Some(f) => f(self, &win, 1),
                    None => crate::viewers::diff_command(arg),
                }
                eprintln!("cmux-linux: diff line {}", crate::viewers::diff_line());
            }
            "md-zoom" => {
                crate::viewers::markdown_zoom(arg.parse().unwrap_or(0));
                eprintln!("cmux-linux: markdown zoom {}", crate::viewers::markdown_zoom_level());
            }
            "math-pane" => self.open_math_pane(&win, Some(arg)),
            "text-box" => self.show_text_box(&win),
            "about" => self.show_about(),
            "install-cli" => self.install_cli(&win),
            "mark" => {
                let i: usize = arg.parse().unwrap_or(0);
                if let Some(k) = win.visible.borrow().get(i).cloned() {
                    crate::wsmeta::toggle_marked(&k);
                }
                self.refresh_sidebars();
            }
            "settings-window" => self.show_settings(&win),
            "request-quit" => self.request_quit(),
            // The checks ask this to learn that the app is up.
            "ready" => {}
            _ => eprintln!("cmux-linux: unknown test action {name}"),
        }
    }
}
