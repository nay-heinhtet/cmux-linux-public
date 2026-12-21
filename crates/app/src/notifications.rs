//! Notification panel (Mac `NotificationsPage`): every recent alert in one
//! list, Jump to Latest Unread, Clear All, per-row Open / Copy / Dismiss.

use crate::app::App;
use crate::meta::Note;
use crate::window::Win;
use cmux_linux_core::notify::{self, CLIENT_ID};
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::rc::Rc;

/// A notification with where it points in the current tree.
#[derive(Debug, Clone)]
pub struct Item {
    pub note: Note,
    pub read: bool,
    /// (workspace key, surface) when its terminal is still shown.
    pub target: Option<(String, u64)>,
    pub place: String,
}

impl App {
    pub fn notification_items(&self) -> Vec<Item> {
        let tree = self.tree.borrow();
        let meta = self.meta.borrow();
        let dismissed = self.dismissed_notes.borrow();
        meta.notifications
            .iter()
            .filter(|n| !dismissed.contains(&n.id))
            .map(|n| {
                let mut target = None;
                let mut place = String::new();
                if let Some(t) = &n.terminal {
                    'find: for w in &tree.workspaces {
                        for (_, tab) in w.all_tabs() {
                            if tab.terminal_resource_id.as_deref() == Some(t) {
                                target = Some((w.key.clone(), tab.surface));
                                place = format!("{} · {}", w.display_name(), tab.label());
                                break 'find;
                            }
                        }
                    }
                }
                let read = n.read_by.iter().any(|c| c == CLIENT_ID);
                Item { note: n.clone(), read, target, place }
            })
            .collect()
    }

    pub fn unread_count(&self) -> usize {
        self.notification_items().iter().filter(|i| !i.read).count()
    }

    /// Marks notifications read for this client (`notification.ack`).
    pub fn mark_read(self: &Rc<Self>, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        for chunk in ids.chunks(256) {
            let params = json!({"machine": "current", "session": "current", "client_id": CLIENT_ID, "notifications": chunk});
            if let Err(e) = self.raw_operation("notification.ack", params, true) {
                eprintln!("cmux-linux: notification.ack: {e}");
            }
        }
        // Reflect it at once; the poller confirms within a second.
        for n in self.meta.borrow_mut().notifications.iter_mut() {
            if ids.contains(&n.id) && !n.read_by.iter().any(|c| c == CLIENT_ID) {
                n.read_by.push(CLIENT_ID.into());
            }
        }
        self.rerender();
    }

    pub fn clear_all_notifications(self: &Rc<Self>) {
        let params = json!({"machine": "current", "session": "current"});
        if let Err(e) = self.raw_operation("notification.clear", params, true) {
            return self.error(&format!("Clear All failed: {e}"));
        }
        self.meta.borrow_mut().notifications.clear();
        self.rerender();
    }

    /// Opens a notification: shows its workspace, focuses its tab, marks it read.
    pub fn open_item(self: &Rc<Self>, win: &Rc<Win>, item: &Item) {
        for w in self.windows.borrow().iter() {
            w.bell.popdown();
        }
        self.mark_read(std::slice::from_ref(&item.note.id));
        let Some((key, surface)) = &item.target else { return };
        // The workspace may live in another window.
        let owner = self
            .windows
            .borrow()
            .iter()
            .find(|w| w.visible.borrow().contains(key))
            .cloned()
            .unwrap_or_else(|| win.clone());
        self.select_workspace(&owner.id, key);
        self.focus_surface(&owner, *surface);
        owner.window.present();
    }

    pub fn jump_to_latest_unread(self: &Rc<Self>, win: &Rc<Win>) {
        let items = self.notification_items();
        let keys: Vec<(u64, bool, bool)> = items.iter().map(|i| (i.note.created_at_ms, i.read, i.target.is_some())).collect();
        if let Some(i) = notify::latest_unread(&keys) {
            self.open_item(win, &items[i]);
        }
    }

    /// Mac "Mark Oldest Unread and Jump Next".
    pub fn mark_oldest_and_jump_next(self: &Rc<Self>, win: &Rc<Win>) {
        let items = self.notification_items();
        let keys: Vec<(u64, bool, bool)> = items.iter().map(|i| (i.note.created_at_ms, i.read, i.target.is_some())).collect();
        if let Some(i) = notify::oldest_unread(&keys) {
            self.mark_read(std::slice::from_ref(&items[i].note.id));
            self.jump_to_latest_unread(win);
        }
    }

    pub fn mark_all_read(self: &Rc<Self>) {
        let ids: Vec<String> = self.notification_items().into_iter().filter(|i| !i.read).map(|i| i.note.id).collect();
        self.mark_read(&ids);
    }

    /// Runs a `cmux.protocol/2` operation the SDK has no method for yet,
    /// through the server's own CLI (`cmux-tui raw operation`).
    pub fn raw_operation(&self, op: &str, params: Value, mutation: bool) -> Result<Value, String> {
        let mut cmd = std::process::Command::new(crate::server::cmux_tui_bin());
        cmd.args(["--session", &self.server.session, "--json", "raw", "operation", op, "--params-json", &params.to_string()]);
        if mutation {
            cmd.args(["--mutation", "--idempotency-key", &crate::app::new_id()]);
        }
        let out = cmd.output().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let v: Value = serde_json::from_str(text.trim()).map_err(|_| text.trim().to_string())?;
        if v.get("code").is_some() && v.get("value").is_none() {
            return Err(v.get("message").and_then(Value::as_str).unwrap_or("operation failed").to_string());
        }
        Ok(v)
    }
}

/// The header bell: shows the unread count and opens the panel.
pub fn bell(app: &Rc<App>, win_id: &str) -> (gtk::MenuButton, gtk::Label) {
    let button = gtk::MenuButton::new();
    button.set_tooltip_text(Some(&crate::i18n::tr("Show Notifications")));
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&gtk::Image::from_icon_name("cmux-bell-symbolic")));
    let badge = gtk::Label::new(None);
    badge.add_css_class("cmux-badge");
    badge.add_css_class("cmux-bell-badge");
    badge.set_halign(gtk::Align::End);
    badge.set_valign(gtk::Align::Start);
    badge.set_visible(false);
    overlay.add_overlay(&badge);
    button.set_child(Some(&overlay));
    let pop = gtk::Popover::new();
    pop.add_css_class("cmux-notifications");
    button.set_popover(Some(&pop));
    let appw = Rc::downgrade(app);
    let id = win_id.to_string();
    pop.connect_show(move |p| {
        if let Some(app) = appw.upgrade()
            && let Some(win) = app.win(&id)
        {
            fill_panel(&app, &win, p);
        }
    });
    (button, badge)
}

pub fn fill_panel(app: &Rc<App>, win: &Rc<Win>, pop: &gtk::Popover) {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.set_margin_top(8);
    root.set_margin_bottom(8);
    root.set_margin_start(8);
    root.set_margin_end(8);
    root.set_width_request(380);
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let title = gtk::Label::new(Some("Notifications"));
    title.add_css_class("heading");
    title.set_hexpand(true);
    title.set_xalign(0.0);
    head.append(&title);
    let items = app.notification_items();
    let jump = gtk::Button::with_label("Jump to Latest Unread");
    jump.add_css_class("flat");
    jump.set_sensitive(items.iter().any(|i| !i.read && i.target.is_some()));
    let clear = gtk::Button::with_label("Clear All");
    clear.add_css_class("flat");
    clear.set_sensitive(!items.is_empty());
    head.append(&jump);
    head.append(&clear);
    root.append(&head);
    {
        let (a, w, p) = (Rc::downgrade(app), Rc::downgrade(win), pop.downgrade());
        jump.connect_clicked(move |_| {
            if let (Some(app), Some(win), Some(p)) = (a.upgrade(), w.upgrade(), p.upgrade()) {
                p.popdown();
                app.jump_to_latest_unread(&win);
            }
        });
        let (a, p) = (Rc::downgrade(app), pop.downgrade());
        clear.connect_clicked(move |_| {
            if let (Some(app), Some(p)) = (a.upgrade(), p.upgrade()) {
                p.popdown();
                app.clear_all_notifications();
            }
        });
    }
    if items.is_empty() {
        let empty = adw::StatusPage::new();
        empty.set_icon_name(Some("cmux-bell-symbolic"));
        empty.set_title("No notifications yet");
        empty.set_description(Some("Desktop notifications will appear here for quick review."));
        empty.add_css_class("compact");
        root.append(&empty);
    } else {
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.set_selection_mode(gtk::SelectionMode::None);
        let now = glib::real_time() as u64 / 1000;
        for item in &items {
            list.append(&row(app, win, pop, item, now));
        }
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_max_content_height(480);
        scroll.set_propagate_natural_height(true);
        scroll.set_child(Some(&list));
        root.append(&scroll);
    }
    pop.set_child(Some(&root));
}

fn row(app: &Rc<App>, win: &Rc<Win>, pop: &gtk::Popover, item: &Item, now: u64) -> gtk::ListBoxRow {
    let r = gtk::ListBoxRow::new();
    r.set_activatable(true);
    let hb = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    hb.set_margin_top(6);
    hb.set_margin_bottom(6);
    hb.set_margin_start(8);
    hb.set_margin_end(4);
    let dot = gtk::Label::new(Some(if item.read { " " } else { "●" }));
    dot.add_css_class("cmux-unread-dot");
    dot.set_valign(gtk::Align::Start);
    hb.append(&dot);
    let vb = gtk::Box::new(gtk::Orientation::Vertical, 2);
    vb.set_hexpand(true);
    let t = gtk::Label::new(Some(&item.note.title));
    t.set_xalign(0.0);
    t.set_ellipsize(gtk::pango::EllipsizeMode::End);
    if !item.read {
        t.add_css_class("heading");
    }
    vb.append(&t);
    if !item.note.body.is_empty() {
        let b = gtk::Label::new(Some(&item.note.body));
        b.set_xalign(0.0);
        b.set_wrap(true);
        b.set_lines(3);
        b.set_ellipsize(gtk::pango::EllipsizeMode::End);
        vb.append(&b);
    }
    let meta = gtk::Label::new(Some(&format!(
        "{}{}",
        if item.place.is_empty() { String::new() } else { format!("{} · ", item.place) },
        notify::relative_time(now, item.note.created_at_ms)
    )));
    meta.set_xalign(0.0);
    meta.add_css_class("caption");
    meta.add_css_class("dim-label");
    vb.append(&meta);
    hb.append(&vb);
    let x = gtk::Button::from_icon_name("window-close-symbolic");
    x.add_css_class("flat");
    x.set_tooltip_text(Some(&crate::i18n::tr("Clear notification")));
    x.set_valign(gtk::Align::Start);
    hb.append(&x);
    r.set_child(Some(&hb));

    let open = {
        let (a, w, p, it) = (Rc::downgrade(app), Rc::downgrade(win), pop.downgrade(), item.clone());
        move || {
            if let (Some(app), Some(win), Some(p)) = (a.upgrade(), w.upgrade(), p.upgrade()) {
                p.popdown();
                app.open_item(&win, &it);
            }
        }
    };
    let dismiss = {
        let (a, w, p, id) = (Rc::downgrade(app), Rc::downgrade(win), pop.downgrade(), item.note.id.clone());
        move || {
            if let (Some(app), Some(win), Some(p)) = (a.upgrade(), w.upgrade(), p.upgrade()) {
                app.dismissed_notes.borrow_mut().insert(id.clone());
                app.mark_read(std::slice::from_ref(&id));
                fill_panel(&app, &win, &p);
            }
        }
    };
    let o = open.clone();
    r.connect_activate(move |_| o());
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let (o, d) = (open.clone(), dismiss.clone());
    let text = format!("{}\n{}", item.note.title, item.note.body);
    let rw = r.downgrade();
    click.connect_released(move |g, _, x, y| {
        if g.current_button() == 1 {
            o();
        } else if g.current_button() == 3
            && let Some(r) = rw.upgrade()
        {
            row_menu(&r, x, y, o.clone(), d.clone(), text.clone());
        }
    });
    r.add_controller(click);
    let d = dismiss.clone();
    x.connect_clicked(move |_| d());
    r
}

fn row_menu(r: &gtk::ListBoxRow, x: f64, y: f64, open: impl Fn() + 'static, dismiss: impl Fn() + 'static, text: String) {
    let menu = gtk::gio::Menu::new();
    let group = gtk::gio::SimpleActionGroup::new();
    let add = |label: &str, name: &str, f: Box<dyn Fn()>| {
        menu.append(Some(label), Some(&format!("note.{name}")));
        let a = gtk::gio::SimpleAction::new(name, None);
        a.connect_activate(move |_, _| f());
        group.add_action(&a);
    };
    add("Open", "open", Box::new(open));
    add("Copy", "copy", Box::new(move || {
        if let Some(d) = gdk::Display::default() {
            d.clipboard().set_text(&text);
        }
    }));
    add("Dismiss", "dismiss", Box::new(dismiss));
    r.insert_action_group("note", Some(&group));
    let pop = gtk::PopoverMenu::from_model(Some(&menu));
    pop.set_parent(r);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
}
