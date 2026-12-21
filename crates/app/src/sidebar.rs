//! Workspace rows in the left sidebar (the Mac app's vertical tabs).

use crate::app::App;
use crate::window::Win;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::rc::Rc;

/// Everything a row shows. Compared as a whole to skip needless rebuilds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RowData {
    pub key: String,
    pub name: String,
    pub details: Vec<String>,
    /// (label, url)
    pub prs: Vec<(String, String)>,
    pub ports: Vec<u16>,
    pub alert: Option<String>,
    pub unread: usize,
    pub agent: Option<String>,
    pub description: Option<String>,
    /// (lane, set by hand)
    pub status: (String, bool),
    pub color: Option<String>,
    pub pinned: bool,
    /// (done, total)
    pub todos: (usize, usize),
    pub marked: bool,
    pub manual_unread: bool,
}

pub fn build_row(app: &Rc<App>, win: &Rc<Win>, data: &RowData, index: usize) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&data.key);
    row.add_css_class("cmux-ws-row");
    if data.marked {
        row.add_css_class("cmux-ws-marked");
    }
    let outer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    if let Some(c) = &data.color {
        outer.append(&crate::wsmeta::color_strip(c));
    }
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    vbox.set_hexpand(true);
    outer.append(&vbox);
    vbox.set_margin_top(4);
    vbox.set_margin_bottom(4);
    vbox.set_margin_start(4);
    vbox.set_margin_end(4);
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let name = gtk::Label::new(Some(&data.name));
    name.set_xalign(0.0);
    name.set_hexpand(true);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.add_css_class("cmux-ws-name");
    if data.pinned {
        let pin = gtk::Image::from_icon_name("view-pin-symbolic");
        pin.set_tooltip_text(Some(&crate::i18n::tr("Pinned")));
        top.append(&pin);
    }
    top.append(&name);
    if data.status.1 || matches!(data.status.0.as_str(), "review" | "done") {
        let st = gtk::Label::new(Some(&crate::i18n::tr(cmux_linux_core::wsmeta::status_label(&data.status.0))));
        st.add_css_class("caption");
        st.add_css_class("cmux-ws-status");
        st.add_css_class(&format!("status-{}", data.status.0));
        top.append(&st);
    }
    if let Some(agent) = &data.agent {
        let l = gtk::Label::new(Some(agent));
        l.add_css_class("cmux-agent-state");
        l.add_css_class(&format!("agent-{}", agent.to_lowercase().replace(' ', "-")));
        top.append(&l);
    }
    if data.unread > 0 || data.manual_unread {
        let badge = gtk::Label::new(Some(&if data.unread > 0 { data.unread.to_string() } else { "•".to_string() }));
        badge.add_css_class("cmux-badge");
        top.append(&badge);
    }
    if index < 9 {
        let hint = gtk::Label::new(Some(&format!("{}", index + 1)));
        hint.add_css_class("dim-label");
        hint.add_css_class("caption");
        top.append(&hint);
    }
    vbox.append(&top);
    if let Some(d) = &data.description {
        let l = gtk::Label::new(Some(d));
        l.set_xalign(0.0);
        l.set_wrap(true);
        l.add_css_class("caption");
        l.add_css_class("cmux-ws-description");
        vbox.append(&l);
    }
    if data.todos.1 > 0 {
        let l = gtk::Label::new(Some(&format!("☑ {}/{}", data.todos.0, data.todos.1)));
        l.set_xalign(0.0);
        l.add_css_class("caption");
        l.add_css_class("dim-label");
        vbox.append(&l);
    }
    for d in &data.details {
        let l = gtk::Label::new(Some(d));
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        l.add_css_class("caption");
        l.add_css_class("dim-label");
        vbox.append(&l);
    }
    for (label, url) in &data.prs {
        let l = gtk::Label::new(None);
        l.set_markup(&format!("<a href=\"{}\">{}</a>", glib::markup_escape_text(url), glib::markup_escape_text(label)));
        l.set_xalign(0.0);
        l.add_css_class("caption");
        l.add_css_class("cmux-ws-pr");
        l.connect_activate_link(|_, uri| {
            crate::app::open_uri(uri);
            glib::Propagation::Stop
        });
        vbox.append(&l);
    }
    if !data.ports.is_empty() {
        let pbox = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for port in &data.ports {
            let l = gtk::Label::new(None);
            l.set_markup(&format!("<a href=\"http://localhost:{port}\">:{port}</a>"));
            l.set_tooltip_text(Some(&crate::i18n::tr("Open localhost port")));
            l.add_css_class("caption");
            l.add_css_class("monospace");
            let appw = Rc::downgrade(app);
            let ww = Rc::downgrade(win);
            l.connect_activate_link(move |_, uri| {
                if let (Some(app), Some(win)) = (appw.upgrade(), ww.upgrade()) {
                    app.open_url_in_browser(&win, uri);
                }
                glib::Propagation::Stop
            });
            pbox.append(&l);
        }
        vbox.append(&pbox);
    }
    if let Some(alert) = &data.alert {
        let l = gtk::Label::new(Some(alert));
        l.set_xalign(0.0);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        l.set_lines(2);
        l.set_wrap(true);
        l.add_css_class("caption");
        l.add_css_class("cmux-ws-alert");
        vbox.append(&l);
    }
    row.set_child(Some(&outer));

    // Drag to reorder.
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::MOVE);
    let key = data.key.clone();
    drag.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&format!("cmux-ws:{key}").to_value())));
    let rw = row.downgrade();
    drag.connect_drag_begin(move |src, _| {
        if let Some(r) = rw.upgrade() {
            src.set_icon(Some(&gtk::WidgetPaintable::new(Some(&r))), 0, 0);
        }
    });
    row.add_controller(drag);
    let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    let appw = Rc::downgrade(app);
    let target = data.key.clone();
    let rw = row.downgrade();
    drop.connect_drop(move |_, value, _, y| {
        let Ok(s) = value.get::<String>() else { return false };
        let Some(src) = s.strip_prefix("cmux-ws:") else { return false };
        let (Some(app), Some(row)) = (appw.upgrade(), rw.upgrade()) else { return false };
        // Dropping on the lower half places the workspace after the target.
        let after = y > row.height() as f64 / 2.0;
        // The dragged workspace joins the target's group, or leaves its own
        // group when the target is not in one (Zen-style folders).
        let group = crate::wsmeta::meta(&target).group;
        if crate::wsmeta::meta(src).group != group {
            app.wsmeta_edit(&[src.to_string()], move |m| m.group = group.clone());
        }
        app.reorder_workspace(src, &target, after);
        true
    });
    row.add_controller(drop);

    // Double-click renames; right-click opens the row menu.
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let appw = Rc::downgrade(app);
    let ww = Rc::downgrade(win);
    let key = data.key.clone();
    let rw = row.downgrade();
    click.connect_pressed(move |g, n, x, y| {
        let (Some(app), Some(win), Some(row)) = (appw.upgrade(), ww.upgrade(), rw.upgrade()) else { return };
        if g.current_button() == 3 {
            show_row_menu(&app, &win, &row, &key, x, y);
        } else if g.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
            // Ctrl+click picks rows for bulk actions (Mac Cmd+click).
            crate::wsmeta::toggle_marked(&key);
            g.set_state(gtk::EventSequenceState::Claimed);
            app.refresh_sidebars();
        } else if n == 2 {
            app.prompt_rename_workspace(&win, &key);
        }
    });
    row.add_controller(click);
    row
}

fn show_row_menu(app: &Rc<App>, win: &Rc<Win>, row: &gtk::ListBoxRow, key: &str, x: f64, y: f64) {
    let menu = gio::Menu::new();
    let group = gio::SimpleActionGroup::new();
    let items: Vec<(&str, &str)> = vec![
        ("Rename Workspace…", "rename"),
        ("Move Up", "up"),
        ("Move Down", "down"),
        ("Move to Top", "top"),
        ("Copy Workspace ID", "copy-id"),
        ("Close Other Workspaces", "close-others"),
        ("Close Workspaces Above", "close-above"),
        ("Close Workspaces Below", "close-below"),
        ("Close Workspace", "close"),
    ];
    let first = gio::Menu::new();
    for (label, name) in &items {
        first.append(Some(&crate::i18n::tr(label)), Some(&format!("row.{name}")));
        let a = gio::SimpleAction::new(name, None);
        let appw = Rc::downgrade(app);
        let ww = Rc::downgrade(win);
        let key = key.to_string();
        let name = name.to_string();
        a.connect_activate(move |_, _| {
            let (Some(app), Some(win)) = (appw.upgrade(), ww.upgrade()) else { return };
            app.row_action(&win, &key, &name);
        });
        group.add_action(&a);
    }
    menu.append_section(None, &first);
    for sec in crate::wsmeta::row_menu_sections(app, win, key) {
        menu.append_section(None, &sec);
    }
    for name in crate::wsmeta::row_menu_actions(app, win, key) {
        let a = gio::SimpleAction::new(&name, None);
        let appw = Rc::downgrade(app);
        let ww = Rc::downgrade(win);
        let key = key.to_string();
        a.connect_activate(move |_, _| {
            let (Some(app), Some(win)) = (appw.upgrade(), ww.upgrade()) else { return };
            app.wsmeta_action(&win, &key, &name);
        });
        group.add_action(&a);
    }
    row.insert_action_group("row", Some(&group));
    let pop = gtk::PopoverMenu::from_model(Some(&menu));
    pop.set_parent(row);
    pop.set_has_arrow(false);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
}

/// A group header row: name, count, click to collapse (Mac workspace groups).
pub fn build_group_header(app: &Rc<App>, name: &str, count: usize, collapsed: bool) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(true);
    row.add_css_class("cmux-group-header");
    row.set_widget_name(&format!("group:{name}"));
    row.add_css_class(if collapsed { "cmux-group-collapsed" } else { "cmux-group-open" });
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    b.set_margin_start(10);
    b.set_margin_end(10);
    b.set_margin_top(8);
    b.set_margin_bottom(8);
    let arrow = gtk::Image::from_icon_name(if collapsed { "pan-end-symbolic" } else { "pan-down-symbolic" });
    b.append(&arrow);
    let l = gtk::Label::new(Some(name));
    l.add_css_class("heading");
    l.set_xalign(0.0);
    l.set_hexpand(true);
    b.append(&l);
    let c = gtk::Label::new(Some(&count.to_string()));
    c.add_css_class("dim-label");
    c.add_css_class("caption");
    b.append(&c);
    row.set_child(Some(&b));
    let click = gtk::GestureClick::new();
    let appw = Rc::downgrade(app);
    let group = name.to_string();
    let toggle_name = group.clone();
    click.connect_released(move |_, _, _, _| {
        if let Some(app) = appw.upgrade() {
            app.toggle_group(&toggle_name);
        }
    });
    row.add_controller(click);

    // Drop a workspace on the header to put it in this folder.
    let drop = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    let appw = Rc::downgrade(app);
    let rw = row.downgrade();
    drop.connect_drop(move |_, value, _, y| {
        let Ok(s) = value.get::<String>() else { return false };
        let Some(app) = appw.upgrade() else { return false };
        if let Some(src_group) = s.strip_prefix("cmux-grp:") {
            // A folder dropped on another folder's header: lower half = after.
            let after = rw.upgrade().is_some_and(|r| y > r.height() as f64 / 2.0);
            app.move_group(src_group, &group, after);
            return true;
        }
        let Some(src) = s.strip_prefix("cmux-ws:") else { return false };
        let g = group.clone();
        app.wsmeta_edit(&[src.to_string()], move |m| m.group = Some(g.clone()));
        true
    });
    let rw = row.downgrade();
    drop.connect_enter(move |_, _, _| {
        if let Some(r) = rw.upgrade() {
            r.add_css_class("cmux-group-drop");
        }
        gdk::DragAction::MOVE
    });
    let rw = row.downgrade();
    drop.connect_leave(move |_| {
        if let Some(r) = rw.upgrade() {
            r.remove_css_class("cmux-group-drop");
        }
    });
    row.add_controller(drop);

    // Drag the header to rearrange folders.
    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::MOVE);
    let g = name.to_string();
    drag.connect_prepare(move |_, _, _| Some(gdk::ContentProvider::for_value(&format!("cmux-grp:{g}").to_value())));
    let rw = row.downgrade();
    drag.connect_drag_begin(move |src, _| {
        if let Some(r) = rw.upgrade() {
            src.set_icon(Some(&gtk::WidgetPaintable::new(Some(&r))), 0, 0);
        }
    });
    row.add_controller(drag);
    row
}
