//! Shortcut dispatch: the Mac table (core::shortcuts) mapped to Linux keys,
//! matched on the unshifted key of each press, context first, then global.

use crate::app::App;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::shortcuts::{self, Accel};
use cmux_linux_core::shortcuts_table::MAC_DEFAULTS;
use gtk::{gdk, gio, glib};
use serde_json::json;
use std::rc::Rc;

/// (action, label, context, accel)
pub fn bindings(app: &App) -> Vec<(&'static str, &'static str, &'static str, Option<Accel>)> {
    let overrides = app.shortcut_overrides.borrow();
    MAC_DEFAULTS
        .iter()
        .map(|m| {
            let accel = match overrides.get(m.action) {
                Some(s) if s.is_empty() || s == "none" => None,
                Some(s) => shortcuts::parse_accel(s).or_else(|| shortcuts::to_linux(m)),
                None => shortcuts::to_linux(m),
            };
            (m.action, m.label, shortcuts::context(m.action), accel)
        })
        .chain(std::iter::once(("showShortcuts", "Keyboard Shortcuts", "global", shortcuts::parse_accel("ctrl+shift+slash"))))
        .collect()
}

/// The unshifted key name for a press (`ctrl+shift+1` gives `1`, not `!`).
fn base_key(key: gdk::Key, keycode: u32) -> String {
    let display = gdk::Display::default();
    let from_code = display.and_then(|d| d.map_keycode(keycode)).and_then(|v| {
        v.iter().find(|(k, _)| k.level() == 0 && k.group() == 0).or(v.first()).map(|(_, kv)| *kv)
    });
    let k = from_code.unwrap_or(key).to_lower();
    k.name().map(|n| n.to_lowercase()).unwrap_or_default()
}

impl App {
    /// Called from each window's capture-phase key controller.
    pub fn dispatch_key(self: &Rc<Self>, win: &Rc<Win>, key: gdk::Key, keycode: u32, mods: gdk::ModifierType) -> bool {
        for (action, n) in self.resolve_key(win, key, keycode, mods) {
            if self.run_action(win, &action, n) {
                *self.last_shortcut.borrow_mut() = Some(action);
                return true;
            }
        }
        false
    }

    /// Candidate actions for a key press, best first (context, then global).
    pub fn resolve_key(&self, win: &Win, key: gdk::Key, keycode: u32, mods: gdk::ModifierType) -> Vec<(String, u32)> {
        let mut out = Vec::new();
        let name = base_key(key, keycode);
        let press = Accel {
            key: name.clone(),
            ctrl: mods.contains(gdk::ModifierType::CONTROL_MASK),
            shift: mods.contains(gdk::ModifierType::SHIFT_MASK),
            alt: mods.contains(gdk::ModifierType::ALT_MASK),
            super_: mods.contains(gdk::ModifierType::SUPER_MASK) || mods.contains(gdk::ModifierType::META_MASK),
        };
        // Plain typing never matches a global shortcut.
        if !press.ctrl && !press.alt && !press.super_ {
            return out;
        }
        let ctx = self.focus_context(win);
        let all = bindings(self);
        let digit = name.parse::<u32>().ok().filter(|d| (1..=9).contains(d));
        for wanted in [ctx, "global"] {
            for (action, _, c, accel) in &all {
                let Some(a) = accel else { continue };
                if *c != wanted {
                    continue;
                }
                let same_mods = a.ctrl == press.ctrl && a.shift == press.shift && a.alt == press.alt && a.super_ == press.super_;
                if !same_mods {
                    continue;
                }
                let n = if shortcuts::numbered(action) {
                    match digit {
                        Some(d) => d,
                        None => continue,
                    }
                } else if a.key == press.key {
                    0
                } else {
                    continue;
                };
                out.push((action.to_string(), n));
            }
        }
        out
    }

    /// Checks every implemented binding: its Linux keys, turned into a real
    /// keyval/keycode/modifier press, must resolve to that action first.
    pub fn shortcut_selftest(&self, win: &Win) -> Vec<String> {
        let mut report = Vec::new();
        let display = gdk::Display::default();
        for (action, label, ctx, accel) in bindings(self) {
            let Some(a) = accel else { continue };
            if !self.implemented(action) || ctx != "global" {
                continue;
            }
            let cap = {
                let mut c = a.key.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            };
            let Some(key) = gdk::Key::from_name(&a.key).or_else(|| gdk::Key::from_name(&cap)) else {
                report.push(format!("FAIL {action}: unknown key {}", a.key));
                continue;
            };
            let code = display.as_ref().and_then(|d| d.map_keyval(key)).and_then(|v| v.first().map(|k| k.keycode())).unwrap_or(0);
            let mut m = gdk::ModifierType::empty();
            if a.ctrl { m |= gdk::ModifierType::CONTROL_MASK; }
            if a.shift { m |= gdk::ModifierType::SHIFT_MASK; }
            if a.alt { m |= gdk::ModifierType::ALT_MASK; }
            if a.super_ { m |= gdk::ModifierType::SUPER_MASK; }
            let got = self.resolve_key(win, key, code, m).into_iter().next().map(|(a, _)| a);
            let status = if got.as_deref() == Some(action) { "ok  " } else { "FAIL" };
            report.push(format!("{status} {:<34} {:<22} {label}{}", action, a.to_string(), if status == "FAIL" { format!(" (got {got:?})") } else { String::new() }));
        }
        report
    }

    /// Which kind of view has keyboard focus.
    fn focus_context(&self, win: &Win) -> &'static str {
        if self.current_browser(win).is_some() { "browser" } else { "global" }
    }

    /// Runs one action. Returns false when this build does not implement it,
    /// so the key goes on to the terminal.
    pub fn run_action(self: &Rc<Self>, win: &Rc<Win>, action: &str, n: u32) -> bool {
        let w = |name: &str| {
            let _ = WidgetExt::activate_action(&win.window, &format!("win.{name}"), None);
        };
        match action {
            "showShortcuts" => self.show_shortcuts(win),
            "reloadConfiguration" => self.reload_config(),
            "useNewestBackup" => self.request_newest_backup(win),
            "newWindow" => self.new_window(),
            // An open dialog (the diff viewer) keeps Ctrl+N for itself.
            "newBlankWindow" if win.window.visible_dialog().is_some() => return false,
            "newBlankWindow" => self.new_blank_window(),
            "closeWindow" => win.window.close(),
            "toggleFullScreen" => {
                if win.window.is_fullscreen() { win.window.unfullscreen() } else { win.window.fullscreen() }
            }
            "quit" => self.request_quit(),
            "toggleSidebar" => w("toggle-sidebar"),
            "focusSidebar" => {
                win.split.set_show_sidebar(true);
                if let Some(r) = win.list.selected_row() { r.grab_focus(); } else { win.list.grab_focus(); }
            }
            "newTab" | "newLocalWorkspace" => w("new-workspace"),
            "newBrowserWorkspace" => self.new_browser_workspace(win),
            "openFolder" => self.open_folder(win),
            "showNotifications" => w("show-notifications"),
            "jumpToUnread" => w("jump-to-unread"),
            "markOldestUnreadAndJumpNext" => w("mark-oldest-unread-jump-next"),
            "markAllNotificationsRead" => w("mark-all-notifications-read"),
            "clearAllNotifications" => w("clear-all-notifications"),
            "toggleUnread" => {
                if let Some(s) = self.current_surface(win) { self.acknowledge(s); }
            }
            "triggerFlash" => {
                if let Some(s) = self.current_surface(win) { self.flash_surface(s); }
            }
            "nextSurface" => w("next-tab"),
            "prevSurface" => w("prev-tab"),
            "moveSurfaceLeft" => self.move_tab(win, -1),
            "moveSurfaceRight" => self.move_tab(win, 1),
            "selectSurfaceByNumber" => self.select_tab_number(win, n),
            "nextSidebarTab" => self.cycle_workspace(win, 1),
            "prevSidebarTab" => self.cycle_workspace(win, -1),
            "moveWorkspaceUp" => self.shift_workspace(win, -1),
            "moveWorkspaceDown" => self.shift_workspace(win, 1),
            "selectWorkspaceByNumber" => self.select_workspace_number(win, n),
            "focusHistoryBack" | "focusHistoryLast" | "focusHistoryLastSurface" => self.focus_history(win, -1),
            "focusHistoryForward" => self.focus_history(win, 1),
            "renameTab" => self.prompt_rename_tab(win),
            "renameWorkspace" => w("rename-workspace"),
            "closeTab" => w("close-tab"),
            "closeOtherTabsInPane" => self.close_other_tabs(win),
            "closeWorkspace" => w("close-workspace"),
            "newSurface" => w("new-tab"),
            "clearScreenKeepScrollback" => {
                if let Some(s) = self.current_surface(win) {
                    let _ = self.server.call("send", json!({"surface": s, "text": "\u{0c}"}));
                }
            }
            "sizeTerminalToMyWindow" => {
                if let Some(s) = self.current_surface(win) {
                    let _ = self.server.call("set-client-sizing", json!({"surface": s, "enabled": true, "exclusive": true}));
                }
            }
            "focusLeft" => w("focus-left"),
            "focusRight" => w("focus-right"),
            "focusUp" => w("focus-up"),
            "focusDown" => w("focus-down"),
            "focusPreviousPane" => self.cycle_pane(win, -1),
            "focusNextPane" => self.cycle_pane(win, 1),
            "focusPaneByNumber" => self.focus_pane_number(win, n),
            "splitRight" => w("split-right"),
            "splitDown" => w("split-down"),
            "newPaneAutoLayout" => self.split_auto(win),
            "toggleSplitZoom" => w("toggle-zoom"),
            "equalizeSplits" => w("equalize-splits"),
            "resizePaneLeft" => w("resize-left"),
            "resizePaneRight" => w("resize-right"),
            "resizePaneUp" => w("resize-up"),
            "resizePaneDown" => w("resize-down"),
            "increaseWorkspaceTerminalFontSize" => self.change_font(win, 1),
            "decreaseWorkspaceTerminalFontSize" => self.change_font(win, -1),
            "resetWorkspaceTerminalFontSize" => self.change_font(win, 0),
            "splitBrowserRight" => w("split-browser-right"),
            "splitBrowserDown" => w("split-browser-down"),
            "openBrowser" => w("open-browser"),
            "focusBrowserAddressBar" => w("browser-address-bar"),
            "browserBack" => w("browser-back"),
            "browserForward" => w("browser-forward"),
            "browserReload" => w("browser-reload"),
            "browserHardReload" => w("browser-hard-reload"),
            "browserZoomIn" => w("browser-zoom-in"),
            "browserZoomOut" => w("browser-zoom-out"),
            "browserZoomReset" => w("browser-zoom-reset"),
            "toggleBrowserDeveloperTools" | "showBrowserJavaScriptConsole" => w("browser-devtools"),
            other => return self.run_extra_action(win, other, n),
        }
        true
    }

    /// Hook for actions added by later features (palette, find, hints...).
    pub fn run_extra_action(self: &Rc<Self>, win: &Rc<Win>, action: &str, n: u32) -> bool {
        let handlers = self.extra_actions.borrow();
        match handlers.get(action) {
            Some(h) => {
                let h = h.clone();
                drop(handlers);
                h(self, win, n);
                true
            }
            None => false,
        }
    }

    pub fn implemented(&self, action: &str) -> bool {
        const BUILTIN: &[&str] = &[
            "showShortcuts", "reloadConfiguration", "newWindow", "newBlankWindow", "closeWindow", "toggleFullScreen", "quit", "toggleSidebar",
            "focusSidebar", "newTab", "newLocalWorkspace", "newBrowserWorkspace", "openFolder", "showNotifications", "jumpToUnread",
            "markOldestUnreadAndJumpNext", "markAllNotificationsRead", "clearAllNotifications", "toggleUnread", "triggerFlash",
            "nextSurface", "prevSurface", "moveSurfaceLeft", "moveSurfaceRight", "selectSurfaceByNumber", "nextSidebarTab",
            "prevSidebarTab", "moveWorkspaceUp", "moveWorkspaceDown", "selectWorkspaceByNumber", "focusHistoryBack",
            "focusHistoryLast", "focusHistoryLastSurface", "focusHistoryForward", "renameTab", "renameWorkspace", "closeTab",
            "closeOtherTabsInPane", "closeWorkspace", "newSurface", "clearScreenKeepScrollback", "sizeTerminalToMyWindow",
            "focusLeft", "focusRight", "focusUp", "focusDown", "focusPreviousPane", "focusNextPane", "focusPaneByNumber",
            "splitRight", "splitDown", "newPaneAutoLayout", "toggleSplitZoom", "equalizeSplits", "resizePaneLeft",
            "resizePaneRight", "resizePaneUp", "resizePaneDown", "increaseWorkspaceTerminalFontSize",
            "decreaseWorkspaceTerminalFontSize", "resetWorkspaceTerminalFontSize", "splitBrowserRight", "splitBrowserDown",
            "openBrowser", "focusBrowserAddressBar", "browserBack", "browserForward", "browserReload", "browserHardReload",
            "browserZoomIn", "browserZoomOut", "browserZoomReset", "toggleBrowserDeveloperTools", "showBrowserJavaScriptConsole",
        ];
        BUILTIN.contains(&action) || self.extra_actions.borrow().contains_key(action)
    }

    // ---- action helpers ----

    fn new_browser_workspace(self: &Rc<Self>, win: &Rc<Win>) {
        self.new_workspace(&win.id);
        if let Some(p) = self.current_pane(win) {
            let term = self.current_surface(win);
            self.new_browser_tab(win, p, "https://cmux.com");
            if let Some(t) = term {
                self.close_surface_and_terminal(t);
            }
        }
        self.refresh_now();
    }

    fn open_folder(self: &Rc<Self>, win: &Rc<Win>) {
        let dialog = gtk::FileDialog::builder().title("Open Folder").modal(true).build();
        let this = Rc::downgrade(self);
        let id = win.id.clone();
        dialog.select_folder(Some(&win.window), None::<&gio::Cancellable>, move |res| {
            if let (Some(app), Ok(f)) = (this.upgrade(), res)
                && let Some(p) = f.path()
            {
                app.new_workspace_in(&id, Some(p.to_string_lossy().to_string()));
            }
        });
    }

    fn move_tab(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let (Some(pane), Some(s)) = (self.current_pane(win), self.current_surface(win)) else { return };
        let idx = {
            let tree = self.tree.borrow();
            let Some((_, _, p)) = tree.locate_pane(pane) else { return };
            let i = p.tabs.iter().position(|t| t.surface == s).unwrap_or(0) as i64;
            let to = (i + delta).clamp(0, p.tabs.len() as i64 - 1);
            // move-tab reads the index before the tab is taken out, so a
            // move to the right names the slot after the target.
            if to > i { (to + 1) as usize } else { to as usize }
        };
        let _ = self.server.call("move-tab", json!({"surface": s, "pane": pane, "index": idx}));
        self.refresh_now();
    }

    fn select_tab_number(self: &Rc<Self>, win: &Rc<Win>, n: u32) {
        let Some(pane) = self.current_pane(win) else { return };
        let s = {
            let tree = self.tree.borrow();
            let Some((_, _, p)) = tree.locate_pane(pane) else { return };
            // Mac: 9 selects the last tab.
            let i = if n == 9 { p.tabs.len().saturating_sub(1) } else { n as usize - 1 };
            p.tabs.get(i).map(|t| t.surface)
        };
        if let Some(s) = s {
            self.select_tab(&win.id, pane, s);
        }
    }

    fn cycle_workspace(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let vis = win.visible.borrow().clone();
        if vis.is_empty() {
            return;
        }
        let cur = win.selected.borrow().clone();
        let i = cur.and_then(|k| vis.iter().position(|v| *v == k)).unwrap_or(0) as i64;
        let k = vis[((i + delta).rem_euclid(vis.len() as i64)) as usize].clone();
        self.select_workspace(&win.id, &k);
    }

    fn shift_workspace(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let Some(k) = win.selected.borrow().clone() else { return };
        self.row_action(win, &k, if delta < 0 { "up" } else { "down" });
    }

    fn select_workspace_number(self: &Rc<Self>, win: &Rc<Win>, n: u32) {
        let vis = win.visible.borrow().clone();
        let i = if n == 9 { vis.len().saturating_sub(1) } else { n as usize - 1 };
        if let Some(k) = vis.get(i) {
            self.select_workspace(&win.id, k);
        }
    }

    fn panes_in_order(&self, win: &Win) -> Vec<u64> {
        let Some(k) = win.selected.borrow().clone() else { return vec![] };
        let tree = self.tree.borrow();
        tree.workspace(&k).and_then(|w| w.main_screen()).map(|s| s.pane_order()).unwrap_or_default()
    }

    fn focus_pane_id(self: &Rc<Self>, win: &Rc<Win>, pane: u64) {
        let s = {
            let tree = self.tree.borrow();
            let Some((_, _, p)) = tree.locate_pane(pane) else { return };
            win.selected_tab.borrow().get(&pane).copied().or(p.tabs.get(p.active_tab).map(|t| t.surface))
        };
        if let Some(s) = s {
            self.focus_surface(win, s);
        }
    }

    pub fn cycle_pane(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let order = self.panes_in_order(win);
        let Some(cur) = self.current_pane(win) else { return };
        if order.is_empty() {
            return;
        }
        let i = order.iter().position(|p| *p == cur).unwrap_or(0) as i64;
        self.focus_pane_id(win, order[((i + delta).rem_euclid(order.len() as i64)) as usize]);
    }

    fn focus_pane_number(self: &Rc<Self>, win: &Rc<Win>, n: u32) {
        let order = self.panes_in_order(win);
        if let Some(p) = order.get(n as usize - 1) {
            self.focus_pane_id(win, *p);
        }
    }

    /// Focus history: surfaces in the order they were focused.
    pub fn note_focus(&self, surface: u64) {
        let mut h = self.focus_history.borrow_mut();
        let (list, pos) = &mut *h;
        if list.get(*pos) == Some(&surface) {
            return;
        }
        list.truncate(*pos + 1);
        list.retain(|s| *s != surface);
        list.push(surface);
        if list.len() > 100 {
            list.remove(0);
        }
        *pos = list.len() - 1;
    }

    fn focus_history(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let target = {
            let mut h = self.focus_history.borrow_mut();
            let (list, pos) = &mut *h;
            let np = *pos as i64 + delta;
            if np < 0 || np as usize >= list.len() {
                return;
            }
            *pos = np as usize;
            list[*pos]
        };
        let key = self.tree.borrow().locate_surface(target).map(|(w, ..)| w.key.clone());
        if let Some(k) = key {
            self.navigating_history.set(true);
            self.select_workspace(&win.id, &k);
            self.focus_surface(win, target);
            self.navigating_history.set(false);
        }
    }

    fn prompt_rename_tab(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(s) = self.current_surface(win) else { return };
        let current = self.tree.borrow().locate_surface(s).map(|(_, _, p, i)| p.tabs[i].label()).unwrap_or_default();
        let this = Rc::downgrade(self);
        crate::app::prompt(&win.window, "Rename Tab", &current, move |name| {
            if let Some(app) = this.upgrade() {
                let _ = app.server.call("rename-surface", json!({"surface": s, "name": name}));
                app.refresh_now();
            }
        });
    }

    fn close_other_tabs(self: &Rc<Self>, win: &Rc<Win>) {
        let (Some(pane), Some(keep)) = (self.current_pane(win), self.current_surface(win)) else { return };
        let others: Vec<u64> = self
            .tree
            .borrow()
            .locate_pane(pane)
            .map(|(_, _, p)| p.tabs.iter().map(|t| t.surface).filter(|s| *s != keep).collect())
            .unwrap_or_default();
        for s in others {
            self.close_tab(s);
        }
    }

    /// Mac "New Pane (Auto Layout)": split the larger side of the pane.
    fn split_auto(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(p) = self.current_pane(win) else { return };
        let dir = win
            .current_view()
            .and_then(|v| v.panes.borrow().get(&p).map(|pv| if pv.frame.width() >= pv.frame.height() * 2 { "right" } else { "down" }))
            .unwrap_or("right");
        self.split(&win.id, p, dir);
    }

    fn change_font(self: &Rc<Self>, win: &Rc<Win>, step: i32) {
        let Some(k) = win.selected.borrow().clone() else { return };
        {
            let mut steps = self.font_steps.borrow_mut();
            let e = steps.entry(k).or_insert(0);
            *e = if step == 0 { 0 } else { (*e + step).clamp(-6, 20) };
        }
        for tv in win.terms.borrow().values() {
            self.apply_look(tv);
        }
    }

    pub fn reload_config(self: &Rc<Self>) {
        self.reload_look();
        self.load_settings();
    }

    /// Keyboard Shortcuts sheet (Mac: All Shortcuts).
    pub fn show_shortcuts(self: &Rc<Self>, win: &Rc<Win>) {
        let dialog = adw::Dialog::new();
        dialog.set_title("Keyboard Shortcuts");
        dialog.set_content_width(560);
        dialog.set_content_height(640);
        let page = adw::PreferencesPage::new();
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search shortcuts"));
        search.set_margin_top(6);
        search.set_margin_start(12);
        search.set_margin_end(12);
        let groups = [
            ("global", "General"),
            ("browser", "Browser"),
            ("canvas", "Canvas"),
            ("palette", "Command Palette"),
            ("files", "Files"),
            ("markdown", "Markdown Viewer"),
            ("diff", "Diff Viewer"),
            ("simulator", "Simulator"),
        ];
        let mut rows: Vec<(adw::ActionRow, String)> = Vec::new();
        let all = bindings(self);
        for (ctx, title) in groups {
            let group = adw::PreferencesGroup::new();
            group.set_title(title);
            let mut any = false;
            for (action, label, c, accel) in &all {
                if *c != ctx {
                    continue;
                }
                any = true;
                let row = adw::ActionRow::new();
                row.set_title(&glib::markup_escape_text(label));
                let mut keys = accel.as_ref().map(|a| a.to_string()).unwrap_or_else(|| "Unassigned".into());
                if shortcuts::numbered(action) {
                    keys = keys.replace("+1", "+1…9");
                }
                let k = gtk::Label::new(Some(&keys));
                k.add_css_class("dim-label");
                k.add_css_class("monospace");
                row.add_suffix(&k);
                if !self.implemented(action) {
                    row.set_subtitle("Not available on Linux yet");
                    row.add_css_class("dim-label");
                }
                rows.push((row.clone(), format!("{label} {keys}").to_lowercase()));
                group.add(&row);
            }
            if any {
                page.add(&group);
            }
        }
        search.connect_search_changed(move |e| {
            let q = e.text().to_lowercase();
            for (r, text) in &rows {
                r.set_visible(q.is_empty() || text.contains(&q));
            }
        });
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bx.append(&search);
        bx.append(&page);
        page.set_vexpand(true);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        tv.set_content(Some(&bx));
        dialog.set_child(Some(&tv));
        dialog.present(Some(&win.window));
    }
}
