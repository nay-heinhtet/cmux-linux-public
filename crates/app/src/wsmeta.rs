//! Workspace row extras (Mac sidebar row menu): description, status lanes,
//! color, pin, groups, checklist, read/unread, multi-select, move to
//! window, merge, show in files, reopen closed. Stored in the shared
//! `workspace-meta` projection (see `core::wsmeta`).

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::wsmeta::{self, Store, WsMeta};
use gtk::{gio, glib};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const SUBJECT: &str = "workspace-meta";

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
    /// Rows picked with Ctrl+click (Mac multi-select).
    static MARKED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Recently closed workspaces: (name, cwd), newest last.
    static CLOSED: RefCell<Vec<(String, Option<String>)>> = const { RefCell::new(Vec::new()) };
}

pub fn store() -> Store {
    STORE.with(|s| s.borrow().clone())
}

pub fn meta(key: &str) -> WsMeta {
    STORE.with(|s| s.borrow().get(key))
}

pub fn is_marked(key: &str) -> bool {
    MARKED.with(|m| m.borrow().contains(key))
}

pub fn toggle_marked(key: &str) {
    MARKED.with(|m| {
        let mut m = m.borrow_mut();
        if !m.remove(key) {
            m.insert(key.to_string());
        }
    });
}

pub fn clear_marked() {
    MARKED.with(|m| m.borrow_mut().clear());
}

/// The rows a row-menu action applies to: the marked set when the clicked
/// row is in it, else just that row.
pub fn targets(key: &str) -> Vec<String> {
    MARKED.with(|m| {
        let m = m.borrow();
        if m.contains(key) && m.len() > 1 { m.iter().cloned().collect() } else { vec![key.to_string()] }
    })
}

pub fn remember_closed(name: String, cwd: Option<String>) {
    CLOSED.with(|c| {
        let mut c = c.borrow_mut();
        c.push((name, cwd));
        let n = c.len();
        if n > 20 {
            c.drain(..n - 20);
        }
    });
}

impl App {
    pub fn sync_wsmeta(&self) {
        let v = self.server.call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT})).ok();
        let st: Store = v.as_ref().and_then(|v| v.get("projection")).and_then(|p| serde_json::from_value(p.clone()).ok()).unwrap_or_default();
        STORE.with(|s| *s.borrow_mut() = st);
    }

    /// Read-modify-write of the shared store (compare-and-swap, retried).
    pub fn wsmeta_update(self: &Rc<Self>, f: impl Fn(&mut Store)) {
        let live: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        for attempt in 0..5 {
            let cur = self.server.call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT})).ok();
            let rev = cur.as_ref().and_then(|c| c.get("projection_revision")).and_then(Value::as_u64).unwrap_or(0);
            let mut st: Store = cur.as_ref().and_then(|c| c.get("projection")).and_then(|p| serde_json::from_value(p.clone()).ok()).unwrap_or_default();
            f(&mut st);
            st.prune(&live);
            let mut req = json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT, "schema_version": 1,
                "projection": st, "origin": "cmux-linux", "mutation_id": format!("wsmeta-{}-{rev}-{attempt}", std::process::id())});
            if rev > 0 {
                req["expected_projection_revision"] = json!(rev);
            }
            if self.server.call("put-frontend-projection", req).is_ok() {
                STORE.with(|s| *s.borrow_mut() = st);
                self.rerender();
                self.refresh_sidebars();
                return;
            }
        }
        self.error("Could not save the workspace change");
    }

    pub fn wsmeta_edit(self: &Rc<Self>, keys: &[String], f: impl Fn(&mut WsMeta)) {
        let keys = keys.to_vec();
        self.wsmeta_update(move |st| {
            for k in &keys {
                st.edit(k, &f);
            }
        });
    }

    pub fn move_group(self: &Rc<Self>, src: &str, target: &str, after: bool) {
        let (src, target) = (src.to_string(), target.to_string());
        self.wsmeta_update(move |st| {
            let (lines, _) = cmux_linux_core::wsmeta::display(&st.workspaces.keys().cloned().collect::<Vec<_>>(), st);
            let shown: Vec<String> = lines.iter().filter_map(|l| match l {
                cmux_linux_core::wsmeta::Line::Header { name, .. } => Some(name.clone()),
                _ => None,
            }).collect();
            st.move_group(&shown, &src, &target, after);
        });
    }

    pub fn toggle_group(self: &Rc<Self>, name: &str) {
        let name = name.to_string();
        self.wsmeta_update(move |st| {
            if !st.collapsed.iter().any(|g| *g == name) {
                st.collapsed.push(name.clone());
            } else {
                st.collapsed.retain(|g| *g != name);
            }
        });
    }

    /// The status lane shown on a row: the manual one, else inferred.
    pub fn workspace_status(&self, key: &str) -> (String, bool) {
        if let Some(s) = meta(key).status {
            return (s, true);
        }
        let tree = self.tree.borrow();
        let Some(ws) = tree.workspace(key) else { return ("todo".into(), false) };
        let m = self.meta.borrow();
        let states: Vec<String> = ws.all_tabs().filter_map(|(_, t)| m.agents.get(&t.surface).cloned()).collect();
        let prs = m.workspaces.get(key).map(|w| w.pull_requests.clone()).unwrap_or_default();
        let open = prs.iter().any(|p| p.state.eq_ignore_ascii_case("open"));
        let closed = !prs.is_empty() && prs.iter().all(|p| !p.state.eq_ignore_ascii_case("open"));
        (wsmeta::inferred_status(states.iter().any(|s| s == "blocked"), states.iter().any(|s| s == "working"), open, closed).to_string(), false)
    }

    /// Row-menu actions on workspace metadata (`m-…` names).
    pub fn wsmeta_action(self: &Rc<Self>, win: &Rc<Win>, key: &str, name: &str) {
        let keys = targets(key);
        let first = meta(key);
        // `name=value` skips the prompt (scripts and tests).
        if let Some((n, v)) = name.split_once('=') {
            let v = v.trim().to_string();
            match n {
                "m-describe" => self.wsmeta_edit(&keys, move |m| m.description = (!v.is_empty()).then(|| v.clone())),
                "m-group" => {
                    self.wsmeta_edit(&keys, move |m| m.group = (!v.is_empty()).then(|| v.clone()));
                    clear_marked();
                    self.refresh_sidebars();
                }
                "m-color-custom" => {
                    if let Some(c) = wsmeta::normalize_color(&v) {
                        self.wsmeta_edit(&keys, move |m| m.color = Some(c.clone()));
                    }
                }
                "m-todo-add" => self.wsmeta_edit(&keys, move |m| m.todos.push(wsmeta::Todo { text: v.clone(), done: false })),
                "m-todo-toggle" => {
                    let i: usize = v.parse().unwrap_or(0);
                    self.wsmeta_edit(&keys, move |m| {
                        if let Some(t) = m.todos.get_mut(i) {
                            t.done = !t.done;
                        }
                    });
                }
                _ => {}
            }
            return;
        }
        match name {
            "m-describe" => {
                let this = self.clone();
                crate::app::prompt(&win.window, &tr("Workspace Description"), first.description.as_deref().unwrap_or(""), move |t| {
                    let t = t.trim().to_string();
                    this.wsmeta_edit(&keys, move |m| m.description = (!t.is_empty()).then(|| t.clone()));
                });
            }
            "m-describe-clear" => self.wsmeta_edit(&keys, |m| m.description = None),
            "m-done" => self.wsmeta_edit(&keys, |m| m.status = Some("done".into())),
            "m-status-cycle" => {
                let next = wsmeta::next_status(&self.workspace_status(key).0).to_string();
                self.wsmeta_edit(&keys, move |m| m.status = Some(next.clone()));
            }
            "m-status-clear" => self.wsmeta_edit(&keys, |m| m.status = None),
            s if s.starts_with("m-status-") => {
                let lane = s.trim_start_matches("m-status-").to_string();
                self.wsmeta_edit(&keys, move |m| m.status = Some(lane.clone()));
            }
            "m-pin" => {
                let pin = !first.pinned;
                self.wsmeta_edit(&keys, move |m| m.pinned = pin);
            }
            "m-color-clear" => self.wsmeta_edit(&keys, |m| m.color = None),
            "m-color-custom" => {
                let this = self.clone();
                crate::app::prompt(&win.window, &tr("Custom Color (#RRGGBB)"), first.color.as_deref().unwrap_or("#"), move |t| match wsmeta::normalize_color(&t) {
                    Some(c) => this.wsmeta_edit(&keys, move |m| m.color = Some(c.clone())),
                    None => this.error(&format!("Not a color: {t}")),
                });
            }
            s if s.starts_with("m-color-") => {
                let i: usize = s.trim_start_matches("m-color-").parse().unwrap_or(0);
                let hex = wsmeta::COLORS.get(i).map(|c| c.1.to_string());
                self.wsmeta_edit(&keys, move |m| m.color = hex.clone());
            }
            "m-group" => {
                let this = self.clone();
                crate::app::prompt(&win.window, &tr("Group Name"), first.group.as_deref().unwrap_or(""), move |t| {
                    let g = t.trim().to_string();
                    this.wsmeta_edit(&keys, move |m| m.group = (!g.is_empty()).then(|| g.clone()));
                    clear_marked();
                });
            }
            "m-ungroup" => self.wsmeta_edit(&keys, |m| m.group = None),
            "m-read" => {
                let ids: Vec<String> = {
                    let tree = self.tree.borrow();
                    let terms: Vec<String> = keys.iter().filter_map(|k| tree.workspace(k)).flat_map(|w| w.terminal_ids()).collect();
                    self.meta.borrow().notifications.iter().filter(|n| n.terminal.as_ref().is_some_and(|t| terms.contains(t))).map(|n| n.id.clone()).collect()
                };
                self.mark_read(&ids);
                for k in &keys {
                    let surfaces: Vec<u64> = self.tree.borrow().workspace(k).map(|w| w.all_tabs().map(|(_, t)| t.surface).collect()).unwrap_or_default();
                    for s in surfaces {
                        let _ = self.server.call("ack-tab-notifications", json!({"surface": s}));
                    }
                }
                self.wsmeta_edit(&keys, |m| m.unread = false);
            }
            "m-unread" => self.wsmeta_edit(&keys, |m| m.unread = true),
            "m-clear-latest" => {
                let latest = {
                    let tree = self.tree.borrow();
                    let terms: Vec<String> = tree.workspace(key).map(|w| w.terminal_ids()).unwrap_or_default();
                    self.meta.borrow().notifications.iter().find(|n| n.terminal.as_ref().is_some_and(|t| terms.contains(t))).and_then(|n| n.terminal.clone())
                };
                if let Some(t) = latest {
                    let params = json!({"machine": "current", "session": "current", "terminal_id": t});
                    if let Err(e) = self.raw_operation("notification.clear", params, true) {
                        self.error(&format!("Clear failed: {e}"));
                    }
                    self.meta.borrow_mut().notifications.retain(|n| n.terminal.as_deref() != Some(t.as_str()));
                    self.refresh_sidebars();
                }
            }
            "m-checklist" => self.show_checklist(win, key),
            "m-files" => {
                if let Some(dir) = crate::settings_ui::workspace_dir(key).or_else(|| self.workspace_cwd(key)) {
                    crate::app::open_uri(&format!("file://{dir}"));
                }
            }
            "m-new-window" => {
                for w in self.windows.borrow().iter() {
                    w.claims.borrow_mut().retain(|k| !keys.contains(k));
                }
                let st = cmux_linux_core::state::WindowState { id: crate::app::new_id(), blank: true, ..Default::default() };
                let nw = self.open_window(&st);
                nw.claims.borrow_mut().extend(keys.iter().cloned());
                self.move_layouts(&keys, &nw.saved_layouts);
                *nw.selected.borrow_mut() = keys.first().cloned();
                nw.window.present();
                self.refresh_now();
                self.save_moved();
            }
            s if s.starts_with("m-window-") => {
                let id = s.trim_start_matches("m-window-");
                let wins = self.windows.borrow().clone();
                for w in &wins {
                    w.claims.borrow_mut().retain(|k| !keys.contains(k));
                }
                if let Some(t) = wins.iter().find(|w| w.id == id) {
                    for k in &keys {
                        self.claim(t, k);
                    }
                    self.move_layouts(&keys, &t.saved_layouts);
                    *t.selected.borrow_mut() = keys.first().cloned();
                }
                if id == "synced" {
                    self.move_layouts(&keys, &self.synced_layouts);
                }
                self.refresh_now();
                self.save_moved();
                // No synced window open: open one, so the move is visible.
                if id == "synced"
                    && let Some(key) = keys.first()
                    && let Some(w) = self.window_for(key)
                {
                    w.window.present();
                }
            }
            s if s.starts_with("m-merge-") => {
                let dest: u64 = s.trim_start_matches("m-merge-").parse().unwrap_or(0);
                for k in &keys {
                    let surfaces: Vec<u64> = self.tree.borrow().workspace(k).map(|w| w.all_tabs().map(|(_, t)| t.surface).collect()).unwrap_or_default();
                    for sfc in surfaces {
                        if let Err(e) = self.server.call("move-tab-to-workspace", json!({"surface": sfc, "workspace": dest})) {
                            self.error(&format!("Merge failed: {e}"));
                            return;
                        }
                    }
                }
                // The emptied workspaces go away, as on the Mac.
                self.refresh_now();
                for k in &keys {
                    let empty = self.tree.borrow().workspace(k).is_some_and(|w| w.all_tabs().next().is_none());
                    if empty {
                        let _ = self.server.call("close-workspace", json!({"key": k, "origin": self.origin, "mutation_id": crate::app::new_id()}));
                    }
                }
                self.refresh_now();
            }
            _ => {}
        }
    }

    fn workspace_cwd(&self, key: &str) -> Option<String> {
        let s = self.tree.borrow().workspace(key)?.all_tabs().find(|(_, t)| !t.is_browser()).map(|(_, t)| t.surface)?;
        self.surface_cwd(s)
    }

    /// Mac `reopenClosedWorkspace`: a new workspace with the closed one's
    /// name, in its folder.
    pub fn reopen_closed_workspace(self: &Rc<Self>, win: &Rc<Win>) {
        let Some((name, cwd)) = CLOSED.with(|c| c.borrow_mut().pop()) else {
            win.toasts.add_toast(adw::Toast::new(&tr("No closed workspace to reopen")));
            return;
        };
        let before: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        self.new_workspace_in(&win.id, cwd);
        let new = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).find(|k| !before.contains(k));
        if let Some(k) = new {
            let _ = self.server.call("rename-workspace", json!({"key": k, "name": name, "origin": self.origin, "mutation_id": crate::app::new_id()}));
            self.refresh_now();
        }
    }

    /// Checklist dialog (Mac workspace todos): add, tick, remove.
    pub fn show_checklist(self: &Rc<Self>, win: &Rc<Win>, key: &str) {
        let dialog = adw::Dialog::new();
        let name = self.tree.borrow().workspace(key).map(|w| w.display_name()).unwrap_or_default();
        dialog.set_title(&format!("{} — {name}", tr("Checklist")));
        dialog.set_content_width(420);
        dialog.set_content_height(420);
        let tv = adw::ToolbarView::new();
        tv.add_top_bar(&adw::HeaderBar::new());
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some(&tr("Add an item")));
        let vbox = gtk::Box::new(gtk::Orientation::Vertical, 12);
        for m in [&vbox] {
            m.set_margin_top(12);
            m.set_margin_bottom(12);
            m.set_margin_start(12);
            m.set_margin_end(12);
        }
        vbox.append(&entry);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_child(Some(&list));
        vbox.append(&scroll);
        tv.set_content(Some(&vbox));
        dialog.set_child(Some(&tv));
        let fill: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let (this, k, l) = (self.clone(), key.to_string(), list.clone());
        let f2 = fill.clone();
        let fill_fn: Rc<dyn Fn()> = Rc::new(move || {
            while let Some(c) = l.first_child() {
                l.remove(&c);
            }
            for (i, t) in meta(&k).todos.iter().enumerate() {
                let row = adw::ActionRow::new();
                row.set_title(&glib::markup_escape_text(&t.text));
                let check = gtk::CheckButton::new();
                check.set_active(t.done);
                row.add_prefix(&check);
                row.set_activatable_widget(Some(&check));
                let (this2, k2, f3) = (this.clone(), k.clone(), f2.clone());
                check.connect_toggled(move |c| {
                    let on = c.is_active();
                    this2.wsmeta_edit(std::slice::from_ref(&k2), move |m| {
                        if let Some(t) = m.todos.get_mut(i) {
                            t.done = on;
                        }
                    });
                    let _ = &f3;
                });
                let del = gtk::Button::from_icon_name("user-trash-symbolic");
                del.add_css_class("flat");
                del.set_valign(gtk::Align::Center);
                let (this3, k3, f4) = (this.clone(), k.clone(), f2.clone());
                del.connect_clicked(move |_| {
                    this3.wsmeta_edit(std::slice::from_ref(&k3), move |m| {
                        if i < m.todos.len() {
                            m.todos.remove(i);
                        }
                    });
                    if let Some(f) = f4.borrow().clone() {
                        f();
                    }
                });
                row.add_suffix(&del);
                l.append(&row);
            }
        });
        *fill.borrow_mut() = Some(fill_fn.clone());
        fill_fn();
        let (this, k) = (self.clone(), key.to_string());
        entry.connect_activate(move |e| {
            let t = e.text().trim().to_string();
            if t.is_empty() {
                return;
            }
            e.set_text("");
            this.wsmeta_edit(std::slice::from_ref(&k), move |m| m.todos.push(wsmeta::Todo { text: t.clone(), done: false }));
            fill_fn();
        });
        dialog.present(Some(&win.window));
    }

    /// Shortcut-table actions for workspace extras.
    pub fn register_wsmeta(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        let on_sel = |name: &'static str| -> Rc<dyn Fn(&Rc<App>, &Rc<Win>, u32)> {
            Rc::new(move |app, win, _| {
                // Let go of the selection first: the action redraws, which writes it.
                let selected = win.selected.borrow().clone();
                if let Some(k) = selected {
                    app.wsmeta_action(win, &k, name);
                }
            })
        };
        ex.insert("markWorkspaceDone".into(), on_sel("m-done"));
        ex.insert("cycleWorkspaceStatus".into(), on_sel("m-status-cycle"));
        ex.insert("editWorkspaceDescription".into(), on_sel("m-describe"));
        ex.insert("toggleWorkspacePinned".into(), on_sel("m-pin"));
        ex.insert("newWorkspaceGroup".into(), on_sel("m-group"));
        ex.insert("groupSelectedWorkspaces".into(), on_sel("m-group"));
        ex.insert("reopenClosedWorkspace".into(), Rc::new(|app, win, _| app.reopen_closed_workspace(win)));
    }
}

/// The extra entries of a row's context menu, as (section, [(label, action)]).
pub fn row_menu_sections(app: &App, win: &Win, key: &str) -> Vec<gio::Menu> {
    let m = meta(key);
    let multi = targets(key).len() > 1;
    let mut out = Vec::new();
    let s1 = gio::Menu::new();
    s1.append(Some(&tr(if m.description.is_some() { "Edit Description…" } else { "Add Description…" })), Some("row.m-describe"));
    if m.description.is_some() {
        s1.append(Some(&tr("Clear Description")), Some("row.m-describe-clear"));
    }
    s1.append(Some(&tr(if multi { "Mark Workspaces as Done" } else { "Mark Workspace as Done" })), Some("row.m-done"));
    let status = gio::Menu::new();
    for lane in wsmeta::STATUSES {
        status.append(Some(&tr(wsmeta::status_label(lane))), Some(&format!("row.m-status-{lane}")));
    }
    status.append(Some(&tr("Automatic")), Some("row.m-status-clear"));
    s1.append_submenu(Some(&tr("Status")), &status);
    s1.append(Some(&tr("Checklist…")), Some("row.m-checklist"));
    out.push(s1);
    let s2 = gio::Menu::new();
    s2.append(Some(&tr(if m.pinned { "Unpin Workspace" } else { "Pin Workspace" })), Some("row.m-pin"));
    let colors = gio::Menu::new();
    for (i, (name, _)) in wsmeta::COLORS.iter().enumerate() {
        colors.append(Some(&tr(name)), Some(&format!("row.m-color-{i}")));
    }
    colors.append(Some(&tr("Custom…")), Some("row.m-color-custom"));
    colors.append(Some(&tr("Clear Color")), Some("row.m-color-clear"));
    s2.append_submenu(Some(&tr("Workspace Color")), &colors);
    s2.append(Some(&tr(if multi { "Group Selected Workspaces…" } else { "Move to Group…" })), Some("row.m-group"));
    if m.group.is_some() {
        s2.append(Some(&tr("Remove from Group")), Some("row.m-ungroup"));
    }
    out.push(s2);
    let s3 = gio::Menu::new();
    s3.append(Some(&tr("Mark as Read")), Some("row.m-read"));
    s3.append(Some(&tr("Mark as Unread")), Some("row.m-unread"));
    s3.append(Some(&tr("Clear Latest Notification")), Some("row.m-clear-latest"));
    out.push(s3);
    let s4 = gio::Menu::new();
    let wins = gio::Menu::new();
    for (i, w) in app.windows.borrow().iter().enumerate() {
        if w.blank && w.id != win.id {
            wins.append(Some(&format!("{} {}", tr("Window"), i + 1)), Some(&format!("row.m-window-{}", w.id)));
        }
    }
    if win.blank {
        wins.append(Some(&tr("Synced Windows")), Some("row.m-window-synced"));
    }
    wins.append(Some(&tr("New Blank Window")), Some("row.m-new-window"));
    s4.append_submenu(Some(&tr("Move Workspace to Window")), &wins);
    let merge = gio::Menu::new();
    for w in app.tree.borrow().workspaces.iter().filter(|w| w.key != key && win.visible.borrow().contains(&w.key)) {
        merge.append(Some(&w.display_name()), Some(&format!("row.m-merge-{}", w.id)));
    }
    s4.append_submenu(Some(&tr("Merge Workspace into")), &merge);
    s4.append(Some(&tr("Show in Files")), Some("row.m-files"));
    out.push(s4);
    out
}

/// Action names the row menu needs registered (all `m-…` entries).
pub fn row_menu_actions(app: &App, win: &Win, key: &str) -> Vec<String> {
    let mut v: Vec<String> = [
        "m-describe", "m-describe-clear", "m-done", "m-status-clear", "m-checklist", "m-pin", "m-color-custom", "m-color-clear", "m-group",
        "m-ungroup", "m-read", "m-unread", "m-clear-latest", "m-new-window", "m-window-synced", "m-files",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.extend(wsmeta::STATUSES.iter().map(|l| format!("m-status-{l}")));
    v.extend((0..wsmeta::COLORS.len()).map(|i| format!("m-color-{i}")));
    v.extend(app.windows.borrow().iter().filter(|w| w.id != win.id).map(|w| format!("m-window-{}", w.id)));
    v.extend(app.tree.borrow().workspaces.iter().filter(|w| w.key != key).map(|w| format!("m-merge-{}", w.id)));
    v
}

/// The colored strip / group header widgets used by the sidebar.
pub fn color_strip(hex: &str) -> gtk::Widget {
    let area = gtk::DrawingArea::new();
    area.set_content_width(4);
    area.set_vexpand(true);
    let rgba = gtk::gdk::RGBA::parse(hex).unwrap_or(gtk::gdk::RGBA::BLACK);
    area.set_draw_func(move |_, cr, w, h| {
        cr.set_source_rgba(rgba.red() as f64, rgba.green() as f64, rgba.blue() as f64, 1.0);
        cr.rectangle(0.0, 0.0, w as f64, h as f64);
        let _ = cr.fill();
    });
    area.upcast()
}
