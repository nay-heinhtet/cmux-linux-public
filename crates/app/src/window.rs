//! One app window: workspace sidebar on the left, the selected workspace's
//! panes on the right. Each window is one durable `frontend_projection`.
//! Synced windows show the same workspaces; blank ones hold their own.

use crate::app::App;
use crate::layout::{self, BuildCtx, WorkspaceView};
use crate::terminal::TermView;
use adw::prelude::*;
use cmux_linux_core::model::Tree;
use cmux_linux_core::state::WindowState;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub struct Win {
    pub id: String,
    /// Shows only its own workspaces instead of the synced set.
    pub blank: bool,
    pub window: adw::ApplicationWindow,
    pub split: adw::OverlaySplitView,
    /// Right sidebar (files, find, sessions, feed, dock); filled on first show.
    pub right: adw::OverlaySplitView,
    pub list: gtk::ListBox,
    pub content: gtk::Stack,
    pub title: adw::WindowTitle,
    /// Keys a blank window claims in its projection.
    pub claims: RefCell<Vec<String>>,
    /// Keys assigned to this window from the last snapshot, in server order.
    pub visible: RefCell<Vec<String>>,
    pub selected: RefCell<Option<String>>,
    pub focused_pane: RefCell<HashMap<String, u64>>,
    pub selected_tab: RefCell<HashMap<u64, u64>>,
    pub views: RefCell<HashMap<String, Rc<WorkspaceView>>>,
    pub terms: RefCell<HashMap<String, Rc<TermView>>>,
    pub sidebar_sig: RefCell<String>,
    pub rows: RefCell<Vec<(String, gtk::ListBoxRow)>>,
    pub bell: gtk::MenuButton,
    pub bell_badge: gtk::Label,
    pub toasts: adw::ToastOverlay,
    pub find: crate::find::FindBar,
    pub overlay: gtk::Overlay,
    pub hint_layer: gtk::Fixed,
    /// Workspace key -> this window's zoomed pane (`None`: unzoomed),
    /// overriding the server's while several windows are open.
    pub zoom: RefCell<HashMap<String, Option<u64>>>,
    /// Browser tab id -> this window's stand-in for a page live elsewhere.
    pub placeholders: RefCell<HashMap<String, gtk::Widget>>,
    /// Blank windows own theirs; synced windows share `App::synced_layouts`.
    pub saved_layouts: std::rc::Rc<RefCell<std::collections::BTreeMap<String, cmux_linux_core::restore::SavedLayout>>>,
}

impl Win {
    pub fn new(app: &Rc<App>, state: &WindowState) -> Rc<Self> {
        let window = adw::ApplicationWindow::new(&app.gtk_app);
        window.set_default_size(state.width, state.height);
        if state.maximized {
            window.maximize();
        }
        window.set_title(Some("cmux"));

        // Sidebar.
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.set_selection_mode(gtk::SelectionMode::Single);
        let list_scroll = gtk::ScrolledWindow::new();
        list_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        list_scroll.set_vexpand(true);
        list_scroll.set_child(Some(&list));
        let side_header = adw::HeaderBar::new();
        side_header.set_show_title(false);
        let new_btn = gtk::Button::from_icon_name("list-add-symbolic");
        new_btn.set_tooltip_text(Some(&crate::i18n::tr("New Workspace")));
        new_btn.set_action_name(Some("win.new-workspace"));
        side_header.pack_start(&new_btn);
        let side = adw::ToolbarView::new();
        side.add_top_bar(&side_header);
        side.set_content(Some(&list_scroll));

        // Content.
        let content = gtk::Stack::new();
        content.set_transition_type(gtk::StackTransitionType::None);
        let title = adw::WindowTitle::new("cmux", "");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&title));
        let toggle = gtk::ToggleButton::new();
        toggle.set_icon_name("sidebar-show-symbolic");
        toggle.set_tooltip_text(Some(&crate::i18n::tr("Toggle Left Sidebar")));
        header.pack_start(&toggle);
        let menu = gio::Menu::new();
        menu.append(Some(&crate::i18n::tr("New Window")), Some("app.new-window"));
        menu.append(Some(&crate::i18n::tr("New Blank Window")), Some("app.new-blank-window"));
        menu.append(Some(&crate::i18n::tr("New Workspace")), Some("win.new-workspace"));
        menu.append(Some(&crate::i18n::tr("Close Workspace")), Some("win.close-workspace"));
        menu.append(Some(&crate::i18n::tr("Rename Workspace…")), Some("win.rename-workspace"));
        let pane_menu = gio::Menu::new();
        pane_menu.append(Some(&crate::i18n::tr("Split Right")), Some("win.split-right"));
        pane_menu.append(Some(&crate::i18n::tr("Split Down")), Some("win.split-down"));
        pane_menu.append(Some(&crate::i18n::tr("New Tab")), Some("win.new-tab"));
        pane_menu.append(Some(&crate::i18n::tr("Split Browser Right")), Some("win.split-browser-right"));
        pane_menu.append(Some(&crate::i18n::tr("Split Browser Down")), Some("win.split-browser-down"));
        pane_menu.append(Some(&crate::i18n::tr("Toggle Pane Zoom")), Some("win.toggle-zoom"));
        pane_menu.append(Some(&crate::i18n::tr("Equalize Splits")), Some("win.equalize-splits"));
        pane_menu.append(Some(&crate::i18n::tr("Undo Layout Change")), Some("win.undo-layout"));
        pane_menu.append(Some(&crate::i18n::tr("Saved Layouts…")), Some("win.layout-templates"));
        menu.append_section(None, &pane_menu);
        menu.append(Some(&crate::i18n::tr("Math Pane")), Some("win.math-pane"));
        menu.append(Some(&crate::i18n::tr("Agent Hooks…")), Some("win.agent-hooks"));
        menu.append(Some(&crate::i18n::tr("Ghostty Configuration…")), Some("win.ghostty-report"));
        menu.append(Some(&crate::i18n::tr("Settings…")), Some("app.settings"));
        menu.append(Some(&crate::i18n::tr("Check for Updates…")), Some("app.check-updates"));
        menu.append(Some(&crate::i18n::tr("Keyboard Shortcuts")), Some("win.show-shortcuts"));
        let help = gio::Menu::new();
        help.append(Some(&crate::i18n::tr("Sleepy Mode")), Some("app.sleepy"));
        help.append(Some(&crate::i18n::tr("Install cmux Command")), Some("app.install-cli"));
        help.append(Some(&crate::i18n::tr("Send Feedback")), Some("app.send-feedback"));
        help.append(Some(&crate::i18n::tr("About cmux")), Some("app.about"));
        menu.append_section(None, &help);
        menu.append(Some(&crate::i18n::tr("Close Window")), Some("window.close"));
        menu.append(Some(&crate::i18n::tr("Quit cmux")), Some("app.quit"));
        let menu_btn = gtk::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.set_menu_model(Some(&menu));
        header.pack_end(&menu_btn);
        let bell_slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.pack_end(&bell_slot);
        let find = crate::find::FindBar::new();
        let main = adw::ToolbarView::new();
        main.add_top_bar(&header);
        main.add_top_bar(&find.revealer);
        let right = adw::OverlaySplitView::new();
        right.set_sidebar_position(gtk::PackType::End);
        right.set_content(Some(&content));
        right.set_show_sidebar(false);
        right.set_min_sidebar_width(260.0);
        right.set_max_sidebar_width(520.0);
        main.set_content(Some(&right));

        let split = adw::OverlaySplitView::new();
        split.set_sidebar(Some(&side));
        split.set_content(Some(&main));
        split.set_min_sidebar_width(180.0);
        split.set_max_sidebar_width(state.sidebar_width.max(320.0));
        split.set_sidebar_width_fraction(0.2);
        split.set_show_sidebar(state.sidebar_visible);
        split.bind_property("show-sidebar", &toggle, "active").sync_create().bidirectional().build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&split));
        // Top-level overlay: hint labels float above everything.
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&toasts));
        let hint_layer = gtk::Fixed::new();
        hint_layer.set_can_target(false);
        hint_layer.set_visible(false);
        overlay.add_overlay(&hint_layer);
        window.set_content(Some(&overlay));

        let win = Rc::new(Self {
            id: state.id.clone(),
            blank: state.blank,
            window,
            split,
            right,
            list,
            content,
            title,
            claims: RefCell::new(Vec::new()),
            visible: RefCell::new(Vec::new()),
            selected: RefCell::new(state.selected.clone()),
            focused_pane: RefCell::new(HashMap::new()),
            selected_tab: RefCell::new(HashMap::new()),
            views: RefCell::new(HashMap::new()),
            terms: RefCell::new(HashMap::new()),
            sidebar_sig: RefCell::new(String::new()),
            rows: RefCell::new(Vec::new()),
            bell: gtk::MenuButton::new(),
            bell_badge: gtk::Label::new(None),
            toasts,
            zoom: Default::default(),
            placeholders: Default::default(),
            saved_layouts: if state.blank { Default::default() } else { app.synced_layouts.clone() },
            find,
            overlay,
            hint_layer,
        });
        // The bell needs the window handle, so it is built after `Win`.
        let (bell, badge) = crate::notifications::bell(app, &win.id);
        bell_slot.append(&bell);
        let win = {
            let mut w = Rc::try_unwrap(win).ok().expect("fresh window");
            w.bell = bell;
            w.bell_badge = badge;
            Rc::new(w)
        };

        {
            let app = Rc::downgrade(app);
            let id = win.id.clone();
            win.list.connect_row_selected(move |_, row| {
                let (Some(app), Some(row)) = (app.upgrade(), row) else { return };
                let key = row.widget_name().to_string();
                if !key.is_empty() {
                    app.select_workspace(&id, &key);
                }
            });
        }
        {
            // The window you turn to takes the browser pages it shows and
            // the size of its terminals.
            let app = Rc::downgrade(app);
            let id = win.id.clone();
            win.window.connect_is_active_notify(move |w| {
                if w.is_active()
                    && let Some(app) = app.upgrade()
                    && app.windows.borrow().len() > 1
                {
                    app.schedule_refresh();
                    app.fit_terminals(&id);
                }
            });
        }
        {
            let app = Rc::downgrade(app);
            let id = win.id.clone();
            win.window.connect_close_request(move |_| {
                if let Some(app) = app.upgrade() {
                    if app.hold_window_close(&id) {
                        return glib::Propagation::Stop;
                    }
                    app.window_closing(&id);
                }
                glib::Propagation::Proceed
            });
        }
        win.install_actions(app);
        win
    }

    pub fn close(win: &Rc<Win>) {
        win.window.close();
    }

    fn install_actions(self: &Rc<Self>, app: &Rc<App>) {
        let group = gio::SimpleActionGroup::new();
        let add = |name: &str, f: Box<dyn Fn(&Rc<App>, &Rc<Win>)>| {
            let a = gio::SimpleAction::new(name, None);
            let app = Rc::downgrade(app);
            let win = Rc::downgrade(self);
            a.connect_activate(move |_, _| {
                if let (Some(app), Some(win)) = (app.upgrade(), win.upgrade()) {
                    f(&app, &win);
                }
            });
            group.add_action(&a);
        };
        add("new-workspace", Box::new(|app, win| app.new_workspace(&win.id)));
        add("close-workspace", Box::new(|app, win| {
            let k_sel = win.selected.borrow().clone();
            if let Some(k) = k_sel {
                app.request_close_workspace(win, &k);
            }
        }));
        add("rename-workspace", Box::new(|app, win| {
            let k_sel = win.selected.borrow().clone();
            if let Some(k) = k_sel {
                app.prompt_rename_workspace(win, &k);
            }
        }));
        add("split-right", Box::new(|app, win| {
            if let Some(p) = app.current_pane(win) {
                app.split(&win.id, p, "right");
            }
        }));
        add("split-down", Box::new(|app, win| {
            if let Some(p) = app.current_pane(win) {
                app.split(&win.id, p, "down");
            }
        }));
        add("new-tab", Box::new(|app, win| {
            // A remembered pane may have died with its terminals.
            match app.current_pane(win).filter(|p| app.tree.borrow().locate_pane(*p).is_some()) {
                Some(p) => app.new_tab(&win.id, p),
                // A workspace whose terminals are gone has no pane to add to.
                None => app.open_terminal_in_empty(win),
            }
        }));
        add("close-tab", Box::new(|app, win| {
            if let Some(s) = app.current_surface(win) {
                app.request_close_tab(win, s);
            }
        }));
        for dir in ["left", "right", "up", "down"] {
            add(&format!("focus-{dir}"), Box::new(move |app, win| app.focus_direction(win, dir)));
        }
        {
            use cmux_linux_core::model::ResizeDir as R;
            for (name, d) in [("left", R::Left), ("right", R::Right), ("up", R::Up), ("down", R::Down)] {
                add(&format!("resize-{name}"), Box::new(move |app, win| app.resize_pane(win, d)));
            }
        }
        add("toggle-zoom", Box::new(|app, win| app.toggle_zoom(win)));
        add("undo-layout", Box::new(|app, win| app.undo_layout(win)));
        add("equalize-splits", Box::new(|app, win| app.equalize_splits(win)));
        add("layout-templates", Box::new(|app, win| app.show_layout_templates(win)));
        add("next-tab", Box::new(|app, win| app.cycle_tab(win, 1)));
        add("prev-tab", Box::new(|app, win| app.cycle_tab(win, -1)));
        add("split-browser-right", Box::new(|app, win| app.split_browser(win, "right", "https://cmux.com")));
        add("split-browser-down", Box::new(|app, win| app.split_browser(win, "down", "https://cmux.com")));
        add("open-browser", Box::new(|app, win| {
            if let Some(p) = app.current_pane(win) {
                app.new_browser_tab(win, p, "https://cmux.com");
            }
        }));
        for a in ["back", "forward", "reload", "hard-reload", "zoom-in", "zoom-out", "zoom-reset", "address-bar", "devtools"] {
            add(&format!("browser-{a}"), Box::new(move |app, win| app.browser_action(win, a)));
        }
        add("find-next", Box::new(|app, win| app.find_step(win, true)));
        add("find-previous", Box::new(|app, win| app.find_step(win, false)));
        add("hide-find", Box::new(|app, win| app.hide_find(win)));
        add("show-shortcuts", Box::new(|app, win| app.show_shortcuts(win)));
        add("ghostty-report", Box::new(|app, win| app.show_ghostty_report(win)));
        add("agent-hooks", Box::new(|app, win| app.show_hook_dialog(win)));
        add("math-pane", Box::new(|app, win| app.open_math_pane(win, None)));
        add("show-notifications", Box::new(|_, win| win.bell.popup()));
        add("jump-to-unread", Box::new(|app, win| app.jump_to_latest_unread(win)));
        add("mark-oldest-unread-jump-next", Box::new(|app, win| app.mark_oldest_and_jump_next(win)));
        add("mark-all-notifications-read", Box::new(|app, _| app.mark_all_read()));
        add("clear-all-notifications", Box::new(|app, _| app.clear_all_notifications()));
        add("toggle-sidebar", Box::new(|_, win| win.split.set_show_sidebar(!win.split.shows_sidebar())));
        self.window.insert_action_group("win", Some(&group));
    }

    pub fn state(&self) -> WindowState {
        WindowState {
            id: self.id.clone(),
            width: self.window.default_width(),
            height: self.window.default_height(),
            maximized: self.window.is_maximized(),
            sidebar_width: self.split.max_sidebar_width(),
            sidebar_visible: self.split.shows_sidebar(),
            selected: self.selected.borrow().clone(),
            blank: self.blank,
        }
    }

    /// The pane this window shows zoomed in workspace `key`.
    pub fn zoom_of(&self, key: &str, screen: &cmux_linux_core::model::Screen) -> Option<u64> {
        let panes: Vec<u64> = screen.panes.iter().map(|p| p.id).collect();
        cmux_linux_core::windows::zoom(self.zoom.borrow().get(key).copied(), screen.zoomed_pane, &panes)
    }

    /// Re-renders the window from a fresh server snapshot.
    pub fn update(self: &Rc<Self>, app: &Rc<App>, tree: &Tree, keys: Vec<String>) {
        // Pinned rows first, groups gathered (Mac sidebar order).
        let keys = cmux_linux_core::wsmeta::display(&keys, &crate::wsmeta::store()).1;
        *self.visible.borrow_mut() = keys.clone();
        // Selection stays valid.
        {
            let mut sel = self.selected.borrow_mut();
            if sel.as_ref().is_none_or(|k| !keys.contains(k)) {
                *sel = keys.first().cloned();
            }
        }
        self.update_sidebar(app, tree, &keys);
        let unread = app.unread_count();
        self.bell_badge.set_label(&unread.to_string());
        self.bell_badge.set_visible(unread > 0);
        if let Some(pop) = self.bell.popover()
            && pop.is_visible()
        {
            crate::notifications::fill_panel(app, self, &pop);
        }

        // Workspace views.
        let mut views = self.views.borrow_mut();
        let gone: Vec<String> = views.keys().filter(|k| !keys.contains(k)).cloned().collect();
        for k in gone {
            if let Some(v) = views.remove(&k) {
                self.content.remove(&v.root);
            }
        }
        for key in &keys {
            let ws = tree.workspace(key).unwrap();
            let view = views
                .entry(key.clone())
                .or_insert_with(|| {
                    let v = WorkspaceView::new(key);
                    self.content.add_named(&v.root, Some(key));
                    v
                })
                .clone();
            let zoomed = ws.main_screen().cloned().map(|mut s| {
                s.zoomed_pane = self.zoom_of(key, &s);
                s
            });
            let screen = zoomed.as_ref();
            let focused = self.focused_pane.borrow().get(key).copied().filter(|p| screen.is_some_and(|s| s.pane(*p).is_some()));
            let focused = focused.or_else(|| screen.and_then(|s| s.active_pane));
            if let Some(f) = focused {
                self.focused_pane.borrow_mut().insert(key.clone(), f);
            }
            let ctx = BuildCtx {
                app,
                win_id: &self.id,
                terms: &self.terms,
                selected_tab: &self.selected_tab,
                focused_pane: focused,
                canvas: app.canvas_for(&key, screen),
            };
            layout::update_workspace(&view, screen, &ctx);
            layout::set_focused_class(&view, focused);
        }
        drop(views);
        self.retire_unused_terminals(tree, &keys);
        self.show_selected(tree);
    }

    fn retire_unused_terminals(&self, tree: &Tree, keys: &[String]) {
        let live: std::collections::HashSet<String> = keys
            .iter()
            .filter_map(|k| tree.workspace(k))
            .flat_map(|w| w.terminal_ids())
            .collect();
        self.terms.borrow_mut().retain(|id, tv| {
            let keep = live.contains(id);
            if !keep {
                tv.retire();
                if tv.root.parent().is_some() {
                    tv.root.unparent();
                }
            }
            keep
        });
    }

    pub fn show_selected(&self, tree: &Tree) {
        let sel = self.selected.borrow().clone();
        match sel.as_ref().and_then(|k| tree.workspace(k)) {
            Some(ws) => {
                self.content.set_visible_child_name(&ws.key);
                self.title.set_title(&ws.display_name());
                let default = format!("{} — cmux", ws.display_name());
                let tpl = crate::settings_ui::cfg().str("app.windowTitleTemplate");
                let dir = crate::settings_ui::workspace_dir_label(&ws.key);
                self.window.set_title(Some(&cmux_linux_core::settings::window_title(&tpl, Some(&ws.display_name()), dir.as_deref(), &self.id, &default)));
            }
            None => {
                self.title.set_title("cmux");
                self.window.set_title(Some("cmux"));
            }
        }
        for (k, row) in self.rows.borrow().iter() {
            if Some(k) == sel.as_ref() && !row.is_selected() {
                self.list.select_row(Some(row));
            }
        }
    }

    pub fn update_sidebar(self: &Rc<Self>, app: &Rc<App>, tree: &Tree, keys: &[String]) {
        use cmux_linux_core::wsmeta::Line;
        let (lines, _) = cmux_linux_core::wsmeta::display(keys, &crate::wsmeta::store());
        let rows_data: Vec<crate::sidebar::RowData> =
            keys.iter().filter_map(|k| tree.workspace(k)).map(|w| app.row_data(w)).collect();
        let sig = format!("{lines:?}{rows_data:?}");
        if *self.sidebar_sig.borrow() == sig {
            return;
        }
        *self.sidebar_sig.borrow_mut() = sig;
        while let Some(c) = self.list.first_child() {
            self.list.remove(&c);
        }
        let mut rows = Vec::new();
        let mut in_group = false;
        for (li, line) in lines.iter().enumerate() {
            match line {
                Line::Header { name, count, collapsed } => {
                    in_group = !*collapsed;
                    self.list.append(&crate::sidebar::build_group_header(app, name, *count, *collapsed));
                }
                Line::Row(k) => {
                    let Some(data) = rows_data.iter().find(|d| d.key == *k) else { continue };
                    let i = keys.iter().position(|x| x == k).unwrap_or(99);
                    let row = crate::sidebar::build_row(app, self, data, i);
                    // Rows under an open header get the folder's side borders;
                    // the last one closes the box.
                    if in_group && crate::wsmeta::meta(k).group.is_some() && !crate::wsmeta::meta(k).pinned {
                        row.add_css_class("cmux-in-group");
                        let next_in = matches!(lines.get(li + 1), Some(Line::Row(n)) if crate::wsmeta::meta(n).group.is_some() && !crate::wsmeta::meta(n).pinned);
                        if !next_in {
                            row.add_css_class("cmux-group-last");
                        }
                    }
                    self.list.append(&row);
                    rows.push((data.key.clone(), row));
                }
            }
        }
        *self.rows.borrow_mut() = rows;
    }

    pub fn current_view(&self) -> Option<Rc<WorkspaceView>> {
        let k = self.selected.borrow().clone()?;
        self.views.borrow().get(&k).cloned()
    }
}

/// Window-level key handling that must run before VTE sees the key.
pub fn install_capture_keys(win: &Rc<Win>, app: &Rc<App>) {
    let ctl = gtk::EventControllerKey::new();
    ctl.set_propagation_phase(gtk::PropagationPhase::Capture);
    let app_weak = Rc::downgrade(app);
    let w = Rc::downgrade(win);
    ctl.connect_key_pressed(move |_, key, code, mods| {
        let (Some(app), Some(win)) = (app_weak.upgrade(), w.upgrade()) else { return glib::Propagation::Proceed };
        // Typing into the workspace means the person has seen it.
        app.ack_current(&win);
        // Ctrl+Tab moves to the next pane (its visible terminal); Ctrl+Shift+Tab rotates the tabs inside the focused pane.
        let ctrl_only = mods.contains(gdk::ModifierType::CONTROL_MASK) && !mods.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
        if ctrl_only && matches!(key, gdk::Key::Tab | gdk::Key::ISO_Left_Tab) {
            let shift = key == gdk::Key::ISO_Left_Tab || mods.contains(gdk::ModifierType::SHIFT_MASK);
            if shift {
                app.cycle_tab(&win, 1);
            } else {
                app.cycle_pane(&win, 1);
            }
            return glib::Propagation::Stop;
        }
        if app.hint_key(&win, key) || app.dispatch_key(&win, key, code, mods) {
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    win.window.add_controller(ctl);
    // Coming back to the window counts as reading every notification.
    let app_w = Rc::downgrade(app);
    win.window.connect_is_active_notify(move |w| {
        if w.is_active()
            && let Some(app) = app_w.upgrade()
        {
            app.mark_all_read();
        }
    });
    // Also once shortly after start, when the window opens already focused
    // and the notification list has just loaded.
    let app_w = Rc::downgrade(app);
    let win_w = Rc::downgrade(win);
    glib::timeout_add_seconds_local_once(3, move || {
        if let (Some(app), Some(win)) = (app_w.upgrade(), win_w.upgrade())
            && win.window.is_active()
        {
            app.mark_all_read();
        }
    });
    let _ = gdk::Key::a;
}
