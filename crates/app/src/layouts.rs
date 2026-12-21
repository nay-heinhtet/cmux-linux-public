//! Saved layout templates (Mac `saveLayoutTemplate`,
//! `AppDelegate+SavedLayoutMenu`): the current workspace's splits, tabs,
//! folders and URLs under a name, re-applied as a new workspace. Kept in the
//! shared `layout-templates` projection.

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::restore::{SavedLayout, SavedTab};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::rc::Rc;

const SUBJECT: &str = "layout-templates";

impl App {
    pub fn layout_templates(&self) -> (u64, BTreeMap<String, SavedLayout>) {
        let cur = self.server.call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT})).ok();
        let rev = cur.as_ref().and_then(|c| c.get("projection_revision")).and_then(Value::as_u64).unwrap_or(0);
        let map = cur.as_ref().and_then(|c| c.get("projection")).and_then(|p| serde_json::from_value(p.clone()).ok()).unwrap_or_default();
        (rev, map)
    }

    fn templates_update(&self, f: impl Fn(&mut BTreeMap<String, SavedLayout>)) -> Result<(), String> {
        for attempt in 0..5 {
            let (rev, mut map) = self.layout_templates();
            f(&mut map);
            let mut req = json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT, "schema_version": 1,
                "projection": map, "origin": "cmux-linux", "mutation_id": format!("layouts-{}-{rev}-{attempt}", std::process::id())});
            if rev > 0 {
                req["expected_projection_revision"] = json!(rev);
            }
            if self.server.call("put-frontend-projection", req).is_ok() {
                return Ok(());
            }
        }
        Err("could not save the layout templates".into())
    }

    /// The current workspace's layout without terminal ids or scrollback.
    pub fn capture_template(&self, win: &Win) -> Option<SavedLayout> {
        let key = win.selected.borrow().clone()?;
        let tree = self.tree.borrow().clone();
        let screen = tree.workspace(&key)?.main_screen()?.clone();
        SavedLayout::capture(&screen, |pane, i| {
            let t = &pane.tabs[i];
            SavedTab { kind: t.kind.clone(), cwd: (!t.is_browser()).then(|| self.surface_cwd(t.surface)).flatten(), url: t.url.clone(), name: t.name.clone(), terminal: None }
        })
    }

    pub fn save_layout_template(self: &Rc<Self>, win: &Rc<Win>, name: &str) {
        let Some(l) = self.capture_template(win) else { return };
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        match self.templates_update(|m| {
            m.insert(name.clone(), l.clone());
        }) {
            Ok(()) => win.toasts.add_toast(adw::Toast::new(&format!("{} “{name}”", tr("Saved layout")))),
            Err(e) => self.error(&e),
        }
    }

    /// A new workspace named after the template, built from it.
    pub fn apply_layout_template(self: &Rc<Self>, win: &Rc<Win>, name: &str) {
        let Some(l) = self.layout_templates().1.get(name).cloned() else { return };
        let created = self.server.call("create-workspace", json!({"origin": self.origin, "mutation_id": crate::app::new_id()}));
        let key = match created {
            Ok(v) => v.get("key").and_then(Value::as_str).unwrap_or_default().to_string(),
            Err(e) => return self.error(&format!("New workspace failed: {e}")),
        };
        let _ = self.server.call("rename-workspace", json!({"key": key, "name": name, "origin": self.origin, "mutation_id": crate::app::new_id()}));
        win.claims.borrow_mut().push(key.clone());
        self.refresh_now();
        if let Err(e) = self.rebuild_into(win, &key, &l) {
            self.error(&format!("Applying the layout failed: {e}"));
        }
        self.refresh_now();
        self.select_workspace(&win.id, &key);
    }

    /// Layout templates dialog: save the current layout, apply or delete one.
    pub fn show_layout_templates(self: &Rc<Self>, win: &Rc<Win>) {
        let d = adw::PreferencesDialog::new();
        d.set_title(&tr("Saved Layouts"));
        let page = adw::PreferencesPage::new();
        let save = adw::PreferencesGroup::new();
        let entry = adw::EntryRow::new();
        entry.set_title(&tr("Save Current Layout as…"));
        entry.set_show_apply_button(true);
        let (this, w, dd) = (self.clone(), win.clone(), d.clone());
        entry.connect_apply(move |e| {
            this.save_layout_template(&w, &e.text());
            dd.close();
        });
        save.add(&entry);
        page.add(&save);
        let group = adw::PreferencesGroup::new();
        group.set_title(&tr("Templates"));
        let (_, map) = self.layout_templates();
        if map.is_empty() {
            let r = adw::ActionRow::new();
            r.set_title(&tr("No saved layouts yet"));
            group.add(&r);
        }
        for (name, l) in map {
            let r = adw::ActionRow::new();
            r.set_title(&glib_escape(&name));
            r.set_subtitle(&format!("{} {}", l.panes.len(), tr("panes")));
            let apply = gtk::Button::with_label(&tr("Apply"));
            apply.set_valign(gtk::Align::Center);
            let (this, w, n, dd) = (self.clone(), win.clone(), name.clone(), d.clone());
            apply.connect_clicked(move |_| {
                dd.close();
                this.apply_layout_template(&w, &n);
            });
            let del = gtk::Button::from_icon_name("user-trash-symbolic");
            del.add_css_class("flat");
            del.set_valign(gtk::Align::Center);
            let (this, n, rr) = (self.clone(), name.clone(), r.clone());
            del.connect_clicked(move |_| {
                if this.templates_update(|m| {
                    m.remove(&n);
                })
                .is_ok()
                {
                    rr.set_visible(false);
                }
            });
            r.add_suffix(&apply);
            r.add_suffix(&del);
            group.add(&r);
        }
        page.add(&group);
        d.add(&page);
        d.present(Some(&win.window));
    }

    pub fn register_layouts(self: &Rc<Self>) {
        self.extra_actions.borrow_mut().insert("saveLayoutTemplate".into(), Rc::new(|app, win, _| app.show_layout_templates(win)));
    }
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}
