//! Right sidebar (Mac `toggleRightSidebar`, `switchRightSidebarTo*`):
//! Files, Find in folder, Sessions, Feed, Inbox, Dock (a docked shell and
//! the server's sidebar plugin view) and Machines.

use crate::terminal::TermView;
use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use vte4::prelude::*;


/// One window's panel.
pub struct Panel {
    pub stack: adw::ViewStack,
    pub files: gtk::ListBox,
    pub path: gtk::Label,
    pub cwd: RefCell<PathBuf>,
    pub find_entry: gtk::SearchEntry,
    pub find_list: gtk::ListBox,
    pub sessions: gtk::ListBox,
    pub feed: gtk::ListBox,
    pub inbox: gtk::ListBox,
    pub dock: gtk::Box,
    /// The view of the window's Dock shell, in its own slot of `dock`.
    dock_slot: gtk::Box,
    dock_view: RefCell<Option<Rc<TermView>>>,
}

thread_local! {
    static PANELS: RefCell<HashMap<String, Rc<Panel>>> = RefCell::new(HashMap::new());
}

fn list() -> gtk::ListBox {
    let l = gtk::ListBox::new();
    l.add_css_class("navigation-sidebar");
    l
}

fn scrolled(w: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let s = gtk::ScrolledWindow::new();
    s.set_vexpand(true);
    s.set_hscrollbar_policy(gtk::PolicyType::Never);
    s.set_child(Some(w));
    s
}

fn label_row(title: &str, subtitle: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let b = gtk::Box::new(gtk::Orientation::Vertical, 1);
    b.set_margin_top(3);
    b.set_margin_bottom(3);
    let t = gtk::Label::new(Some(title));
    t.set_xalign(0.0);
    t.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    b.append(&t);
    if !subtitle.is_empty() {
        let s = gtk::Label::new(Some(subtitle));
        s.set_xalign(0.0);
        s.set_ellipsize(gtk::pango::EllipsizeMode::End);
        s.add_css_class("caption");
        s.add_css_class("dim-label");
        b.append(&s);
    }
    row.set_child(Some(&b));
    row
}

impl App {
    fn panel(self: &Rc<Self>, win: &Rc<Win>) -> Rc<Panel> {
        if let Some(p) = PANELS.with(|m| m.borrow().get(&win.id).cloned()) {
            return p;
        }
        let stack = adw::ViewStack::new();
        let switcher = adw::ViewSwitcher::new();
        switcher.set_stack(Some(&stack));
        switcher.set_policy(adw::ViewSwitcherPolicy::Narrow);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("cmux-right-sidebar");
        root.append(&switcher);
        root.append(&stack);
        stack.set_vexpand(true);

        // Files
        let fbox = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let path = gtk::Label::new(None);
        path.set_xalign(0.0);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        path.add_css_class("caption");
        path.set_margin_start(8);
        let files = list();
        fbox.append(&path);
        fbox.append(&scrolled(&files));
        stack.add_titled_with_icon(&fbox, Some("files"), &tr("Files"), "folder-symbolic");
        // Find
        let qbox = gtk::Box::new(gtk::Orientation::Vertical, 4);
        let find_entry = gtk::SearchEntry::new();
        find_entry.set_placeholder_text(Some(&tr("Find in Folder")));
        find_entry.set_margin_start(6);
        find_entry.set_margin_end(6);
        let find_list = list();
        qbox.append(&find_entry);
        qbox.append(&scrolled(&find_list));
        stack.add_titled_with_icon(&qbox, Some("find"), &tr("Find"), "system-search-symbolic");
        let sessions = list();
        stack.add_titled_with_icon(&scrolled(&sessions), Some("sessions"), &tr("Sessions"), "document-open-recent-symbolic");
        let feed = list();
        stack.add_titled_with_icon(&scrolled(&feed), Some("feed"), &tr("Feed"), "preferences-system-notifications-symbolic");
        let inbox = list();
        stack.add_titled_with_icon(&scrolled(&inbox), Some("inbox"), &tr("Inbox"), "mail-unread-symbolic");
        let dock = gtk::Box::new(gtk::Orientation::Vertical, 4);
        stack.add_titled_with_icon(&dock, Some("dock"), &tr("Dock"), "utilities-terminal-symbolic");
        let machines = adw::StatusPage::new();
        machines.set_icon_name(Some("network-server-symbolic"));
        machines.set_title(&tr("Machines"));
        machines.set_description(Some(&tr("Cloud machines need a signed-in cmux account and plan (Settings > Account).")));
        stack.add_titled_with_icon(&machines, Some("machines"), &tr("Machines"), "network-server-symbolic");
        win.right.set_sidebar(Some(&root));

        let p = Rc::new(Panel { stack, files, path, cwd: RefCell::new(PathBuf::new()), find_entry, find_list, sessions, feed, inbox, dock, dock_slot: gtk::Box::new(gtk::Orientation::Vertical, 0), dock_view: RefCell::new(None) });
        self.wire_panel(win, &p);
        PANELS.with(|m| m.borrow_mut().insert(win.id.clone(), p.clone()));
        p
    }

    fn wire_panel(self: &Rc<Self>, win: &Rc<Win>, p: &Rc<Panel>) {
        let (aw, ww, pw) = (Rc::downgrade(self), Rc::downgrade(win), Rc::downgrade(p));
        p.stack.connect_visible_child_name_notify(move |_| {
            if let (Some(a), Some(w), Some(p)) = (aw.upgrade(), ww.upgrade(), pw.upgrade()) {
                a.fill_page(&w, &p);
            }
        });
        let (aw, ww, pw) = (Rc::downgrade(self), Rc::downgrade(win), Rc::downgrade(p));
        p.files.connect_row_activated(move |_, row| {
            let (Some(a), Some(w), Some(p)) = (aw.upgrade(), ww.upgrade(), pw.upgrade()) else { return };
            let name = row.widget_name().to_string();
            let target = if name == ".." { p.cwd.borrow().parent().map(Path::to_path_buf) } else { Some(p.cwd.borrow().join(&name)) };
            let Some(t) = target else { return };
            if t.is_dir() {
                *p.cwd.borrow_mut() = t;
                a.fill_files(&p);
            } else {
                a.open_file_viewer(&w, &t, None);
            }
        });
        // Right-click a file: open with the default app, or copy its path.
        let click = gtk::GestureClick::new();
        click.set_button(3);
        let pw = Rc::downgrade(p);
        click.connect_pressed(move |g, _, x, y| {
            let Some(p) = pw.upgrade() else { return };
            let Some(row) = p.files.row_at_y(y as i32) else { return };
            let path = p.cwd.borrow().join(row.widget_name().as_str());
            let menu = gio::Menu::new();
            menu.append(Some(&tr("Open with Default App")), Some("file.open"));
            menu.append(Some(&tr("Copy Path")), Some("file.copy"));
            let group = gio::SimpleActionGroup::new();
            let (a, b) = (gio::SimpleAction::new("open", None), gio::SimpleAction::new("copy", None));
            let p1 = path.clone();
            a.connect_activate(move |_, _| crate::app::open_uri(&format!("file://{}", p1.display())));
            b.connect_activate(move |_, _| {
                if let Some(d) = gdk::Display::default() {
                    d.clipboard().set_text(&path.to_string_lossy());
                }
            });
            group.add_action(&a);
            group.add_action(&b);
            p.files.insert_action_group("file", Some(&group));
            let pop = gtk::PopoverMenu::from_model(Some(&menu));
            pop.set_parent(&p.files);
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            pop.connect_closed(|p| {
                let p = p.clone();
                glib::idle_add_local_once(move || p.unparent());
            });
            pop.popup();
            g.set_state(gtk::EventSequenceState::Claimed);
        });
        p.files.add_controller(click);
        let (aw, pw) = (Rc::downgrade(self), Rc::downgrade(p));
        p.find_entry.connect_activate(move |e| {
            if let (Some(a), Some(p)) = (aw.upgrade(), pw.upgrade()) {
                a.run_find(&p, &e.text());
            }
        });
        let (aw, ww, pw) = (Rc::downgrade(self), Rc::downgrade(win), Rc::downgrade(p));
        p.find_list.connect_row_activated(move |_, row| {
            let (Some(a), Some(w), Some(p)) = (aw.upgrade(), ww.upgrade(), pw.upgrade()) else { return };
            let name = row.widget_name().to_string();
            if let Some((file, line)) = name.rsplit_once(':') {
                a.open_file_viewer(&w, &p.cwd.borrow().join(file), line.parse().ok());
            }
        });
        let (aw, ww) = (Rc::downgrade(self), Rc::downgrade(win));
        p.sessions.connect_row_activated(move |_, row| {
            let (Some(a), Some(w)) = (aw.upgrade(), ww.upgrade()) else { return };
            let n = row.widget_name().to_string();
            let mut it = n.splitn(3, '|');
            let (agent, sid, cwd) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().filter(|c| !c.is_empty()));
            a.resume_session(&w, agent, sid, cwd);
        });
        for l in [&p.feed, &p.inbox] {
            let aw = Rc::downgrade(self);
            l.connect_row_activated(move |_, row| {
                if let Some(a) = aw.upgrade() {
                    a.open_notification_target(row.widget_name().as_str());
                }
            });
        }
    }

    fn fill_page(self: &Rc<Self>, win: &Rc<Win>, p: &Rc<Panel>) {
        match p.stack.visible_child_name().as_deref() {
            Some("files") | Some("find") => self.fill_files(p),
            Some("sessions") => self.fill_sessions(p),
            Some("feed") => self.fill_feed(p, false),
            Some("inbox") => self.fill_feed(p, true),
            Some("dock") => self.fill_dock(&win.id, p),
            _ => {}
        }
    }

    fn fill_files(&self, p: &Panel) {
        while let Some(c) = p.files.first_child() {
            p.files.remove(&c);
        }
        let dir = p.cwd.borrow().clone();
        p.path.set_text(&dir.display().to_string());
        if dir.parent().is_some() {
            let r = label_row("..", "");
            r.set_widget_name("..");
            p.files.append(&r);
        }
        let mut entries: Vec<(bool, String)> =
            std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| (e.path().is_dir(), e.file_name().to_string_lossy().into_owned())).filter(|(_, n)| !n.starts_with('.')).collect();
        entries.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
        for (is_dir, name) in entries.into_iter().take(2000) {
            let r = label_row(&if is_dir { format!("📁 {name}") } else { name.clone() }, "");
            r.set_widget_name(&name);
            p.files.append(&r);
        }
    }

    /// Mac Find in Directory: ripgrep (or grep) in the panel's folder.
    fn run_find(self: &Rc<Self>, p: &Rc<Panel>, query: &str) {
        while let Some(c) = p.find_list.first_child() {
            p.find_list.remove(&c);
        }
        if query.trim().is_empty() {
            return;
        }
        let (dir, q) = (p.cwd.borrow().clone(), query.to_string());
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let rg = std::process::Command::new("rg").args(["--line-number", "--no-heading", "--color=never", "--max-count", "20", "--max-columns", "200", "--fixed-strings", "--", &q, "."]).current_dir(&dir).output();
            let out = match rg {
                Ok(o) if o.status.code().is_some() => o.stdout,
                _ => std::process::Command::new("grep").args(["-rnIF", "--exclude-dir=.git", "-m", "20", "--", &q, "."]).current_dir(&dir).output().map(|o| o.stdout).unwrap_or_default(),
            };
            let _ = tx.send_blocking(String::from_utf8_lossy(&out).into_owned());
        });
        let pw = Rc::downgrade(p);
        glib::spawn_future_local(async move {
            let Ok(text) = rx.recv().await else { return };
            let Some(p) = pw.upgrade() else { return };
            let mut n = 0;
            for l in text.lines().take(500) {
                let mut it = l.splitn(3, ':');
                let (Some(f), Some(line), Some(t)) = (it.next(), it.next(), it.next()) else { continue };
                let f = f.trim_start_matches("./");
                let r = label_row(&format!("{f}:{line}"), t.trim());
                r.set_widget_name(&format!("{f}:{line}"));
                p.find_list.append(&r);
                n += 1;
            }
            if n == 0 {
                p.find_list.append(&label_row(&tr("No matches"), ""));
            }
        });
    }

    fn fill_sessions(&self, p: &Panel) {
        while let Some(c) = p.sessions.first_child() {
            p.sessions.remove(&c);
        }
        let mut ts = cmux_linux_core::transcripts::list(&cmux_linux_core::transcripts::roots());
        ts.sort_by(|a, b| b.modified.cmp(&a.modified));
        for t in ts.into_iter().take(200) {
            let text = std::fs::read_to_string(&t.path).unwrap_or_default();
            let (mut first, mut cwd) = (String::new(), String::new());
            for l in text.lines().take(200) {
                let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
                let (role, body, c) = cmux_linux_core::transcripts::line_text(&v);
                if cwd.is_empty()
                    && let Some(c) = c
                {
                    cwd = c;
                }
                if first.is_empty() && role == "user" && !body.trim().is_empty() {
                    first = body.trim().chars().take(120).collect();
                }
            }
            let when = glib::DateTime::from_unix_local(t.modified.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)).ok().and_then(|d| d.format("%Y-%m-%d %H:%M").ok()).map(|s| s.to_string()).unwrap_or_default();
            let title = if first.is_empty() { t.session_id.clone() } else { first };
            let r = label_row(&title, &format!("{} · {when} · {cwd}", t.agent));
            r.set_widget_name(&format!("{}|{}|{cwd}", t.agent, t.session_id));
            p.sessions.append(&r);
        }
    }

    /// Feed: every agent alert, newest first. Inbox: only unread ones.
    fn fill_feed(&self, p: &Panel, inbox: bool) {
        let l = if inbox { &p.inbox } else { &p.feed };
        while let Some(c) = l.first_child() {
            l.remove(&c);
        }
        let mut items = self.notification_items();
        items.sort_by(|a, b| b.note.created_at_ms.cmp(&a.note.created_at_ms));
        let mut n = 0;
        for it in items.into_iter().filter(|i| !inbox || !i.read).take(300) {
            let r = label_row(&it.note.title, &format!("{} · {}", it.place, it.note.body));
            r.set_widget_name(&it.target.map(|(_, s)| s.to_string()).unwrap_or_default());
            l.append(&r);
            n += 1;
        }
        if n == 0 {
            l.append(&label_row(&tr(if inbox { "Inbox is empty" } else { "No agent activity yet" }), ""));
        }
    }

    /// Dock: a shell docked beside the workspace, and the server's sidebar
    /// plugin view (`cmux-tui sidebar view attach`).
    fn fill_dock(self: &Rc<Self>, win_id: &str, p: &Panel) {
        if p.dock.first_child().is_some() {
            return self.fill_dock_shell(win_id, p);
        }
        let plugin_label = gtk::Label::new(Some(&tr("Sidebar plugin")));
        plugin_label.add_css_class("caption-heading");
        plugin_label.set_xalign(0.0);
        plugin_label.set_margin_start(6);
        p.dock.append(&plugin_label);
        p.dock.append(&self.plugin_view());
        let shell_label = gtk::Label::new(Some(&tr("Dock")));
        shell_label.add_css_class("caption-heading");
        shell_label.set_xalign(0.0);
        shell_label.set_margin_start(6);
        p.dock.append(&shell_label);
        p.dock_slot.set_vexpand(true);
        p.dock.append(&p.dock_slot);
        self.fill_dock_shell(win_id, p);
    }

    fn fill_dock_shell(self: &Rc<Self>, win_id: &str, p: &Panel) {
        let cwd = p.cwd.borrow().to_str().map(str::to_string).filter(|s| !s.is_empty());
        let Some(tab) = self.ensure_dock_shell(win_id, cwd) else { return };
        let Some(id) = tab.terminal_resource_id.clone() else { return };
        if p.dock_view.borrow().as_ref().is_some_and(|v| v.terminal_resource_id == id) {
            return;
        }
        if let Some(old) = p.dock_view.take() {
            old.retire();
            p.dock_slot.remove(&old.root);
        }
        let view = TermView::new(&self.server.session, &id, tab.surface);
        self.apply_look(&view);
        view.root.set_vexpand(true);
        p.dock_slot.append(&view.root);
        *p.dock_view.borrow_mut() = Some(view);
    }

    /// Drops the window's view of its Dock shell.
    pub fn forget_dock_view(&self, win_id: &str) {
        let Some(p) = PANELS.with(|m| m.borrow().get(win_id).cloned()) else { return };
        if let Some(old) = p.dock_view.take() {
            old.retire();
            p.dock_slot.remove(&old.root);
        }
    }

    /// A Dock shell that ended (`exit`) is replaced while its page is shown.
    pub fn sync_docks(self: &Rc<Self>) {
        for win in self.windows.borrow().clone() {
            let Some(p) = PANELS.with(|m| m.borrow().get(&win.id).cloned()) else { continue };
            let held = p.dock_view.borrow().as_ref().map(|v| v.terminal_resource_id.clone());
            let Some(held) = held else { continue };
            if self.dock_tab(&win.id).and_then(|t| t.terminal_resource_id).as_deref() == Some(held.as_str()) {
                continue;
            }
            self.forget_dock_view(&win.id);
            if win.right.shows_sidebar() && p.stack.visible_child_name().as_deref() == Some("dock") {
                self.fill_dock_shell(&win.id, &p);
            }
        }
    }

    /// Every Dock view, for settings that restyle terminals.
    pub fn dock_views(&self) -> Vec<Rc<TermView>> {
        PANELS.with(|m| m.borrow().values().filter_map(|p| p.dock_view.borrow().clone()).collect())
    }

    /// Shows (or hides when already on that page) the right sidebar page.
    pub fn right_sidebar(self: &Rc<Self>, win: &Rc<Win>, page: Option<&str>) {
        let p = self.panel(win);
        // Files and Find start in the current workspace's folder.
        let dir = win.selected.borrow().clone().and_then(|k| crate::settings_ui::workspace_dir(&k)).or_else(|| self.current_surface(win).and_then(|s| self.surface_cwd(s)));
        if let Some(d) = dir {
            *p.cwd.borrow_mut() = d.into();
        }
        match page {
            None => win.right.set_show_sidebar(!win.right.shows_sidebar()),
            Some(pg) => {
                win.right.set_show_sidebar(true);
                if p.stack.visible_child_name().as_deref() != Some(pg) {
                    p.stack.set_visible_child_name(pg);
                }
            }
        }
        if win.right.shows_sidebar() {
            self.fill_page(win, &p);
        }
    }

    pub fn register_right_sidebar(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("toggleRightSidebar".into(), Rc::new(|app, win, _| app.right_sidebar(win, None)));
        ex.insert("focusRightSidebar".into(), Rc::new(|app, win, _| {
            app.right_sidebar(win, Some("files"));
            if let Some(p) = PANELS.with(|m| m.borrow().get(&win.id).cloned()) {
                p.files.grab_focus();
            }
        }));
        for (action, page) in [("Files", "files"), ("Find", "find"), ("Sessions", "sessions"), ("Feed", "feed"), ("Dock", "dock"), ("Machines", "machines")] {
            ex.insert(format!("switchRightSidebarTo{action}"), Rc::new(move |app, win, _| app.right_sidebar(win, Some(page))));
        }
        ex.insert("findInDirectory".into(), Rc::new(|app, win, _| {
            app.right_sidebar(win, Some("find"));
            if let Some(p) = PANELS.with(|m| m.borrow().get(&win.id).cloned()) {
                p.find_entry.grab_focus();
            }
        }));
        ex.insert("agentInbox".into(), Rc::new(|app, win, _| app.right_sidebar(win, Some("inbox"))));
    }

    /// Test hook: "find <text>" in the open panel.
    pub fn right_find(self: &Rc<Self>, win: &Rc<Win>, q: &str) {
        let p = self.panel(win);
        p.find_entry.set_text(q);
        self.run_find(&p, q);
    }

    pub fn right_activate_first(self: &Rc<Self>, win: &Rc<Win>, page: &str) {
        let p = self.panel(win);
        let l = match page {
            "files" => &p.files,
            "find" => &p.find_list,
            "sessions" => &p.sessions,
            "feed" => &p.feed,
            _ => &p.inbox,
        };
        // Skip the ".." row in Files.
        let row = l.row_at_index(if page == "files" { 1 } else { 0 });
        if let Some(r) = row {
            r.activate();
        }
    }
}

/// One row of a sidebar view render as Pango markup (attrs: 1 bold,
/// 2 italic, 4 underline; fg/bg are `#rrggbb`).
pub fn row_markup(runs: &[serde_json::Value]) -> String {
    let mut out = String::new();
    for r in runs {
        let text = glib::markup_escape_text(r["text"].as_str().unwrap_or(""));
        let a = r["attrs"].as_u64().unwrap_or(0);
        let mut attrs = String::new();
        if a & 1 != 0 {
            attrs.push_str(" weight=\"bold\"");
        }
        if a & 2 != 0 {
            attrs.push_str(" style=\"italic\"");
        }
        if a & 4 != 0 {
            attrs.push_str(" underline=\"single\"");
        }
        for (k, n) in [("fg", "foreground"), ("bg", "background")] {
            if let Some(c) = r[k].as_str().filter(|c| c.starts_with('#')) {
                attrs.push_str(&format!(" {n}=\"{c}\""));
            }
        }
        if attrs.is_empty() { out.push_str(&text) } else { out.push_str(&format!("<span{attrs}>{text}</span>")) }
    }
    out
}

impl App {
    /// The server's sidebar view (plugin or built-in), drawn from its
    /// render stream (`sidebar view attach --jsonl`: snapshot, then patches).
    fn plugin_view(&self) -> gtk::Widget {
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_yalign(0.0);
        label.add_css_class("monospace");
        label.set_selectable(true);
        label.set_margin_start(4);
        let sc = gtk::ScrolledWindow::new();
        sc.set_min_content_height(200);
        sc.set_child(Some(&label));
        let (bin, session) = (crate::server::cmux_tui_bin(), self.server.session.clone());
        let (tx, rx) = async_channel::unbounded::<String>();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let ensure = std::process::Command::new(&bin).args(["--session", &session, "sidebar", "view", "ensure", "--cols", "44", "--rows", "14"]).output();
            if let Ok(o) = &ensure
                && !o.status.success()
            {
                let _ = tx.send_blocking(format!("!{}", String::from_utf8_lossy(&o.stdout).trim()));
                return;
            }
            let Ok(mut child) = std::process::Command::new(&bin).args(["--session", &session, "--jsonl", "sidebar", "view", "attach"]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn() else { return };
            let out = child.stdout.take().unwrap();
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send_blocking(line).is_err() {
                    break;
                }
            }
            let _ = child.kill();
        });
        let lw = label.downgrade();
        glib::spawn_future_local(async move {
            let mut rows: Vec<String> = Vec::new();
            while let Ok(line) = rx.recv().await {
                let Some(label) = lw.upgrade() else { break };
                if let Some(msg) = line.strip_prefix('!') {
                    label.set_text(&format!("{msg}\n\n{}", tr("Configure one with sidebar.plugin in cmux-tui.json or cmux sidebar plugin install.")));
                    continue;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
                let item = v.get("item").unwrap_or(&v);
                let render = &item["render"];
                if item["kind"] == "snapshot" || render["full_reset"] == true {
                    rows.clear();
                }
                for r in render["rows"].as_array().into_iter().flatten() {
                    let n = r["row"].as_u64().unwrap_or(0) as usize;
                    if rows.len() <= n {
                        rows.resize(n + 1, String::new());
                    }
                    rows[n] = row_markup(r["runs"].as_array().map(Vec::as_slice).unwrap_or(&[]));
                }
                label.set_markup(&rows.join("\n"));
            }
        });
        sc.upcast()
    }
}
