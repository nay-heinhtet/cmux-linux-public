//! Application state shared by all windows.

use crate::server::{AppEvent, Server};
use crate::sidebar::RowData;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::model::{Tab, Tree, Workspace};
use cmux_linux_core::state::{WindowState, WindowsFile};
use cmux_linux_core::windows::{self, FRONTEND, PROJECTION_SCHEMA, WindowProjection};
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct App {
    pub gtk_app: adw::Application,
    pub server: Server,
    pub tree: RefCell<Tree>,
    pub windows: RefCell<Vec<Rc<Win>>>,
    refresh_pending: Cell<bool>,
    fit_pending: Cell<bool>,
    /// Workspaces already told to size terminals by the latest view.
    sized_workspaces: RefCell<std::collections::HashSet<u64>>,
    quitting: Cell<bool>,
    pub origin: String,
    pub meta: RefCell<crate::meta::MetaUpdate>,
    pub meta_targets: crate::meta::Targets,
    /// The open question dialog and its handler, so tests can answer it.
    pending_dialog: RefCell<Option<(adw::AlertDialog, Rc<dyn Fn(&str)>)>>,
    /// Blocked agents the person has already looked at (local, like focus).
    seen_blocked: RefCell<std::collections::HashSet<u64>>,
    /// Notifications dismissed from the panel (hidden locally).
    pub dismissed_notes: RefCell<std::collections::HashSet<String>>,
    pub hook_dialog: RefCell<Option<adw::AlertDialog>>,
    cell_reported: Cell<bool>,
    save_pending: Cell<bool>,
    pub look: RefCell<cmux_linux_core::ghostty::TerminalLook>,
    pub look_css: gtk::CssProvider,
    pub look_monitors: RefCell<Vec<gio::FileMonitor>>,
    /// Workspace key -> font size steps (Mac: workspace terminal font size).
    pub font_steps: RefCell<std::collections::HashMap<String, i32>>,
    /// Action id -> user accelerator from config.toml `[shortcuts]`.
    pub shortcut_overrides: RefCell<std::collections::HashMap<String, String>>,
    pub last_shortcut: RefCell<Option<String>>,
    /// Actions registered by later features (palette, find, hints, ...).
    pub extra_actions: RefCell<std::collections::HashMap<String, Rc<dyn Fn(&Rc<App>, &Rc<Win>, u32)>>>,
    pub focus_history: RefCell<(Vec<u64>, usize)>,
    pub navigating_history: Cell<bool>,
    pub settings: RefCell<toml::Table>,
    #[allow(clippy::type_complexity)]
    #[allow(clippy::type_complexity)]
    pub hints: RefCell<Option<crate::hints::HintState>>,
    pub ssh_workspaces: RefCell<std::collections::HashMap<String, crate::ssh::SshWorkspace>>,
    pub ssh_tunnels: RefCell<std::collections::HashMap<String, crate::ssh::Tunnel>>,
    /// Placeholder surfaces of hibernated agents, and those being woken.
    pub hibernated: RefCell<std::collections::HashSet<u64>>,
    pub waking: RefCell<std::collections::HashSet<u64>>,
    /// Canvas layout state per workspace key (shared `canvas` projection).
    pub canvas: RefCell<std::collections::HashMap<String, cmux_linux_core::canvas::CanvasState>>,
    pub search_dialog: RefCell<Option<(adw::Dialog, Rc<dyn Fn()>)>>,
    pub palette_dialog: RefCell<Option<(adw::Dialog, gtk::SearchEntry, Rc<dyn Fn()>)>>,
    pub hook_checks: RefCell<Vec<(String, gtk::CheckButton)>>,
    /// False until the saved window state has been read from the server.
    pub projections_loaded: Cell<bool>,
    /// Windows closed before their saved state could be read.
    pub closed_unloaded: RefCell<Vec<String>>,
    /// Browser tab id -> the window that has its live page.
    pub browser_holders: RefCell<std::collections::HashMap<String, String>>,
    /// Saved layouts of every workspace no blank window holds.
    pub synced_layouts: Rc<RefCell<std::collections::BTreeMap<String, cmux_linux_core::restore::SavedLayout>>>,
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl App {
    pub fn new(gtk_app: &adw::Application, session: &str) -> Rc<Self> {
        Rc::new(Self {
            gtk_app: gtk_app.clone(),
            server: Server::new(session),
            tree: RefCell::new(Tree::default()),
            windows: RefCell::new(Vec::new()),
            refresh_pending: Cell::new(false),
            fit_pending: Cell::new(false),
            sized_workspaces: Default::default(),
            quitting: Cell::new(false),
            origin: format!("cmux-linux:{}", glib::user_name().to_string_lossy()),
            meta: RefCell::new(Default::default()),
            meta_targets: Default::default(),
            pending_dialog: RefCell::new(None),
            seen_blocked: RefCell::new(Default::default()),
            dismissed_notes: RefCell::new(Default::default()),
            hook_dialog: RefCell::new(None),
            cell_reported: Cell::new(false),
            save_pending: Cell::new(false),
            look: RefCell::new(Default::default()),
            look_css: gtk::CssProvider::new(),
            look_monitors: RefCell::new(Vec::new()),
            font_steps: RefCell::new(Default::default()),
            shortcut_overrides: RefCell::new(Default::default()),
            last_shortcut: RefCell::new(None),
            extra_actions: RefCell::new(Default::default()),
            focus_history: RefCell::new((Vec::new(), 0)),
            navigating_history: Cell::new(false),
            settings: RefCell::new(Default::default()),
            palette_dialog: RefCell::new(None),
            search_dialog: RefCell::new(None),
            hints: RefCell::new(None),
            ssh_workspaces: RefCell::new(Default::default()),
            ssh_tunnels: RefCell::new(Default::default()),
            hibernated: RefCell::new(Default::default()),
            waking: RefCell::new(Default::default()),
            canvas: RefCell::new(Default::default()),
            hook_checks: RefCell::new(Vec::new()),
            projections_loaded: Cell::new(false),
            synced_layouts: Default::default(),
            closed_unloaded: Default::default(),
            browser_holders: Default::default(),
        })
    }

    pub fn start(self: &Rc<Self>) {
        if let Err(e) = self.server.ensure_running() {
            eprintln!("cmux-linux: server ensure failed: {e}");
        }
        self.start_routine_hibernation();
        let (tx, rx) = async_channel::unbounded();
        self.server.spawn_events(tx);
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let Some(app) = this.upgrade() else { break };
                app.on_event(ev);
            }
        });

        let (mtx, mrx) = async_channel::unbounded();
        crate::meta::spawn(self.server.socket.clone(), self.server.session.clone(), self.meta_targets.clone(), mtx);
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(update) = mrx.recv().await {
                let Some(app) = this.upgrade() else { break };
                // A blocked agent that moved on and blocks again rings again.
                app.seen_blocked.borrow_mut().retain(|s| update.agents.get(s).is_some_and(|st| st == "blocked"));
                *app.meta.borrow_mut() = update;
                app.rerender();
            }
        });

        // Terminals realize (and learn their font metrics) after mapping;
        // keep the server's cell size current.
        let this = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_secs(1), move || match this.upgrade() {
            Some(app) => {
                app.sync_cell_size();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });

        self.load_settings();
        self.apply_settings();
        self.watch_settings();
        self.start_update_checks();
        self.register_palette();
        self.register_find();
        self.register_hints();
        self.register_canvas();
        self.register_chief();
        self.register_wsmeta();
        self.register_app_extras();
        self.register_term_extras();
        self.register_right_sidebar();
        self.register_viewers();
        self.register_browser_extras();
        self.start_math_watch();
        self.register_layouts();
        self.register_tab_moves();
        self.register_sleepy();
        self.start_tray();
        self.register_import();
        self.start_look();

        // Restore this session's windows, or open the first one.
        let file = WindowsFile::load_from(&WindowsFile::path());
        let mut states = file.sessions.get(&self.server.session).cloned().unwrap_or_default();
        if states.is_empty() {
            states.push(WindowState { id: new_id(), ..Default::default() });
        }
        for st in &states {
            self.open_window(st);
        }
        let loaded = self.load_saved_windows();
        // Until the saved window state is read from the server, nothing may
        // write it back: an empty state would overwrite the saved layouts.
        self.projections_loaded.set(loaded);
        // Native startup rule: a session with no workspaces gets one.
        match self.server.tree() {
            Ok(t) if t.workspaces.is_empty() => {
                let first = self.windows.borrow()[0].id.clone();
                self.new_workspace(&first);
            }
            Ok(_) => {}
            Err(e) => eprintln!("cmux-linux: cannot read tree: {e}"),
        }
        self.refresh_now();
        // After a reboot the server keeps workspaces but drops panes whose
        // processes died; rebuild them from the saved layouts.
        self.rebuild_lost_layouts();
        self.start_restore_capture();
        for w in self.windows.borrow().iter() {
            w.window.present();
        }
        if let Some(w) = self.windows.borrow().first().cloned() {
            self.maybe_offer_hooks(&w);
        }
    }

    pub fn open_window(self: &Rc<Self>, st: &WindowState) -> Rc<Win> {
        let win = Win::new(self, st);
        self.wire_find_bar(&win);
        crate::browser_extras::install_window_actions(self, &win);
        crate::window::install_capture_keys(&win, self);
        self.windows.borrow_mut().push(win.clone());
        win
    }

    /// Another view of the synced set, on the workspace you were viewing.
    pub fn new_window(self: &Rc<Self>) {
        let selected = self
            .windows
            .borrow()
            .iter()
            .find(|w| w.window.is_active())
            .or(self.windows.borrow().first())
            .and_then(|w| w.selected.borrow().clone());
        self.open_synced(selected);
    }

    fn open_synced(self: &Rc<Self>, selected: Option<String>) -> Rc<Win> {
        let st = WindowState { id: new_id(), selected, ..Default::default() };
        let win = self.open_window(&st);
        win.window.present();
        self.refresh_now();
        if win.visible.borrow().is_empty() {
            self.new_workspace(&win.id);
        } else {
            self.focus_current(&win);
        }
        self.save_windows();
        win
    }

    /// The window to show workspace `key` in: the one in use if it has it,
    /// else any that does, else a new synced window.
    pub fn window_for(self: &Rc<Self>, key: &str) -> Option<Rc<Win>> {
        let wins = self.windows.borrow().clone();
        let state: Vec<(bool, bool)> = wins.iter().map(|w| (w.visible.borrow().iter().any(|k| k == key), w.window.is_active())).collect();
        if let Some(i) = windows::jump_target(&state) {
            return Some(wins[i].clone());
        }
        self.tree.borrow().workspace(key)?;
        Some(self.open_synced(Some(key.to_string())))
    }

    /// A window with its own workspaces, starting with a new one.
    pub fn new_blank_window(self: &Rc<Self>) {
        let st = WindowState { id: new_id(), blank: true, ..Default::default() };
        let win = self.open_window(&st);
        win.window.present();
        self.new_workspace(&win.id);
        self.save_windows();
    }

    fn on_event(self: &Rc<Self>, ev: AppEvent) {
        match ev {
            AppEvent::Agent { surface, state } => {
                // Apply at once so a waiting agent rings without a poll delay.
                if !state.is_empty() {
                    if state != "blocked" {
                        self.seen_blocked.borrow_mut().remove(&surface);
                    }
                    self.meta.borrow_mut().agents.insert(surface, state);
                }
                self.schedule_refresh()
            }
            AppEvent::Connected if !self.projections_loaded.get() => self.late_connect(),
            AppEvent::Connected | AppEvent::TreeDirty | AppEvent::Title { .. } => self.schedule_refresh(),
            AppEvent::Notification { id, surface, title, body } => {
                self.desktop_notify(id, surface, &title, &body);
                self.schedule_refresh()
            }
            AppEvent::Bell { .. } => self.schedule_refresh(),
            AppEvent::Disconnected(e) => eprintln!("cmux-linux: event stream: {e}"),
        }
    }

    /// With several windows, a selection change can move a browser page.
    fn refresh_if_mirrored(self: &Rc<Self>) {
        if self.windows.borrow().len() > 1 {
            self.schedule_refresh();
        }
    }

    /// Coalesces bursts of events into one snapshot fetch.
    pub fn schedule_refresh(self: &Rc<Self>) {
        if self.refresh_pending.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(25), move || {
            if let Some(app) = this.upgrade() {
                app.refresh_pending.set(false);
                app.refresh_now();
            }
        });
    }

    pub fn refresh_now(self: &Rc<Self>) {
        let tree = match self.server.tree() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("cmux-linux: list-workspaces failed: {e}");
                return;
            }
        };
        let order: Vec<String> = tree.workspaces.iter().map(|w| w.key.clone()).collect();
        let wins = self.windows.borrow().clone();
        let claims: Vec<(bool, Vec<String>)> = wins.iter().map(|w| (w.blank, w.claims.borrow().clone())).collect();
        let assigned = windows::assign(&order, &claims);
        *self.tree.borrow_mut() = tree.clone();
        self.sync_sizing(&tree);
        self.sync_ssh();
        self.sync_hibernation();
        self.sync_canvas();
        self.sync_wsmeta();
        *self.meta_targets.lock().unwrap() = tree
            .workspaces
            .iter()
            .flat_map(|w| w.all_tabs().filter(|(_, t)| !t.is_browser() && !t.dead).map(move |(_, t)| (w.key.clone(), t.surface)))
            .collect();
        self.assign_browsers(&tree, &wins, &assigned);
        for (w, keys) in wins.iter().zip(assigned) {
            w.update(self, &tree, keys);
        }
        self.ack_in_view();
        self.wake_visible_hibernated();
        // Browsers whose tabs closed are shut down and unregistered.
        let live: std::collections::HashSet<String> = tree
            .workspaces
            .iter()
            .flat_map(|w| w.all_tabs().filter(|(_, t)| t.is_browser()).filter_map(|(_, t)| t.tab_resource_id.clone()))
            .collect();
        crate::cef_host::retain_tabs(&live);
        for w in &wins {
            w.placeholders.borrow_mut().retain(|id, _| live.contains(id));
        }
        self.sync_cell_size();
    }

    /// The server's default fits a terminal to its smallest view, which
    /// leaves a larger window half blank. The window in use decides instead.
    fn sync_sizing(&self, tree: &Tree) {
        for ws in &tree.workspaces {
            if self.sized_workspaces.borrow().contains(&ws.id) {
                continue;
            }
            match self.server.call("set-size-policy", json!({"workspace": ws.id, "policy": {"mode": "latest"}})) {
                Ok(_) => {
                    self.sized_workspaces.borrow_mut().insert(ws.id);
                }
                Err(e) => eprintln!("cmux-linux: set-size-policy failed: {e}"),
            }
        }
    }

    /// Gives the terminals on screen in this window its size. Resizing alone
    /// does not move a shared terminal's grid to a window, so each one that
    /// another window sized is attached again.
    pub fn fit_terminals(self: &Rc<Self>, win_id: &str) {
        if self.windows.borrow().len() < 2 || self.fit_pending.replace(true) {
            return;
        }
        let (app, id) = (Rc::downgrade(self), win_id.to_string());
        // Later than the layout pass, so the widgets have their new size.
        glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            let Some(app) = app.upgrade() else { return };
            app.fit_pending.set(false);
            let Some(win) = app.win(&id) else { return };
            if !win.window.is_active() {
                return;
            }
            let Ok(tree) = app.server.tree() else { return };
            use vte4::prelude::*;
            for (rid, tv) in win.terms.borrow().iter() {
                if !tv.vte.is_mapped() {
                    continue;
                }
                let (cols, rows) = (tv.vte.column_count() as i64, tv.vte.row_count() as i64);
                let stale = tree
                    .workspaces
                    .iter()
                    .flat_map(|w| w.all_tabs())
                    .any(|(_, t)| t.terminal_resource_id.as_deref() == Some(rid.as_str()) && !t.fits(cols, rows));
                if stale {
                    tv.reattach();
                }
            }
        });
    }

    /// A browser tab has one live widget, so it goes to one of the windows
    /// that render its workspace, preferring one where it is on screen.
    fn assign_browsers(&self, tree: &Tree, wins: &[Rc<Win>], assigned: &[Vec<String>]) {
        let active = wins.iter().find(|w| w.window.is_active()).map(|w| w.id.as_str());
        let mut showing: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut rendering: HashMap<&str, Vec<&str>> = HashMap::new();
        for (w, keys) in wins.iter().zip(assigned) {
            let shown = cmux_linux_core::wsmeta::display(keys, &crate::wsmeta::store()).1;
            let selected = w.selected.borrow().clone().filter(|k| shown.contains(k)).or_else(|| shown.first().cloned());
            for ws in tree.workspaces.iter().filter(|ws| keys.contains(&ws.key)) {
                let Some(screen) = ws.main_screen() else { continue };
                for pane in &screen.panes {
                    let on_screen = selected.as_ref() == Some(&ws.key) && w.zoom_of(&ws.key, screen).is_none_or(|z| z == pane.id);
                    let current = w.selected_tab.borrow().get(&pane.id).copied().filter(|s| pane.tabs.iter().any(|t| t.surface == *s));
                    let current = current.or_else(|| pane.tabs.get(pane.active_tab).or(pane.tabs.first()).map(|t| t.surface));
                    for tab in pane.tabs.iter().filter(|t| t.is_browser()) {
                        let Some(id) = tab.tab_resource_id.as_deref() else { continue };
                        rendering.entry(id).or_default().push(&w.id);
                        if on_screen && current == Some(tab.surface) {
                            showing.entry(id).or_default().push(&w.id);
                        }
                    }
                }
            }
        }
        let mut holders = self.browser_holders.borrow_mut();
        let mut next = HashMap::new();
        for (id, all) in rendering {
            let current = holders.get(id).map(String::as_str);
            let pick = windows::holder(current, showing.get(id).map_or(&[], Vec::as_slice), active)
                .or_else(|| windows::holder(current, &all, None));
            if let Some(pick) = pick {
                next.insert(id.to_string(), pick);
            }
        }
        *holders = next;
    }

    // ---- projections and local state ----

    /// The window's saved state; None when the server can't be reached
    /// (as opposed to a window that has never saved anything).
    fn load_projection(&self, win_id: &str) -> Option<WindowProjection> {
        let v = self
            .server
            .call("get-frontend-projection", json!({"frontend": FRONTEND, "scope": "personal", "subject_key": win_id}))
            .ok()?;
        Some(
            v.get("projection")
                .cloned()
                .filter(|p| !p.is_null())
                .and_then(|p| serde_json::from_value(p).ok())
                .unwrap_or_default(),
        )
    }

    /// Reads the synced layouts and each window's saved state; false when the
    /// server can't be reached. A window saved before windows synced, or
    /// closed before now, hands its layouts to the synced set.
    fn load_saved_windows(&self) -> bool {
        let Some(synced) = self.load_projection(windows::SYNCED) else { return false };
        let mut loaded = vec![(windows::SYNCED.to_string(), synced)];
        let mut blanks = Vec::new();
        for win in self.windows.borrow().iter() {
            let Some(mut proj) = self.load_projection(&win.id) else { return false };
            if win.blank {
                self.fill_from_backup(&win.id, &mut proj);
                blanks.push((win.clone(), proj));
            } else {
                loaded.push((win.id.clone(), proj));
            }
        }
        let closed = self.closed_unloaded.borrow().clone();
        for id in &closed {
            let Some(proj) = self.load_projection(id) else { return false };
            loaded.push((id.clone(), proj));
        }
        let layouts = self.gather_with_backup(&loaded);
        windows::merge_layouts(&mut self.synced_layouts.borrow_mut(), layouts);
        for (win, proj) in blanks {
            *win.claims.borrow_mut() = proj.workspaces;
            *win.saved_layouts.borrow_mut() = proj.layouts;
        }
        if !closed.is_empty() {
            let synced = WindowProjection { layouts: self.synced_layouts.borrow().clone(), ..Default::default() };
            if self.put_projection(windows::SYNCED, &synced) {
                for id in closed {
                    self.put_projection(&id, &WindowProjection::default());
                }
                self.closed_unloaded.borrow_mut().clear();
            }
        }
        true
    }

    /// The server came up after the app started (slow boot): read the saved
    /// window state now and rebuild the terminals a reboot took away.
    fn late_connect(self: &Rc<Self>) {
        if !self.load_saved_windows() {
            return self.schedule_refresh();
        }
        self.projections_loaded.set(true);
        eprintln!("cmux-linux: server reachable; saved window state loaded");
        self.refresh_now();
        self.rebuild_lost_layouts();
    }

    pub fn save_projection(&self, win: &Win) {
        if !self.projections_loaded.get() {
            return;
        }
        // The synced layouts go first: a window from before windows synced
        // is rewritten empty only once they are stored.
        let synced = WindowProjection { layouts: self.synced_layouts.borrow().clone(), ..Default::default() };
        self.put_projection(windows::SYNCED, &synced);
        // Visible keys are the truth after assignment; claims add new ones.
        let mut keys = Vec::new();
        if win.blank {
            keys = win.visible.borrow().clone();
            for k in win.claims.borrow().iter() {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
        }
        let proj = WindowProjection {
            workspaces: keys,
            selected: win.selected.borrow().clone(),
            layouts: if win.blank { win.saved_layouts.borrow().clone() } else { Default::default() },
            focused_panes: win
                .focused_pane
                .borrow()
                .iter()
                .filter(|(k, _)| win.visible.borrow().contains(k))
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
        };
        self.put_projection(&win.id, &proj);
    }

    fn put_projection(&self, subject: &str, proj: &WindowProjection) -> bool {
        let res = self.server.call(
            "put-frontend-projection",
            json!({"frontend": FRONTEND, "scope": "personal", "subject_key": subject,
                   "schema_version": PROJECTION_SCHEMA, "projection": proj,
                   "origin": self.origin, "mutation_id": new_id()}),
        );
        if let Err(e) = &res {
            eprintln!("cmux-linux: put-frontend-projection: {e}");
        }
        res.is_ok()
    }

    /// Claims changed: saves every window's state and layouts now.
    pub fn save_moved(&self) {
        self.save_windows();
        for w in self.windows.borrow().iter() {
            self.save_projection(w);
        }
    }

    pub fn save_windows(&self) {
        let path = WindowsFile::path();
        let mut file = WindowsFile::load_from(&path);
        let states: Vec<WindowState> = self.windows.borrow().iter().map(|w| w.state()).collect();
        file.sessions.insert(self.server.session.clone(), states);
        if let Err(e) = file.save_to(&path) {
            eprintln!("cmux-linux: cannot save {}: {e}", path.display());
        }
    }

    /// Saves window state and projections shortly after a change, so a
    /// crash or kill restores the latest selection and focus.
    pub fn schedule_save(self: &Rc<Self>) {
        if self.save_pending.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
            if let Some(app) = this.upgrade() {
                app.save_pending.set(false);
                app.save_windows();
                for w in app.windows.borrow().iter() {
                    app.save_projection(w);
                }
            }
        });
    }

    pub fn window_closing(self: &Rc<Self>, id: &str) {
        let wins = self.windows.borrow().clone();
        if self.quitting.get() || wins.len() <= 1 {
            // Last window: remember it so the next launch reopens it.
            self.save_windows();
            for w in &wins {
                self.save_projection(w);
                for tv in w.terms.borrow().values() {
                    tv.retire();
                }
            }
            return;
        }
        // Another window stays open. A blank window hands its workspaces to
        // the synced set; a synced one just goes away.
        if let Some(pos) = wins.iter().position(|w| w.id == id) {
            let closing = wins[pos].clone();
            for tv in closing.terms.borrow().values() {
                tv.retire();
            }
            self.windows.borrow_mut().remove(pos);
            if !self.projections_loaded.get() {
                self.closed_unloaded.borrow_mut().push(id.to_string());
            }
            if closing.blank {
                windows::merge_layouts(&mut self.synced_layouts.borrow_mut(), closing.saved_layouts.borrow().clone());
            }
            // Store the layouts where they live now before emptying this one.
            let other = self.windows.borrow().first().cloned();
            if let Some(w) = other {
                self.save_projection(&w);
            }
            if self.projections_loaded.get() {
                self.put_projection(id, &WindowProjection::default());
            }
            self.save_windows();
            self.schedule_refresh();
        }
    }

    pub fn quit(self: &Rc<Self>) {
        self.quitting.set(true);
        self.capture_restore_state();
        self.save_windows();
        for w in self.windows.borrow().iter() {
            self.save_projection(w);
        }
        for w in self.windows.borrow().clone() {
            w.window.close();
        }
        crate::cef_host::shutdown();
        self.stop_ssh_tunnels();
        if self.cfg().bool("app.quitStopsServer") {
            // Terminals live in their own host processes and outlive the
            // server, so end each one first (`close-terminal`), then stop it.
            let tree = self.tree.borrow().clone();
            let mut ids: Vec<String> = tree.workspaces.iter().flat_map(|w| w.all_tabs().filter_map(|(_, t)| t.terminal_id.clone())).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let _ = self.server.call("close-terminal", json!({"terminal_id": id}));
            }
            self.server.stop();
        }
        self.gtk_app.quit();
    }

    pub fn win(&self, id: &str) -> Option<Rc<Win>> {
        self.windows.borrow().iter().find(|w| w.id == id).cloned()
    }

    // ---- workspace actions ----

    /// Hands the saved layouts of `keys` to the store `dest`.
    pub fn move_layouts(&self, keys: &[String], dest: &Rc<RefCell<std::collections::BTreeMap<String, cmux_linux_core::restore::SavedLayout>>>) {
        let mut stores = vec![self.synced_layouts.clone()];
        stores.extend(self.windows.borrow().iter().filter(|w| w.blank).map(|w| w.saved_layouts.clone()));
        for store in stores.iter().filter(|s| !Rc::ptr_eq(s, dest)) {
            let moved = windows::take_layouts(&mut store.borrow_mut(), keys);
            dest.borrow_mut().extend(moved);
        }
    }

    /// Gives workspace `key` to `win`. Synced windows claim nothing: they
    /// show every workspace no blank window holds.
    pub fn claim(&self, win: &Win, key: &str) {
        if win.blank {
            win.claims.borrow_mut().push(key.to_string());
        }
    }

    fn cwd_of_current(&self, win: &Win) -> Option<String> {
        let surface = self.current_surface(win)?;
        self.surface_cwd(surface)
    }

    /// The working directory of the surface's foreground process.
    /// Mac: a desktop notification when cmux is not the focused app.
    /// Clicking it runs `app.open-notification` with the surface id.
    pub fn desktop_notify(&self, id: u64, surface: Option<u64>, title: &str, body: &str) {
        let cfg = self.cfg();
        let focused = self.windows.borrow().iter().any(|w| w.window.is_active());
        if !cfg.bool("notifications.desktop") || (focused && cfg.bool("notifications.suppressWhenAppFocused")) {
            return;
        }
        if cfg.bool("notifications.sound") {
            play_notification_sound(&cfg.str("notifications.customSoundFilePath"));
        }
        let n = gio::Notification::new(if title.is_empty() { "cmux" } else { title });
        if !body.is_empty() {
            n.set_body(Some(body));
        }
        let target = surface.map(|s| s.to_string()).unwrap_or_default();
        n.set_default_action_and_target_value("app.open-notification", Some(&target.to_variant()));
        n.set_icon(&gio::ThemedIcon::new("com.cmuxterm.CmuxLinux"));
        self.gtk_app.send_notification(Some(&format!("cmux-{id}")), &n);
    }

    /// Activated from a desktop notification: show and focus its pane.
    pub fn open_notification_target(self: &Rc<Self>, target: &str) {
        self.refresh_now();
        let Ok(surface) = target.parse::<u64>() else {
            if let Some(w) = self.windows.borrow().first() {
                w.window.present();
            }
            return;
        };
        let key = self.tree.borrow().locate_surface(surface).map(|(w, ..)| w.key.clone());
        let Some(key) = key else { return };
        let Some(win) = self.window_for(&key) else { return };
        self.select_workspace(&win.id, &key);
        self.focus_surface(&win, surface);
        win.window.present();
        // The newest alert for that terminal is now read.
        let tid = self
            .tree
            .borrow()
            .locate_surface(surface)
            .and_then(|(_, _, p, i)| p.tabs[i].terminal_resource_id.clone());
        let note = self
            .meta
            .borrow()
            .notifications
            .iter()
            .find(|n| n.terminal.is_some() && n.terminal == tid)
            .map(|n| n.id.clone());
        if let Some(n) = note {
            self.mark_read(&[n]);
        }
    }

    /// Settings from `~/.config/cmux/config.toml` (or `CMUX_LINUX_CONFIG`).
    pub fn load_settings(&self) {
        let path = settings_path();
        let table: toml::Table = std::fs::read_to_string(&path).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
        let mut overrides = std::collections::HashMap::new();
        if let Some(sc) = table.get("shortcuts").and_then(|v| v.as_table()) {
            for (k, v) in sc {
                if let Some(s) = v.as_str() {
                    overrides.insert(k.clone(), s.to_string());
                }
            }
        }
        *self.shortcut_overrides.borrow_mut() = overrides;
        *self.settings.borrow_mut() = table;
    }

    /// Reports the terminal cell size in pixels to the server
    /// (`set-cell-pixels`); it sizes browser pages and PTY pixel metrics.
    pub fn sync_cell_size(&self) {
        use vte4::prelude::*;
        let size = self.windows.borrow().iter().find_map(|w| {
            w.terms.borrow().values().find_map(|t| {
                let (cw, ch) = (t.vte.char_width() as i32, t.vte.char_height() as i32);
                (cw > 0 && ch > 0 && t.vte.is_realized()).then_some((cw, ch))
            })
        });
        let Some((cw, ch)) = size else { return };
        if crate::cef_host::CELL.with(|c| c.replace((cw, ch))) != (cw, ch) || !self.cell_reported.replace(true) {
            if let Err(e) = self.server.call("set-cell-pixels", json!({"width_px": cw, "height_px": ch})) {
                eprintln!("cmux-linux: set-cell-pixels: {e}");
            }
            // The server rescales browser grids to keep their pixel size;
            // make every browser report its grid again at the new cell size.
            crate::cef_host::invalidate_reported_sizes();
        }
    }

    pub fn surface_cwd(&self, surface: u64) -> Option<String> {
        let v = self.server.call("process-info", json!({"surface": surface})).ok()?;
        v.get("foreground_cwd").or(v.get("cwd")).and_then(Value::as_str).map(str::to_string)
    }

    pub fn new_workspace(self: &Rc<Self>, win_id: &str) {
        let cwd = if self.cfg().bool("app.workspaceInheritWorkingDirectory") { self.win(win_id).and_then(|w| self.cwd_of_current(&w)) } else { None };
        self.new_workspace_in(win_id, cwd);
    }

    pub fn new_workspace_in(self: &Rc<Self>, win_id: &str, cwd: Option<String>) {
        let created = self.server.call("create-workspace", json!({"origin": self.origin, "mutation_id": new_id()}));
        let key = match created {
            Ok(v) => v.get("key").and_then(Value::as_str).unwrap_or_default().to_string(),
            Err(e) => return self.error(&format!("New workspace failed: {e}")),
        };
        let mut params = json!({"key": key});
        if let Some(c) = cwd {
            params["cwd"] = json!(c);
        }
        if let Err(e) = self.server.call("create-terminal", params) {
            self.error(&format!("Could not start a terminal: {e}"));
        }
        if let Some(win) = self.win(win_id) {
            self.claim(&win, &key);
            *win.selected.borrow_mut() = Some(key);
            self.refresh_now();
            self.save_projection(&win);
            self.focus_current(&win);
        }
    }

    /// Closes a workspace and ends terminals that no other tab shows,
    /// matching the Mac app, where closing a workspace ends its shells.
    pub fn close_workspace(self: &Rc<Self>, key: &str) {
        let tree = self.tree.borrow().clone();
        let Some(ws) = tree.workspace(key) else { return };
        crate::wsmeta::remember_closed(ws.display_name(), crate::settings_ui::workspace_dir(key));
        let mine: Vec<(String, String)> = ws
            .all_tabs()
            .filter_map(|(_, t)| Some((t.terminal_resource_id.clone()?, t.terminal_id.clone()?)))
            .collect();
        let elsewhere: std::collections::HashSet<String> = tree
            .workspaces
            .iter()
            .filter(|w| w.key != key)
            .flat_map(|w| w.terminal_ids())
            .collect();
        // Pick the next selection before the row disappears.
        for w in self.windows.borrow().iter() {
            if w.selected.borrow().as_deref() == Some(key) {
                *w.selected.borrow_mut() = windows::next_selection(&w.visible.borrow(), key);
            }
            w.claims.borrow_mut().retain(|k| k != key);
        }
        if let Err(e) = self.server.call("close-workspace", json!({"key": key, "origin": self.origin, "mutation_id": new_id()})) {
            return self.error(&format!("Close workspace failed: {e}"));
        }
        for (rid, tid) in mine {
            if !elsewhere.contains(&rid) {
                let _ = self.server.call("close-terminal", json!({"terminal_id": tid}));
            }
        }
        self.refresh_now();
        for w in self.windows.borrow().iter() {
            self.save_projection(w);
            self.focus_current(w);
        }
    }

    pub fn rename_workspace(self: &Rc<Self>, key: &str, name: &str) {
        if let Err(e) = self.server.call("rename-workspace", json!({"key": key, "name": name, "origin": self.origin, "mutation_id": new_id()})) {
            self.error(&format!("Rename failed: {e}"));
        }
        self.refresh_now();
    }

    pub fn prompt_rename_workspace(self: &Rc<Self>, win: &Rc<Win>, key: &str) {
        let current = self.tree.borrow().workspace(key).map(|w| w.display_name()).unwrap_or_default();
        let key = key.to_string();
        let this = Rc::downgrade(self);
        prompt(&win.window, "Rename Workspace", &current, move |name| {
            if let Some(app) = this.upgrade() {
                app.rename_workspace(&key, &name);
            }
        });
    }

    pub fn move_workspace_to(self: &Rc<Self>, key: &str, index: usize) {
        if let Err(e) = self.server.call("move-workspace", json!({"key": key, "index": index, "origin": self.origin, "mutation_id": new_id()})) {
            self.error(&format!("Move failed: {e}"));
        }
        self.refresh_now();
    }

    /// Drag-and-drop reorder: place `src` before or after `target`.
    pub fn reorder_workspace(self: &Rc<Self>, src: &str, target: &str, after: bool) {
        if src == target {
            return;
        }
        let order: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        let before = if after {
            let i = order.iter().position(|k| k == target).unwrap_or(0);
            order.get(i + 1).cloned()
        } else {
            Some(target.to_string())
        };
        if let Some(idx) = windows::move_index(&order, src, before.as_deref()) {
            self.move_workspace_to(src, idx);
        }
    }

    pub fn row_action(self: &Rc<Self>, win: &Rc<Win>, key: &str, action: &str) {
        let order: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        let visible = win.visible.borrow().clone();
        let pos = visible.iter().position(|k| k == key).unwrap_or(0);
        match action {
            "rename" => self.prompt_rename_workspace(win, key),
            "up" | "down" | "top" => {
                let target = match action {
                    "up" if pos > 0 => visible.get(pos - 1).cloned(),
                    "down" => visible.get(pos + 2).cloned().or(None),
                    "top" => visible.first().cloned(),
                    _ => return,
                };
                let idx = match (action, target) {
                    ("down", None) if pos + 1 < visible.len() => windows::move_index(&order, key, None),
                    (_, Some(t)) => windows::move_index(&order, key, Some(&t)),
                    _ => None,
                };
                if let Some(i) = idx {
                    self.move_workspace_to(key, i);
                }
            }
            "copy-id" => {
                if let Some(d) = gdk::Display::default() {
                    d.clipboard().set_text(key);
                }
            }
            "close" => self.close_workspace(key),
            "close-others" => visible.iter().filter(|k| *k != key).for_each(|k| self.close_workspace(k)),
            "close-above" => visible[..pos].iter().for_each(|k| self.close_workspace(k)),
            "close-below" => visible[pos + 1..].iter().for_each(|k| self.close_workspace(k)),
            _ => {}
        }
    }

    pub fn select_workspace(self: &Rc<Self>, win_id: &str, key: &str) {
        let Some(win) = self.win(win_id) else { return };
        if win.selected.borrow().as_deref() == Some(key) {
            return;
        }
        *win.selected.borrow_mut() = Some(key.to_string());
        win.show_selected(&self.tree.borrow());
        self.refresh_if_mirrored();
        self.fit_terminals(win_id);
        self.focus_current(&win);
        if let (Some(p), Some(s)) = (self.current_pane(&win), self.current_surface(&win)) {
            self.report_focus(p, s);
            self.acknowledge(s);
        }
        self.schedule_save();
    }

    /// The tab the person is looking at in a focused window has nothing
    /// left to flag: clear its blue ring even if the notification arrived
    /// while they were already working in it.
    fn ack_in_view(self: &Rc<Self>) {
        let wins = self.windows.borrow().clone();
        for w in wins {
            if w.window.is_active() {
                self.ack_current(&w);
            }
        }
    }

    /// Clears the ring on the tab this window shows, if it has one.
    pub fn ack_current(self: &Rc<Self>, win: &Win) {
        if let Some(s) = self.current_surface(win) {
            let needs = self.tree.borrow().locate_surface(s).is_some_and(|(_, _, p, i)| self.tab_attention(&p.tabs[i]));
            if needs {
                self.acknowledge(s);
            }
        }
    }

    /// Re-renders every window from the cached snapshot (no server call).
    pub fn rerender(self: &Rc<Self>) {
        let tree = self.tree.borrow().clone();
        for w in self.windows.borrow().clone() {
            let keys = w.visible.borrow().clone();
            w.update(self, &tree, keys);
        }
        self.ack_in_view();
        self.wake_visible_hibernated();
    }

    /// A tab needs attention when it has an unread notification or its
    /// agent waits on the person (Mac: blue ring + lit tab).
    pub fn tab_attention(&self, tab: &Tab) -> bool {
        let unread = tab.notification.as_ref().and_then(|n| n.get("unread")).and_then(Value::as_bool).unwrap_or(false);
        let blocked = self.meta.borrow().agents.get(&tab.surface).is_some_and(|s| s == "blocked");
        unread || (blocked && !self.seen_blocked.borrow().contains(&tab.surface))
    }

    /// Clears a tab's unread marker once the person has looked at it.
    pub fn acknowledge(self: &Rc<Self>, surface: u64) {
        if self.meta.borrow().agents.get(&surface).is_some_and(|s| s == "blocked")
            && self.seen_blocked.borrow_mut().insert(surface)
        {
            let this = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(app) = this.upgrade() {
                    app.rerender();
                }
            });
        }
        let unread = {
            let tree = self.tree.borrow();
            tree.locate_surface(surface)
                .and_then(|(_, _, p, i)| p.tabs[i].notification.clone())
                .and_then(|n| n.get("unread").and_then(Value::as_bool))
                .unwrap_or(false)
        };
        if unread {
            if let Err(e) = self.server.call("ack-tab-notifications", json!({"surface": surface})) {
                eprintln!("cmux-linux: ack-tab-notifications: {e}");
            }
            self.schedule_refresh();
        }
    }

    pub fn refresh_sidebars(self: &Rc<Self>) {
        let tree = self.tree.borrow().clone();
        for w in self.windows.borrow().clone() {
            let keys = w.visible.borrow().clone();
            w.update_sidebar(self, &tree, &keys);
        }
    }

    pub fn row_data(&self, ws: &Workspace) -> RowData {
        use cmux_linux_core::sidebar::format_branch_line;
        let meta = self.meta.borrow();
        let m = meta.workspaces.get(&ws.key).cloned().unwrap_or_default();
        crate::settings_ui::set_workspace_dir(&ws.key, m.branch_lines.first().and_then(|(_, d)| d.first()).map(String::as_str));
        let details = m.branch_lines.iter().map(|(b, d)| format_branch_line(b, d)).filter(|s| !s.is_empty()).collect();
        let prs = m.pull_requests.iter().map(|p| (format!("PR #{} {}", p.number, p.state), p.url.clone())).collect();
        // Agent summary: the most urgent state among the workspace's tabs.
        let rank = |s: &str| match s {
            "blocked" => 4,
            "working" => 3,
            "done" => 2,
            _ => 0,
        };
        let agent = ws
            .all_tabs()
            .filter_map(|(_, t)| meta.agents.get(&t.surface).cloned())
            .max_by_key(|s| rank(s))
            .filter(|s| rank(s) > 0)
            .map(|s| match s.as_str() {
                "blocked" => "Needs input".to_string(),
                "working" => "Working".to_string(),
                _ => "Done".to_string(),
            });
        let unread = ws
            .all_tabs()
            .filter(|(_, t)| t.notification.as_ref().and_then(|n| n.get("unread")).and_then(Value::as_bool).unwrap_or(false))
            .count();
        // Latest notification text for any terminal in this workspace.
        let terms: Vec<String> = ws.terminal_ids();
        let alert = meta
            .notifications
            .iter()
            .find(|n| n.terminal.as_ref().is_some_and(|t| terms.contains(t)))
            .map(|n| if n.body.is_empty() { n.title.clone() } else { format!("{}: {}", n.title, n.body) });
        let mut details: Vec<String> = details;
        if let Some(s) = self.ssh_workspaces.borrow().get(&ws.key) {
            details.insert(0, format!("ssh: {}", s.target));
        }
        // Settings > Sidebar (Mac `sidebar.*`).
        let cfg = self.cfg();
        let wm = crate::wsmeta::meta(&ws.key);
        let hide = cfg.bool("sidebar.hideAllDetails");
        let on = |k: &str| !hide && cfg.bool(k);
        RowData {
            key: ws.key.clone(),
            name: ws.display_name(),
            details: if on("sidebar.showBranchDirectory") { details } else { Vec::new() },
            prs: if on("sidebar.showPullRequests") { prs } else { Vec::new() },
            ports: if on("sidebar.showPorts") { m.ports } else { Vec::new() },
            alert: alert.filter(|_| on("sidebar.showNotificationMessage")),
            unread,
            agent: agent.filter(|_| cfg.bool("sidebar.showAgentActivity")),
            description: wm.description.clone(),
            status: self.workspace_status(&ws.key),
            color: wm.color.clone(),
            pinned: wm.pinned,
            todos: (wm.todos.iter().filter(|t| t.done).count(), wm.todos.len()),
            marked: crate::wsmeta::is_marked(&ws.key),
            manual_unread: wm.unread,
        }
    }

    // ---- panes and tabs ----

    pub fn current_pane(&self, win: &Win) -> Option<u64> {
        let key = win.selected.borrow().clone()?;
        if let Some(p) = win.focused_pane.borrow().get(&key) {
            return Some(*p);
        }
        let tree = self.tree.borrow();
        tree.workspace(&key)?.main_screen()?.active_pane
    }

    pub fn current_surface(&self, win: &Win) -> Option<u64> {
        let pane = self.current_pane(win)?;
        if let Some(s) = win.selected_tab.borrow().get(&pane) {
            return Some(*s);
        }
        let tree = self.tree.borrow();
        let (_, _, p) = tree.locate_pane(pane)?;
        p.tabs.get(p.active_tab).map(|t| t.surface)
    }

    pub fn focus_current(&self, win: &Win) {
        let Some(view) = win.current_view() else { return };
        if let Some(p) = self.current_pane(win) {
            let view2 = view.clone();
            glib::idle_add_local_once(move || crate::layout::focus_pane_widget(&view2, p));
        }
    }

    /// Publishes this app's focus for `cmux` scripts (`client-focus`); the
    /// shared active fields stay untouched.
    pub fn report_focus(&self, pane: u64, surface: u64) {
        let idx = self.tree.borrow().locate_pane(pane).and_then(|(_, _, p)| p.tabs.iter().position(|t| t.surface == surface));
        let mut params = json!({"client_id": cmux_linux_core::windows::FRONTEND, "pane": pane});
        if let Some(i) = idx {
            params["tab"] = json!(i);
        }
        let _ = self.server.call("report-focus", params);
    }

    pub fn surface_focused(self: &Rc<Self>, win_id: &str, surface: u64) {
        let Some(win) = self.win(win_id) else { return };
        let tree = self.tree.borrow();
        let Some((ws, _, pane, _)) = tree.locate_surface(surface) else { return };
        win.focused_pane.borrow_mut().insert(ws.key.clone(), pane.id);
        win.selected_tab.borrow_mut().insert(pane.id, surface);
        // Focus can move while the layout is being rebuilt (views borrowed);
        // the rebuild sets the focused class itself then.
        if let Ok(views) = win.views.try_borrow()
            && let Some(v) = views.get(&ws.key)
        {
            crate::layout::set_focused_class(v, Some(pane.id));
        }
        let pane_id = pane.id;
        drop(tree);
        self.refresh_if_mirrored();
        self.fit_terminals(&win.id);
        self.report_focus(pane_id, surface);
        if !self.navigating_history.get() {
            self.note_focus(surface);
        }
        self.acknowledge(surface);
        self.wake_visible_hibernated();
        self.schedule_save();
    }

    pub fn split(self: &Rc<Self>, win_id: &str, pane: u64, dir: &str) {
        match self.server.call("split", json!({"pane": pane, "dir": dir})) {
            Ok(v) => {
                self.refresh_now();
                if let (Some(win), Some(surface)) = (self.win(win_id), v.get("surface").and_then(Value::as_u64)) {
                    self.focus_surface(&win, surface);
                    if self.cfg().bool("app.equalizeSplitsOnCreate") {
                        self.equalize_splits(&win);
                    }
                }
            }
            Err(e) => self.error(&format!("Split failed: {e}")),
        }
    }

    /// Starts a terminal in the selected workspace when it has no panes.
    pub fn open_terminal_in_empty(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(key) = win.selected.borrow().clone() else { return };
        let mut params = json!({"key": key});
        if let Some(c) = crate::settings_ui::workspace_dir(&key) {
            params["cwd"] = json!(c);
        }
        match self.server.call("create-terminal", params) {
            Ok(_) => {
                self.refresh_now();
                if let Some(s) = self.current_surface(win) {
                    self.focus_surface(win, s);
                }
            }
            Err(e) => self.error(&format!("Could not start a terminal: {e}")),
        }
    }

    pub fn new_tab(self: &Rc<Self>, win_id: &str, pane: u64) {
        let mut params = json!({"pane": pane});
        if let Some(c) = self.win(win_id).and_then(|w| self.cwd_of_current(&w)) {
            params["cwd"] = json!(c);
        }
        match self.server.call("new-tab", params) {
            Ok(v) => {
                self.refresh_now();
                if let (Some(win), Some(surface)) = (self.win(win_id), v.get("surface").and_then(Value::as_u64)) {
                    self.focus_surface(&win, surface);
                }
            }
            Err(e) => self.error(&format!("New tab failed: {e}")),
        }
    }

    pub fn close_surface_and_terminal(&self, surface: u64) {
        let tid = self.tree.borrow().locate_surface(surface).and_then(|(_, _, p, i)| p.tabs[i].terminal_id.clone());
        let _ = self.server.call("close-surface", json!({"surface": surface}));
        if let Some(t) = tid {
            let _ = self.server.call("close-terminal", json!({"terminal_id": t}));
        }
    }

    /// Closes a tab. A terminal shown only here is ended too, as on the Mac.
    pub fn close_tab(self: &Rc<Self>, surface: u64) {
        let tree = self.tree.borrow().clone();
        let tid = tree.locate_surface(surface).and_then(|(_, _, p, i)| {
            let t = &p.tabs[i];
            Some((t.terminal_resource_id.clone()?, t.terminal_id.clone()?))
        });
        if let Err(e) = self.server.call("close-surface", json!({"surface": surface})) {
            return self.error(&format!("Close tab failed: {e}"));
        }
        if let Some((rid, id)) = tid {
            let views = tree.workspaces.iter().flat_map(|w| w.terminal_ids()).filter(|t| *t == rid).count();
            if views <= 1 {
                let _ = self.server.call("close-terminal", json!({"terminal_id": id}));
            }
        }
        self.refresh_now();
        for w in self.windows.borrow().iter() {
            self.focus_current(w);
        }
    }

    pub fn select_tab(self: &Rc<Self>, win_id: &str, pane: u64, surface: u64) {
        let Some(win) = self.win(win_id) else { return };
        win.selected_tab.borrow_mut().insert(pane, surface);
        self.refresh_now();
        self.focus_surface(&win, surface);
    }

    pub fn focus_surface(self: &Rc<Self>, win: &Win, surface: u64) {
        let tree = self.tree.borrow();
        let Some((ws, _, pane, _)) = tree.locate_surface(surface) else { return };
        win.focused_pane.borrow_mut().insert(ws.key.clone(), pane.id);
        win.selected_tab.borrow_mut().insert(pane.id, surface);
        if let Some(v) = win.views.borrow().get(&ws.key) {
            if let Some(pv) = v.panes.borrow().get(&pane.id) {
                pv.stack.set_visible_child_name(&surface.to_string());
            }
            crate::layout::set_focused_class(v, Some(pane.id));
        }
        let pane_id = pane.id;
        drop(tree);
        self.refresh_if_mirrored();
        self.fit_terminals(&win.id);
        self.report_focus(pane_id, surface);
        if !self.navigating_history.get() {
            self.note_focus(surface);
        }
        self.focus_current(win);
        self.acknowledge(surface);
    }

    /// Moves local focus to the neighbouring pane (shared focus is untouched).
    pub fn focus_direction(self: &Rc<Self>, win: &Rc<Win>, dir: &str) {
        let Some(pane) = self.current_pane(win) else { return };
        let Ok(v) = self.server.call("pane-neighbor", json!({"pane": pane, "dir": dir})) else { return };
        let Some(next) = v.get("pane").and_then(Value::as_u64) else { return };
        let surface = {
            let tree = self.tree.borrow();
            let Some((_, _, p)) = tree.locate_pane(next) else { return };
            win.selected_tab.borrow().get(&next).copied().or(p.tabs.get(p.active_tab).map(|t| t.surface))
        };
        if let Some(s) = surface {
            self.focus_surface(win, s);
        }
    }

    pub fn toggle_zoom(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(pane) = self.current_pane(win) else { return };
        let Some(key) = win.selected.borrow().clone() else { return };
        let found = self.tree.borrow().workspace(&key).and_then(|w| w.main_screen()).map(|s| (win.zoom_of(&key, s), s.zoomed_pane));
        let Some((shown, server)) = found else { return };
        let want = shown.is_none().then_some(pane);
        if self.windows.borrow().len() > 1 {
            // Zoom is per window, so the server's (shared) zoom stays put.
            win.zoom.borrow_mut().insert(key, want);
        } else {
            win.zoom.borrow_mut().remove(&key);
            let (pane, mode) = match want {
                Some(p) => (p, "on"),
                None => (server.unwrap_or(pane), "off"),
            };
            if let Err(e) = self.server.call("zoom-pane", json!({"pane": pane, "mode": mode})) {
                return self.error(&format!("Zoom failed: {e}"));
            }
        }
        self.refresh_now();
        self.focus_current(win);
    }

    /// Undoes the last layout change; asks first when panes would close.
    pub fn undo_layout(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(pane) = self.current_pane(win) else { return };
        match self.server.call("undo-layout", json!({"pane": pane})) {
            Ok(v) if v.get("confirmation_required") == Some(&Value::Bool(true)) => {
                let n = v.get("closes_panes").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
                let rev = v.get("revision").cloned().unwrap_or(Value::Null);
                let this = Rc::downgrade(self);
                let w = Rc::downgrade(win);
                self.ask(
                    win,
                    "Undo Layout Change?",
                    &format!("This closes {n} pane{}. Their terminals keep running in the session.", if n == 1 { "" } else { "s" }),
                    &[("cancel", "Cancel", false), ("undo", "Undo", true)],
                    move |r| {
                        if r != "undo" {
                            return;
                        }
                        let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) else { return };
                        if let Err(e) = app.server.call("undo-layout", json!({"pane": pane, "revision": rev, "confirm_close": true})) {
                            app.error(&format!("Undo failed: {e}"));
                        }
                        app.refresh_now();
                        app.focus_current(&win);
                    },
                );
            }
            Ok(_) => {
                self.refresh_now();
                self.focus_current(win);
            }
            Err(e) if e.contains("no layout change") => {}
            Err(e) => self.error(&format!("Undo failed: {e}")),
        }
    }

    pub fn resize_pane(self: &Rc<Self>, win: &Rc<Win>, dir: cmux_linux_core::model::ResizeDir) {
        let Some(pane) = self.current_pane(win) else { return };
        let target = {
            let tree = self.tree.borrow();
            let Some((_, screen, _)) = tree.locate_pane(pane) else { return };
            screen.layout.as_ref().and_then(|l| l.resize_target(pane, dir, 0.05))
        };
        if let Some((split, ratio)) = target {
            self.set_split_ratio(split, ratio);
            self.refresh_now();
        }
    }

    pub fn equalize_splits(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(pane) = self.current_pane(win) else { return };
        let ratios = {
            let tree = self.tree.borrow();
            let Some((_, screen, _)) = tree.locate_pane(pane) else { return };
            screen.layout.as_ref().map(|l| l.equalized()).unwrap_or_default()
        };
        for (split, ratio) in ratios {
            self.set_split_ratio(split, ratio);
        }
        self.refresh_now();
    }

    /// Next/previous tab in the focused pane, wrapping (Mac nextSurface).
    pub fn cycle_tab(self: &Rc<Self>, win: &Rc<Win>, delta: i64) {
        let (Some(pane), Some(cur)) = (self.current_pane(win), self.current_surface(win)) else { return };
        let next = {
            let tree = self.tree.borrow();
            let Some((_, _, p)) = tree.locate_pane(pane) else { return };
            let n = p.tabs.len() as i64;
            let i = p.tabs.iter().position(|t| t.surface == cur).unwrap_or(0) as i64;
            p.tabs[((i + delta).rem_euclid(n)) as usize].surface
        };
        self.select_tab(&win.id, pane, next);
    }

    pub fn set_split_ratio(&self, split: u64, ratio: f64) {
        if let Err(e) = self.server.call("set-split-ratio", json!({"split": split, "ratio": ratio})) {
            eprintln!("cmux-linux: set-split-ratio: {e}");
        }
    }

    /// Opens a URL in a browser split next to the current pane (Mac: the
    /// sidebar's port links and terminal links open in-app).
    pub fn open_url_in_browser(self: &Rc<Self>, win: &Rc<Win>, uri: &str) {
        self.split_browser(win, "right", uri);
    }

    pub fn browser_widget(self: &Rc<Self>, win_id: &str, tab: &Tab) -> gtk::Widget {
        match &tab.tab_resource_id {
            Some(id) => {
                if self.browser_holders.borrow().get(id).is_some_and(|h| h != win_id) {
                    return self.elsewhere(win_id, id);
                }
                let key = self.tree.borrow().locate_surface(tab.surface).map(|(w, ..)| w.key.clone());
                let proxy = key.and_then(|k| self.proxy_port_for(&k).map(|p| (p, k)));
                crate::cef_host::widget_for(self, id, tab.surface, tab.url.as_deref(), proxy)
            }
            None => gtk::Label::new(Some("Browser tab without an id")).upcast(),
        }
    }

    /// Stands in for a browser page that is live in another window. Kept per
    /// window and tab so a refresh doesn't swap the widget.
    fn elsewhere(self: &Rc<Self>, win_id: &str, tab_id: &str) -> gtk::Widget {
        let Some(win) = self.win(win_id) else { return gtk::Box::new(gtk::Orientation::Vertical, 0).upcast() };
        if let Some(w) = win.placeholders.borrow().get(tab_id) {
            return w.clone();
        }
        let b = gtk::Button::with_label("Open in another window");
        b.add_css_class("pill");
        b.set_halign(gtk::Align::Center);
        b.set_valign(gtk::Align::Center);
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.set_hexpand(true);
        outer.set_vexpand(true);
        b.set_vexpand(true);
        outer.append(&b);
        let (app, win_id, tab_id_owned) = (Rc::downgrade(self), win_id.to_string(), tab_id.to_string());
        b.connect_clicked(move |_| {
            if let Some(app) = app.upgrade() {
                app.browser_holders.borrow_mut().insert(tab_id_owned.clone(), win_id.clone());
                app.schedule_refresh();
            }
        });
        let widget: gtk::Widget = outer.upcast();
        win.placeholders.borrow_mut().insert(tab_id.to_string(), widget.clone());
        widget
    }

    /// The browser view of the focused tab, if it is a browser.
    pub fn current_browser(&self, win: &Win) -> Option<Rc<crate::cef_host::BrowserView>> {
        let s = self.current_surface(win)?;
        let tree = self.tree.borrow();
        let (_, _, p, i) = tree.locate_surface(s)?;
        let t = &p.tabs[i];
        if !t.is_browser() {
            return None;
        }
        crate::cef_host::tab_view(t.tab_resource_id.as_deref()?)
    }

    pub fn new_browser_tab(self: &Rc<Self>, win: &Rc<Win>, pane: u64, url: &str) {
        let url = crate::cef_host::normalize_url(url);
        match self.server.call("new-browser-tab", json!({"url": url, "pane": pane})) {
            Ok(v) => {
                self.refresh_now();
                if let Some(s) = v.get("surface").and_then(Value::as_u64) {
                    self.focus_surface(win, s);
                }
            }
            Err(e) => self.error(&format!("New browser tab failed: {e}")),
        }
    }

    /// Splits the current pane and shows `url` in the new pane.
    pub fn split_browser(self: &Rc<Self>, win: &Rc<Win>, dir: &str, url: &str) {
        let Some(pane) = self.current_pane(win) else { return };
        let split = match self.server.call("split", json!({"pane": pane, "dir": dir})) {
            Ok(v) => v,
            Err(e) => return self.error(&format!("Split failed: {e}")),
        };
        let Some(term_surface) = split.get("surface").and_then(Value::as_u64) else { return };
        self.refresh_now();
        let Some(new_pane) = self.tree.borrow().locate_surface(term_surface).map(|(_, _, p, _)| p.id) else { return };
        self.new_browser_tab(win, new_pane, url);
        // The split created a shell; the new pane should hold only the page.
        self.close_tab(term_surface);
    }

    pub fn open_devtools(self: &Rc<Self>, v: &Rc<crate::cef_host::BrowserView>) {
        let Some(url) = v.devtools_url() else { return };
        let win = self.windows.borrow().iter().find(|w| w.window.is_active()).or(self.windows.borrow().first()).cloned();
        if let Some(win) = win {
            self.split_browser(&win, "down", &url);
        }
    }

    pub fn browser_action(self: &Rc<Self>, win: &Rc<Win>, action: &str) {
        let Some(v) = self.current_browser(win) else { return };
        match action {
            "back" => v.back(),
            "forward" => v.forward(),
            "reload" => v.reload(false),
            "hard-reload" => v.reload(true),
            "zoom-in" => v.zoom(0.5),
            "zoom-out" => v.zoom(-0.5),
            "zoom-reset" => v.zoom(0.0),
            "address-bar" => v.focus_address_bar(),
            "devtools" => self.open_devtools(&v),
            _ => {}
        }
    }

    /// Renders the focused window (or window `n` via "path#n") to a PNG.
    pub fn screenshot(&self, spec: &str) {
        let (path, idx) = match spec.rsplit_once('#') {
            Some((p, n)) => (p.to_string(), n.parse().unwrap_or(0)),
            None => (spec.to_string(), usize::MAX),
        };
        let wins = self.windows.borrow();
        let win = if idx == usize::MAX {
            wins.iter().find(|w| w.window.is_active()).or(wins.first())
        } else {
            wins.get(idx)
        };
        // "#active": whatever app window is active (Sleepy Mode, dialogs' parents).
        let active: Option<gtk::Widget> = spec.ends_with("#active").then(|| self.gtk_app.active_window().map(|w| w.upcast())).flatten();
        let path = if active.is_some() { spec.trim_end_matches("#active").to_string() } else { path };
        let Some(win) = win else { return };
        // Snapshot the content, not the toplevel: a suspended toplevel (screen
        // locked or blanked) paints nothing, but its children still can.
        let content = win.window.content();
        let w: &gtk::Widget = match (active.as_ref(), content.as_ref()) {
            (Some(a), _) => a,
            (None, Some(c)) if win.window.is_suspended() => c,
            _ => win.window.upcast_ref(),
        };
        let paintable = gtk::WidgetPaintable::new(Some(w));
        let (width, height) = (w.width(), w.height());
        let snap = gtk::Snapshot::new();
        paintable.snapshot(&snap, width as f64, height as f64);
        // Popovers and menus are separate surfaces; draw open ones on top.
        let mut stack = vec![w.clone()];
        while let Some(widget) = stack.pop() {
            let mut child = widget.first_child();
            while let Some(c) = child {
                if let Some(pop) = c.downcast_ref::<gtk::Popover>()
                    && pop.is_visible()
                    && let Some(p) = pop.compute_point(w, &gtk::graphene::Point::new(0.0, 0.0))
                {
                    snap.save();
                    snap.translate(&p);
                    gtk::WidgetPaintable::new(Some(pop)).snapshot(&snap, pop.width() as f64, pop.height() as f64);
                    snap.restore();
                }
                stack.push(c.clone());
                child = c.next_sibling();
            }
        }
        let Some(node) = snap.to_node() else {
            return eprintln!(
                "cmux-linux: empty snapshot (mapped={} drawable={} suspended={} {}x{})",
                w.is_mapped(),
                w.is_drawable(),
                win.window.is_suspended(),
                width,
                height
            );
        };
        let Some(renderer) = win.window.renderer() else { return };
        let tex = renderer.render_texture(&node, Some(&gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32)));
        if let Err(e) = tex.save_to_png(&path) {
            eprintln!("cmux-linux: screenshot {path}: {e}");
        }
    }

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
            _ => eprintln!("cmux-linux: unknown test action {name}"),
        }
    }

    /// Asks a question. `responses` are (id, label, destructive).
    pub fn ask(
        self: &Rc<Self>,
        win: &Win,
        heading: &str,
        body: &str,
        responses: &[(&str, &str, bool)],
        done: impl Fn(&str) + 'static,
    ) {
        let d = adw::AlertDialog::new(Some(heading), Some(body));
        for (id, label, destructive) in responses {
            d.add_response(id, label);
            if *destructive {
                d.set_response_appearance(id, adw::ResponseAppearance::Destructive);
            }
        }
        if let Some((first, ..)) = responses.first() {
            d.set_close_response(first);
        }
        let done: Rc<dyn Fn(&str)> = Rc::new(done);
        let cb = done.clone();
        let this = Rc::downgrade(self);
        d.connect_response(None, move |_, r| {
            if let Some(app) = this.upgrade()
                && let Ok(mut slot) = app.pending_dialog.try_borrow_mut()
            {
                *slot = None;
            }
            cb(r)
        });
        *self.pending_dialog.borrow_mut() = Some((d.clone(), done));
        d.present(Some(&win.window));
    }

    /// Test hook: answers the open dialog as if a button was pressed.
    pub fn answer_dialog(&self, response: &str) {
        let Some((d, done)) = self.pending_dialog.borrow_mut().take() else { return };
        d.force_close();
        done(response);
    }

    /// Briefly highlights the pane holding a surface (Mac: Flash Focused Panel).
    pub fn flash_surface(&self, surface: u64) {
        let tree = self.tree.borrow();
        let Some((ws, _, pane, _)) = tree.locate_surface(surface) else { return };
        for w in self.windows.borrow().iter() {
            if let Some(v) = w.views.borrow().get(&ws.key)
                && let Some(pv) = v.panes.borrow().get(&pane.id)
            {
                let frame = pv.frame.clone();
                frame.add_css_class("flash");
                glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || frame.remove_css_class("flash"));
            }
        }
    }

    pub fn error(&self, msg: &str) {
        eprintln!("cmux-linux: {msg}");
        if let Some(w) = self.windows.borrow().first() {
            let d = adw::AlertDialog::new(Some("cmux"), Some(msg));
            d.add_response("ok", "OK");
            d.present(Some(&w.window));
        }
    }
}

/// The text of a tab's pending notification, if any.
pub fn notification_text(t: &Tab) -> Option<String> {
    let n = t.notification.as_ref()?;
    if n.is_null() {
        return None;
    }
    let title = n.get("title").and_then(Value::as_str).unwrap_or_default();
    let body = n.get("body").and_then(Value::as_str).unwrap_or_default();
    let text = match (title.is_empty(), body.is_empty()) {
        (false, false) => format!("{title}: {body}"),
        (false, true) => title.to_string(),
        (true, false) => body.to_string(),
        (true, true) => n.as_str().unwrap_or("Needs attention").to_string(),
    };
    Some(text)
}

/// Opens a URL with the desktop's handler.
pub fn open_uri(uri: &str) {
    gtk::UriLauncher::new(uri).launch(None::<&gtk::Window>, None::<&gio::Cancellable>, |_| {});
}

pub fn settings_path() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("CMUX_LINUX_CONFIG") {
        return p.into();
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| cmux_linux_core::state::home().join(".config"))
        .join("cmux/config.toml")
}

/// A one-line text prompt (rename dialogs).
pub fn prompt(parent: &impl IsA<gtk::Widget>, title: &str, initial: &str, done: impl Fn(String) + 'static) {
    let d = adw::AlertDialog::new(Some(title), None);
    let entry = gtk::Entry::new();
    entry.set_text(initial);
    entry.set_activates_default(true);
    d.set_extra_child(Some(&entry));
    d.add_response("cancel", "Cancel");
    d.add_response("ok", "Rename");
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let e = entry.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            let t = e.text().to_string();
            if !t.trim().is_empty() {
                done(t);
            }
        }
    });
    d.present(Some(parent));
    entry.grab_focus();
}

/// Mac notification sound: a custom file (PipeWire or PulseAudio player),
/// else the desktop's message sound (libcanberra). Returns the command used.
pub fn play_notification_sound(custom: &str) -> Option<String> {
    let custom = custom.trim();
    let tries: Vec<(&str, Vec<String>)> = if !custom.is_empty() && std::path::Path::new(custom).is_file() {
        vec![("pw-play", vec![custom.to_string()]), ("paplay", vec![custom.to_string()])]
    } else {
        vec![("canberra-gtk-play", vec!["-i".into(), "message-new-instant".into()])]
    };
    for (cmd, args) in tries {
        if std::process::Command::new(cmd).args(&args).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().is_ok() {
            let used = format!("{cmd} {}", args.join(" "));
            eprintln!("cmux-linux: notification sound: {used}");
            return Some(used);
        }
    }
    None
}
