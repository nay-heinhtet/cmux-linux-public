//! Tray icon (Mac `MenuBarExtraController`) as a StatusNotifierItem, which
//! KDE Plasma and most Linux trays show. Click shows the cmux window; the
//! title and status carry the unread alert count (NeedsAttention when
//! something waits). Right click opens the notifications list in the window.
//! Off with `notifications.showInMenuBar = false`.

use crate::app::App;
use gtk::gio;
use gtk::glib::{self, prelude::ToVariant};
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const XML: &str = r#"<node><interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/>
<property name="IconName" type="s" access="read"/><property name="ItemIsMenu" type="b" access="read"/>
<property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
<signal name="NewTitle"/><signal name="NewStatus"><arg type="s"/></signal><signal name="NewToolTip"/>
</interface></node>"#;

thread_local! {
    static UNREAD: Cell<usize> = const { Cell::new(0) };
    static CONN: RefCell<Option<gio::DBusConnection>> = const { RefCell::new(None) };
}

pub fn title(n: usize) -> String {
    if n == 0 { "cmux".into() } else { format!("cmux — {n} unread") }
}

impl App {
    pub fn start_tray(self: &Rc<Self>) {
        if !self.cfg().bool("notifications.showInMenuBar") || std::env::var_os("CMUX_LINUX_NO_TRAY").is_some() {
            return;
        }
        let Ok(conn) = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) else { return };
        let Ok(node) = gio::DBusNodeInfo::for_xml(XML) else { return };
        let Some(iface) = node.lookup_interface("org.kde.StatusNotifierItem") else { return };
        let (a1, a2) = (Rc::downgrade(self), Rc::downgrade(self));
        let reg = conn
            .register_object("/StatusNotifierItem", &iface)
            .method_call(move |_, _, _, _, method, _, inv| {
                if let Some(app) = a1.upgrade() {
                    let w = app.windows.borrow().first().cloned();
                    if let Some(w) = w {
                        w.window.set_visible(true);
                        w.window.present();
                        if method == "ContextMenu" || method == "SecondaryActivate" {
                            app.run_action(&w, "showNotifications", 1);
                        }
                    }
                    eprintln!("cmux-linux: tray {method}");
                }
                inv.return_value(None);
            })
            .property(move |_, _, _, _, prop| {
                let n = UNREAD.with(|u| u.get());
                let _ = &a2;
                match prop {
                    "Category" => "ApplicationStatus".to_variant(),
                    "Id" => "cmux".to_variant(),
                    "Title" => title(n).to_variant(),
                    // Never "NeedsAttention": panels blink or bounce the icon for it, and the
                    // unread count (shown in the title) can stay above zero for days.
                    "Status" => "Active".to_variant(),
                    "IconName" => "com.cmuxterm.CmuxLinux".to_variant(),
                    "ItemIsMenu" => false.to_variant(),
                    "ToolTip" => ("com.cmuxterm.CmuxLinux", Vec::<(i32, i32, Vec<u8>)>::new(), title(n), String::new()).to_variant(),
                    _ => "".to_variant(),
                }
            })
            .build();
        if reg.is_err() {
            return;
        }
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        let c2 = conn.clone();
        gio::bus_own_name_on_connection(&conn, &name, gio::BusNameOwnerFlags::NONE, move |_, n| {
            let r = c2.call_sync(
                Some("org.kde.StatusNotifierWatcher"),
                "/StatusNotifierWatcher",
                "org.kde.StatusNotifierWatcher",
                "RegisterStatusNotifierItem",
                Some(&(n,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                None::<&gio::Cancellable>,
            );
            eprintln!("cmux-linux: tray registered as {n}: {}", if r.is_ok() { "ok" } else { "no tray host" });
        }, |_, _| {});
        CONN.with(|c| *c.borrow_mut() = Some(conn));
        // Follow the unread count.
        let this = Rc::downgrade(self);
        glib::timeout_add_seconds_local(2, move || {
            let Some(app) = this.upgrade() else { return glib::ControlFlow::Break };
            let n = app.unread_count();
            if UNREAD.with(|u| u.replace(n)) != n {
                CONN.with(|c| {
                    if let Some(c) = c.borrow().as_ref() {
                        let _ = c.emit_signal(None, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "NewTitle", None);
                        let _ = c.emit_signal(None, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "NewToolTip", None);
                        let st = "Active";
                        let _ = c.emit_signal(None, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "NewStatus", Some(&(st,).to_variant()));
                    }
                });
            }
            glib::ControlFlow::Continue
        });
    }
}
