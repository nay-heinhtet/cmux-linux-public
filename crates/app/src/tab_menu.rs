//! Tab right-click menu and moving a tab to another pane (Mac
//! `moveSurfaceToPane*`, `moveSurfaceToPreviousPane/NextPane`,
//! `moveSurfaceToNewWorkspace`).

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use cmux_linux_core::panedrop::{self, Plan, Zone};
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::rc::Rc;

impl App {
    /// `to`: "previous", "next", "left", "right", "up", "down" or "workspace".
    pub fn move_surface_to(self: &Rc<Self>, win: &Rc<Win>, surface: u64, to: &str) {
        let Some(pane) = self.tree.borrow().locate_surface(surface).map(|(_, _, p, _)| p.id) else { return };
        if to == "workspace" {
            let before: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
            if let Err(e) = self.server.call("move-tab-to-workspace", json!({"surface": surface})) {
                return self.error(&format!("Move failed: {e}"));
            }
            self.refresh_now();
            let new = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).find(|k| !before.contains(k));
            if let Some(k) = new {
                win.claims.borrow_mut().push(k.clone());
                self.refresh_now();
                self.select_workspace(&win.id, &k);
            }
            return;
        }
        let target = match to {
            "previous" | "next" => {
                let order: Vec<u64> = {
                    let key = win.selected.borrow().clone().unwrap_or_default();
                    self.tree.borrow().workspace(&key).and_then(|w| w.main_screen()).map(|s| s.pane_order()).unwrap_or_default()
                };
                let i = order.iter().position(|p| *p == pane);
                i.and_then(|i| {
                    let n = order.len();
                    (n > 1).then(|| order[if to == "next" { (i + 1) % n } else { (i + n - 1) % n }])
                })
            }
            dir => self.server.call("pane-neighbor", json!({"pane": pane, "dir": dir})).ok().and_then(|v| v.get("pane").and_then(Value::as_u64)),
        };
        let Some(dest) = target.filter(|d| *d != pane) else { return };
        let end = self.tree.borrow().locate_pane(dest).map(|(_, _, p)| p.tabs.len()).unwrap_or(0);
        if let Err(e) = self.server.call("move-tab", json!({"surface": surface, "pane": dest, "index": end})) {
            return self.error(&format!("Move failed: {e}"));
        }
        self.refresh_now();
        self.focus_surface(win, surface);
    }

    /// A tab dropped on a pane (Mac `performPortalSurfaceDrop`). Every
    /// change goes through the server, so it is in the layout journal
    /// (survives a restart) and in the undo history.
    pub fn drop_tab(self: &Rc<Self>, win: &Rc<Win>, src: u64, surface: u64, target: u64, zone: Zone) {
        let src_tabs: Vec<u64> = self.tree.borrow().locate_pane(src).map(|(_, _, p)| p.tabs.iter().map(|t| t.surface).collect()).unwrap_or_default();
        let plan = panedrop::plan(src, src_tabs.len(), surface, target, zone);
        eprintln!("cmux-linux: drop {plan:?}");
        // The same steps as `cmux-tui pane move` (split, move-tab, close the
        // placeholder), on the app's own server connection and pane ids.
        let (moving, target, split): (Vec<u64>, u64, Option<&str>) = match plan {
            Plan::Nothing => return,
            Plan::MovePane { target, split, .. } => (src_tabs, target, split),
            Plan::TabIntoPane { surface, target } => (vec![surface], target, None),
            Plan::TabSplit { surface, target, split, .. } => (vec![surface], target, Some(split)),
        };
        let r = (|| {
            let (dest, placeholder, mut index) = match split {
                Some(dir) => {
                    let v = self.server.call("split", json!({"pane": target, "dir": dir}))?;
                    let ph = v.get("surface").and_then(Value::as_u64).ok_or("split returned no surface")?;
                    self.refresh_now();
                    let pane = self.tree.borrow().locate_surface(ph).map(|(_, _, p, _)| p.id).ok_or("new pane not found")?;
                    (pane, Some(ph), 0)
                }
                None => {
                    let end = self.tree.borrow().locate_pane(target).map(|(_, _, p)| p.tabs.len()).unwrap_or(0);
                    (target, None, end)
                }
            };
            for s in &moving {
                self.server.call("move-tab", json!({"surface": s, "pane": dest, "index": index}))?;
                index += 1;
            }
            if let Some(ph) = placeholder {
                // The placeholder's shell ends too, or it lingers unseen.
                self.close_surface_and_terminal(ph);
            }
            Ok::<(), String>(())
        })();
        if let Err(e) = r {
            return self.error(&format!("Move failed: {e}"));
        }
        self.refresh_now();
        self.focus_surface(win, surface);
    }

    pub fn register_tab_moves(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        for (name, to) in [
            ("moveSurfaceToPreviousPane", "previous"),
            ("moveSurfaceToNextPane", "next"),
            ("moveSurfaceToPaneLeft", "left"),
            ("moveSurfaceToPaneRight", "right"),
            ("moveSurfaceToPaneUp", "up"),
            ("moveSurfaceToPaneDown", "down"),
            ("moveSurfaceToNewWorkspace", "workspace"),
        ] {
            ex.insert(name.into(), Rc::new(move |app, win, _| {
                if let Some(s) = app.current_surface(win) {
                    app.move_surface_to(win, s, to);
                }
            }));
        }
    }
}

/// The menu shown on a tab's right click.
pub fn show_tab_menu(app: &Rc<App>, win: &Rc<Win>, anchor: &gtk::Widget, surface: u64, x: f64, y: f64) {
    let menu = gio::Menu::new();
    let group = gio::SimpleActionGroup::new();
    let add = |m: &gio::Menu, label: &str, name: &str, f: Box<dyn Fn(&Rc<App>, &Rc<Win>)>| {
        m.append(Some(&tr(label)), Some(&format!("tab.{name}")));
        let a = gio::SimpleAction::new(name, None);
        let (aw, ww) = (Rc::downgrade(app), Rc::downgrade(win));
        a.connect_activate(move |_, _| {
            if let (Some(a), Some(w)) = (aw.upgrade(), ww.upgrade()) {
                f(&a, &w);
            }
        });
        group.add_action(&a);
    };
    let first = gio::Menu::new();
    add(&first, "Rename Tab…", "rename", Box::new(move |a, w| {
        a.focus_surface(w, surface);
        a.run_action(w, "renameTab", 1);
    }));
    menu.append_section(None, &first);
    let mv = gio::Menu::new();
    for (label, name, to) in [
        ("Previous Pane", "prev", "previous"),
        ("Next Pane", "next", "next"),
        ("Pane Left", "left", "left"),
        ("Pane Right", "right", "right"),
        ("Pane Above", "up", "up"),
        ("Pane Below", "down", "down"),
        ("New Workspace", "ws", "workspace"),
    ] {
        add(&mv, label, &format!("move-{name}"), Box::new(move |a, w| a.move_surface_to(w, surface, to)));
    }
    menu.append_submenu(Some(&tr("Move Tab to")), &mv);
    let last = gio::Menu::new();
    add(&last, "Close Other Tabs in Pane", "close-others", Box::new(move |a, w| {
        a.focus_surface(w, surface);
        a.run_action(w, "closeOtherTabsInPane", 1);
    }));
    add(&last, "Close Tab", "close", Box::new(move |a, w| a.request_close_tab(w, surface)));
    menu.append_section(None, &last);
    anchor.insert_action_group("tab", Some(&group));
    let pop = gtk::PopoverMenu::from_model(Some(&menu));
    pop.set_parent(anchor);
    pop.set_has_arrow(false);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
}
