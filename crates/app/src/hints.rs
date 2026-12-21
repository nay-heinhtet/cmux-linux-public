//! Click by Hint (Mac `WindowHints`, Cmd+J): every clickable target in the
//! window gets a short label; typing it clicks or focuses that target.

use crate::app::App;
use crate::window::Win;
use cmux_linux_core::hints::{self, Pick};
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::rc::Rc;

pub struct HintState {
    pub win_id: String,
    pub labels: Vec<String>,
    pub targets: Vec<gtk::Widget>,
    pub badges: Vec<gtk::Label>,
    pub typed: String,
}

/// Whether a widget is something a person would click.
fn is_target(w: &gtk::Widget) -> bool {
    if !w.is_visible() || !w.is_mapped() || !w.is_sensitive() || w.width() < 4 || w.height() < 4 {
        return false;
    }
    w.is::<gtk::Button>()
        || w.is::<gtk::MenuButton>()
        || w.is::<gtk::ListBoxRow>()
        || w.is::<gtk::Entry>()
        || w.is::<gtk::SearchEntry>()
        || w.is::<gtk::Picture>()
        || w.is::<vte4::Terminal>()
        || w.has_css_class("cmux-tab")
}

fn collect(w: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
    if !w.is_visible() || !w.is_child_visible() {
        return;
    }
    if is_target(w) {
        out.push(w.clone());
        // A button's own children (icons, labels) are part of it, except a
        // tab, whose close button is a separate target.
        if !w.has_css_class("cmux-tab") {
            return;
        }
    }
    // Only the visible page of a stack.
    if let Some(stack) = w.downcast_ref::<gtk::Stack>() {
        if let Some(c) = stack.visible_child() {
            collect(&c, out);
        }
        return;
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        collect(&ch, out);
        c = ch.next_sibling();
    }
}

impl App {
    pub fn register_hints(self: &Rc<Self>) {
        self.extra_actions.borrow_mut().insert("showWindowHints".into(), Rc::new(|app, win, _| app.show_hints(win)));
    }

    pub fn show_hints(self: &Rc<Self>, win: &Rc<Win>) {
        self.cancel_hints();
        let Some(root) = win.overlay.child() else { return };
        let mut targets = Vec::new();
        collect(&root, &mut targets);
        // Skip targets outside the window (scrolled away).
        let (ww, wh) = (win.overlay.width() as f32, win.overlay.height() as f32);
        let mut placed: Vec<(gtk::Widget, f32, f32)> = Vec::new();
        for t in targets {
            if let Some(b) = t.compute_bounds(&win.overlay) {
                let (x, y) = (b.x(), b.y());
                if x >= -2.0 && y >= -2.0 && x < ww && y < wh {
                    placed.push((t, x.max(0.0), y.max(0.0)));
                }
            }
        }
        if placed.is_empty() {
            return;
        }
        let labels = hints::labels(placed.len());
        let mut badges = Vec::new();
        for ((_, x, y), l) in placed.iter().zip(&labels) {
            let badge = gtk::Label::new(Some(&l.to_uppercase()));
            badge.add_css_class("cmux-hint");
            win.hint_layer.put(&badge, *x as f64 + 2.0, *y as f64 + 2.0);
            badges.push(badge);
        }
        win.hint_layer.set_visible(true);
        *self.hints.borrow_mut() = Some(HintState {
            win_id: win.id.clone(),
            labels,
            targets: placed.into_iter().map(|(t, ..)| t).collect(),
            badges,
            typed: String::new(),
        });
    }

    pub fn cancel_hints(&self) {
        let Some(st) = self.hints.borrow_mut().take() else { return };
        if let Some(win) = self.win(&st.win_id) {
            for b in st.badges {
                win.hint_layer.remove(&b);
            }
            win.hint_layer.set_visible(false);
        }
    }

    /// Key handling while hints are shown. Returns true when consumed.
    pub fn hint_key(self: &Rc<Self>, win: &Rc<Win>, key: gdk::Key) -> bool {
        let active = self.hints.borrow().as_ref().is_some_and(|h| h.win_id == win.id);
        if !active {
            return false;
        }
        if key == gdk::Key::Escape {
            self.cancel_hints();
            return true;
        }
        let picked = {
            let mut st = self.hints.borrow_mut();
            let h = st.as_mut().unwrap();
            if key == gdk::Key::BackSpace {
                h.typed.pop();
            } else if let Some(c) = key.to_lower().to_unicode().filter(|c| c.is_ascii_alphabetic()) {
                h.typed.push(c);
            } else {
                return true;
            }
            match hints::pick(&h.labels, &h.typed) {
                Pick::Exact(i) => Some(h.targets[i].clone()),
                Pick::Narrow => {
                    for (b, l) in h.badges.iter().zip(&h.labels) {
                        b.set_visible(l.starts_with(&h.typed));
                    }
                    None
                }
                Pick::None => {
                    h.typed.pop();
                    None
                }
            }
        };
        if let Some(t) = picked {
            self.cancel_hints();
            self.activate_target(win, &t);
        }
        true
    }

    /// Clicks or focuses a hint target.
    fn activate_target(self: &Rc<Self>, win: &Rc<Win>, t: &gtk::Widget) {
        if let Some(mb) = t.downcast_ref::<gtk::MenuButton>() {
            mb.popup();
        } else if let Some(row) = t.downcast_ref::<gtk::ListBoxRow>() {
            if let Some(list) = row.parent().and_then(|p| p.downcast::<gtk::ListBox>().ok()) {
                list.select_row(Some(row));
            }
            row.activate();
        } else if t.has_css_class("cmux-tab") {
            // Tab boxes are named "tab:<pane>:<surface>".
            let name = t.widget_name();
            let parts: Vec<&str> = name.split(':').collect();
            if let (Some(p), Some(s)) = (parts.get(1).and_then(|x| x.parse().ok()), parts.get(2).and_then(|x| x.parse().ok())) {
                self.select_tab(&win.id, p, s);
            }
        } else if t.is::<gtk::Button>() {
            t.activate();
        } else {
            t.grab_focus();
        }
        let _ = glib::MainContext::default();
    }
}
