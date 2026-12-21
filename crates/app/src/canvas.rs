//! Canvas layout view (Mac `WorkspaceCanvasHostView`): the workspace's panes
//! float at free frames on a scrollable canvas. Drag a pane by its handle,
//! resize it from the corner grip. Frames are saved in the shared `canvas`
//! projection, so they survive restarts and `cmux canvas` can edit them.

use crate::app::App;
use crate::layout::{BuildCtx, WorkspaceView};
use cmux_linux_core::canvas::{CanvasState, Frame};
use cmux_linux_core::model::Screen;
use gtk::prelude::*;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

const SUBJECT: &str = "canvas";

impl App {
    pub fn sync_canvas(&self) {
        let v = self.server.call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT})).ok();
        let map: HashMap<String, CanvasState> = v
            .as_ref()
            .and_then(|v| v.get("projection"))
            .and_then(|p| serde_json::from_value(p.clone()).ok())
            .unwrap_or_default();
        *self.canvas.borrow_mut() = map;
    }

    pub fn canvas_state(&self, key: &str) -> Option<CanvasState> {
        self.canvas.borrow().get(key).cloned()
    }

    /// Changes one workspace's canvas state and saves it (compare-and-swap,
    /// merged over what other clients wrote).
    pub fn canvas_update(&self, key: &str, f: impl Fn(&mut CanvasState)) {
        for attempt in 0..5 {
            let cur = self.server.call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT})).ok();
            let rev = cur.as_ref().and_then(|c| c.get("projection_revision")).and_then(Value::as_u64).unwrap_or(0);
            let mut map: HashMap<String, CanvasState> =
                cur.as_ref().and_then(|c| c.get("projection")).and_then(|p| serde_json::from_value(p.clone()).ok()).unwrap_or_default();
            f(map.entry(key.to_string()).or_default());
            let mut req = json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": SUBJECT, "schema_version": 1,
                "projection": map, "origin": "cmux-linux", "mutation_id": format!("canvas-{}-{rev}-{attempt}", std::process::id())});
            if rev > 0 {
                req["expected_projection_revision"] = json!(rev);
            }
            if self.server.call("put-frontend-projection", req).is_ok() {
                *self.canvas.borrow_mut() = map;
                return;
            }
        }
        eprintln!("cmux-linux: could not save canvas layout for {key}");
    }

    pub fn toggle_canvas(self: &Rc<Self>, key: &str) {
        let on = !self.canvas_state(key).is_some_and(|s| s.canvas);
        self.canvas_update(key, |s| s.canvas = on);
        self.rerender();
    }

    pub fn canvas_align(self: &Rc<Self>, key: &str, cmd: &str) {
        self.canvas_update(key, |s| {
            let _ = s.align(cmd);
        });
        self.rerender();
    }

    pub fn register_canvas(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        let selected = |win: &Rc<crate::window::Win>| win.selected.borrow().clone();
        ex.insert(
            "toggleCanvasLayout".into(),
            Rc::new(move |app, win, _| {
                if let Some(k) = selected(win) {
                    app.toggle_canvas(&k)
                }
            }),
        );
        for (action, cmd) in [
            ("canvasTidy", "tidy"),
            ("canvasAlignLeft", "align-left"),
            ("canvasAlignRight", "align-right"),
            ("canvasAlignTop", "align-top"),
            ("canvasAlignBottom", "align-bottom"),
            ("canvasEqualizeWidths", "equalize-widths"),
            ("canvasEqualizeHeights", "equalize-heights"),
            ("canvasDistributeHorizontally", "distribute-horizontally"),
            ("canvasDistributeVertically", "distribute-vertically"),
        ] {
            ex.insert(
                action.into(),
                Rc::new(move |app, win, _| {
                    if let Some(k) = selected(win) {
                        app.canvas_align(&k, cmd)
                    }
                }),
            );
        }
        ex.insert(
            "canvasRevealFocusedPane".into(),
            Rc::new(move |app, win, _| {
                if let Some(k) = selected(win) {
                    let pane = win.focused_pane.borrow().get(&k).copied();
                    if let (Some(v), Some(p)) = (win.views.borrow().get(&k).cloned(), pane) {
                        reveal(&v, p);
                    }
                    let _ = app;
                }
            }),
        );
    }
}

/// Scrolls a pane into view.
pub fn reveal(view: &WorkspaceView, pane: u64) {
    let items = view.canvas_items.borrow();
    let (Some(w), Some(sw)) = (items.get(&pane), view.canvas_scroller.borrow().clone()) else { return };
    if let Some(fixed) = view.canvas_fixed.borrow().as_ref() {
        let (x, y) = fixed.child_position(w);
        sw.hadjustment().set_value(x - 24.0);
        sw.vadjustment().set_value(y - 24.0);
    }
}

/// Builds the canvas for a screen (Mac seeds frames from the split layout
/// the first time).
pub fn build(view: &Rc<WorkspaceView>, screen: &Screen, state: &CanvasState, ctx: &BuildCtx) -> gtk::Widget {
    let fixed = gtk::Fixed::new();
    fixed.add_css_class("canvas");
    let sw = gtk::ScrolledWindow::new();
    sw.set_child(Some(&fixed));
    sw.set_hexpand(true);
    sw.set_vexpand(true);
    let mut order: Vec<u64> = state.order.iter().copied().filter(|p| screen.panes.iter().any(|x| x.id == *p)).collect();
    for p in screen.pane_order() {
        if !order.contains(&p) {
            order.push(p);
        }
    }
    let mut items = HashMap::new();
    for pane in order {
        let f = state.frame(pane).unwrap_or(Frame { x: 24.0, y: 24.0, w: 640.0, h: 420.0 });
        let inner = crate::layout::pane_widget(view, pane, ctx);
        let item = gtk::Box::new(gtk::Orientation::Vertical, 0);
        item.add_css_class("canvas-pane");
        let handle = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        handle.add_css_class("canvas-handle");
        let title = screen.pane(pane).map(|p| p.tabs.get(p.active_tab).or(p.tabs.first()).map(|t| t.label()).unwrap_or_default()).unwrap_or_default();
        let grip = gtk::Label::new(Some("⠿"));
        let label = gtk::Label::new(Some(&title));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_xalign(0.0);
        handle.append(&grip);
        handle.append(&label);
        handle.set_cursor_from_name(Some("grab"));
        inner.set_vexpand(true);
        item.append(&handle);
        item.append(&inner);
        let corner = gtk::Label::new(Some("◢"));
        corner.add_css_class("canvas-resize");
        corner.set_halign(gtk::Align::End);
        corner.set_cursor_from_name(Some("se-resize"));
        item.append(&corner);
        item.set_size_request(f.w as i32, f.h as i32);
        fixed.put(&item, f.x, f.y);
        let key = view.key.clone();
        // Move by the handle.
        {
            let drag = gtk::GestureDrag::new();
            let start = Rc::new(Cell::new((0.0, 0.0)));
            let (fx, it) = (fixed.clone(), item.clone());
            let st = start.clone();
            drag.connect_drag_begin(move |_, _, _| {
                st.set(fx.child_position(&it));
                // Bring to front.
                fx.remove(&it);
                fx.put(&it, st.get().0, st.get().1);
            });
            let (fx, it, st) = (fixed.clone(), item.clone(), start.clone());
            drag.connect_drag_update(move |_, dx, dy| {
                let (x, y) = st.get();
                fx.move_(&it, (x + dx).max(0.0), (y + dy).max(0.0));
            });
            let (fx, it) = (fixed.clone(), item.clone());
            let app = Rc::downgrade(ctx.app);
            let key = key.clone();
            drag.connect_drag_end(move |_, _, _| {
                let (x, y) = fx.child_position(&it);
                let (w, h) = it.size_request();
                if let Some(app) = app.upgrade() {
                    app.canvas_update(&key, |s| s.set(pane, Frame { x, y, w: w as f64, h: h as f64 }));
                    grow(&fx, &app.canvas_state(&key).unwrap_or_default());
                }
            });
            handle.add_controller(drag);
        }
        // Resize from the corner.
        {
            let drag = gtk::GestureDrag::new();
            let start = Rc::new(Cell::new((0, 0)));
            let it = item.clone();
            let st = start.clone();
            drag.connect_drag_begin(move |_, _, _| st.set(it.size_request()));
            let (it, st) = (item.clone(), start.clone());
            drag.connect_drag_update(move |_, dx, dy| {
                let (w, h) = st.get();
                it.set_size_request(((w as f64 + dx) as i32).max(cmux_linux_core::canvas::MIN_W as i32), ((h as f64 + dy) as i32).max(cmux_linux_core::canvas::MIN_H as i32));
            });
            let (fx, it) = (fixed.clone(), item.clone());
            let app = Rc::downgrade(ctx.app);
            drag.connect_drag_end(move |_, _, _| {
                let (x, y) = fx.child_position(&it);
                let (w, h) = it.size_request();
                if let Some(app) = app.upgrade() {
                    app.canvas_update(&key, |s| s.set(pane, Frame { x, y, w: w as f64, h: h as f64 }));
                    grow(&fx, &app.canvas_state(&key).unwrap_or_default());
                }
            });
            corner.add_controller(drag);
        }
        items.insert(pane, item.upcast::<gtk::Widget>());
    }
    grow(&fixed, state);
    *view.canvas_items.borrow_mut() = items;
    *view.canvas_fixed.borrow_mut() = Some(fixed);
    *view.canvas_scroller.borrow_mut() = Some(sw.clone());
    sw.upcast()
}

fn grow(fixed: &gtk::Fixed, state: &CanvasState) {
    let (w, h) = state.extent();
    fixed.set_size_request(w as i32, h as i32);
}

/// Moves and resizes the floating panes to the saved frames (frames edited
/// elsewhere apply without a rebuild).
pub fn apply(view: &WorkspaceView, state: &CanvasState) {
    let Some(fixed) = view.canvas_fixed.borrow().clone() else { return };
    for (pane, w) in view.canvas_items.borrow().iter() {
        if let Some(f) = state.frame(*pane) {
            let (x, y) = fixed.child_position(w);
            if (x, y) != (f.x, f.y) {
                fixed.move_(w, f.x, f.y);
            }
            if w.size_request() != (f.w as i32, f.h as i32) {
                w.set_size_request(f.w as i32, f.h as i32);
            }
        }
    }
    grow(&fixed, state);
}

impl App {
    /// The canvas state to render for a workspace, if it is in canvas mode.
    /// New panes get frames (and are saved) here.
    pub fn canvas_for(&self, key: &str, screen: Option<&Screen>) -> Option<CanvasState> {
        let mut state = self.canvas_state(key).filter(|s| s.canvas)?;
        let screen = screen?;
        let panes: Vec<u64> = screen.panes.iter().map(|p| p.id).collect();
        if state.reconcile(screen.layout.as_ref(), &panes, (1400.0, 860.0)) {
            let fixed = state.clone();
            self.canvas_update(key, |s| *s = fixed.clone());
        }
        Some(state)
    }
}
