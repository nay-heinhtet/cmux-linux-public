//! Builds the split/pane/tab widgets for one workspace's screen.
//!
//! Terminal widgets are cached per window and reparented, so rebuilding the
//! split tree never restarts an attach client.

use crate::app::App;
use crate::terminal::TermView;
use cmux_linux_core::model::{Layout, Pane, Screen, SplitDir};
use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

pub struct PaneView {
    pub id: u64,
    pub frame: gtk::Box,
    pub tabbar: gtk::Box,
    pub stack: gtk::Stack,
    /// Surface ids in tab order, as last rendered.
    pub tabs: RefCell<Vec<u64>>,
    /// What the tab bar shows, as last rendered. The bar is rebuilt only
    /// when this changes, so a tab being dragged is never destroyed by an
    /// unrelated refresh (pressing a tab focuses its pane, which refreshes).
    pub tab_sig: RefCell<String>,
}

pub struct WorkspaceView {
    pub key: String,
    pub root: gtk::Box,
    pub signature: RefCell<String>,
    pub panes: RefCell<HashMap<u64, Rc<PaneView>>>,
    pub paneds: RefCell<HashMap<u64, (gtk::Paned, Rc<Cell<f64>>, Rc<Cell<bool>>)>>,
    /// Canvas mode: floating pane items, their container and scroller.
    pub canvas_items: RefCell<HashMap<u64, gtk::Widget>>,
    pub canvas_fixed: RefCell<Option<gtk::Fixed>>,
    pub canvas_scroller: RefCell<Option<gtk::ScrolledWindow>>,
}

impl WorkspaceView {
    pub fn new(key: &str) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        Rc::new(Self {
            key: key.into(),
            root,
            signature: RefCell::new(String::new()),
            panes: RefCell::new(HashMap::new()),
            paneds: RefCell::new(HashMap::new()),
            canvas_items: RefCell::new(HashMap::new()),
            canvas_fixed: RefCell::new(None),
            canvas_scroller: RefCell::new(None),
        })
    }
}

/// Context the builder needs from the window.
pub struct BuildCtx<'a> {
    pub app: &'a Rc<App>,
    pub win_id: &'a str,
    pub terms: &'a RefCell<HashMap<String, Rc<TermView>>>,
    /// pane id -> locally selected surface
    pub selected_tab: &'a RefCell<HashMap<u64, u64>>,
    pub focused_pane: Option<u64>,
    /// Set when the workspace is in canvas layout.
    pub canvas: Option<cmux_linux_core::canvas::CanvasState>,
}

pub fn update_workspace(view: &Rc<WorkspaceView>, screen: Option<&Screen>, ctx: &BuildCtx) {
    let Some(screen) = screen else {
        clear(view);
        view.root.append(&empty_view(ctx));
        *view.signature.borrow_mut() = "empty".into();
        return;
    };
    let sig = match &ctx.canvas {
        Some(_) => format!("canvas {:?}", { let mut p: Vec<u64> = screen.panes.iter().map(|p| p.id).collect(); p.sort(); p }),
        None => screen.layout_signature(),
    };
    if *view.signature.borrow() != sig {
        clear(view);
        let widget = match (&ctx.canvas, screen.zoomed_pane, &screen.layout) {
            (Some(state), ..) => crate::canvas::build(view, screen, state, ctx),
            (None, z, l) => match (z, l) {
            (Some(z), _) => pane_widget(view, z, ctx),
            (None, Some(l)) => build(view, l, ctx),
            (None, None) => empty_view(ctx),
            },
        };
        view.root.append(&widget);
        *view.signature.borrow_mut() = sig;
    }
    if let Some(state) = &ctx.canvas {
        crate::canvas::apply(view, state);
    }
    // Ratios change without a rebuild.
    if let Some(l) = &screen.layout {
        apply_ratios(view, l);
    }
    for pane in &screen.panes {
        let pv = view.panes.borrow().get(&pane.id).cloned();
        if let Some(pv) = pv {
            update_pane(&pv, pane, ctx);
        }
    }
}

/// A workspace with no terminals (after a reboot, or all tabs closed).
fn empty_view(ctx: &BuildCtx) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_vexpand(true);
    b.set_hexpand(true);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    let label = gtk::Label::new(Some("No terminals in this workspace"));
    label.add_css_class("dim-label");
    b.append(&label);
    let open = gtk::Button::with_label("Open Terminal (Ctrl+Shift+T)");
    open.add_css_class("pill");
    let (app, win) = (Rc::downgrade(ctx.app), ctx.win_id.to_string());
    open.connect_clicked(move |_| {
        if let Some(app) = app.upgrade()
            && let Some(w) = app.win(&win)
        {
            app.open_terminal_in_empty(&w);
        }
    });
    b.append(&open);
    b.upcast()
}

fn clear(view: &WorkspaceView) {
    // Detach cached terminals first so they survive the rebuild.
    for pv in view.panes.borrow().values() {
        while let Some(child) = pv.stack.first_child() {
            pv.stack.remove(&child);
        }
    }
    while let Some(child) = view.root.first_child() {
        view.root.remove(&child);
    }
    view.panes.borrow_mut().clear();
    view.paneds.borrow_mut().clear();
    view.canvas_items.borrow_mut().clear();
    view.canvas_fixed.borrow_mut().take();
    view.canvas_scroller.borrow_mut().take();
}

fn build(view: &Rc<WorkspaceView>, layout: &Layout, ctx: &BuildCtx) -> gtk::Widget {
    match layout {
        Layout::Leaf { pane } => pane_widget(view, *pane, ctx),
        Layout::Stack { expanded, .. } => pane_widget(view, *expanded, ctx),
        Layout::Split { a, b, dir, ratio, split } => {
            let orient = if *dir == SplitDir::Right { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical };
            let paned = gtk::Paned::new(orient);
            paned.set_wide_handle(false);
            paned.set_shrink_start_child(false);
            paned.set_shrink_end_child(false);
            paned.set_resize_start_child(true);
            paned.set_resize_end_child(true);
            paned.set_start_child(Some(&build(view, a, ctx)));
            paned.set_end_child(Some(&build(view, b, ctx)));
            let target = Rc::new(Cell::new(*ratio));
            let applying = Rc::new(Cell::new(false));
            let size_of = move |p: &gtk::Paned| {
                if p.orientation() == gtk::Orientation::Horizontal { p.width() } else { p.height() }
            };
            // Apply the server ratio once the paned knows its size.
            {
                let target = target.clone();
                let applying = applying.clone();
                paned.connect_notify_local(Some("max-position"), move |p, _| {
                    let size = size_of(p);
                    if size > 0 {
                        applying.set(true);
                        p.set_position((target.get() * size as f64) as i32);
                        applying.set(false);
                    }
                });
            }
            if let Some(split_id) = split {
                let split_id = *split_id;
                let app = Rc::downgrade(ctx.app);
                let (target2, applying2) = (target.clone(), applying.clone());
                let (target, applying) = (target.clone(), applying.clone());
                let pending: Rc<Cell<Option<glib::SourceId>>> = Rc::new(Cell::new(None));
                // Only a user drag of the divider writes the ratio. Allocation
                // changes after a rebuild also move the position, and sending
                // those would add bogus entries to the server's undo history.
                let dragging = Rc::new(Cell::new(false));
                let drag = gtk::GestureDrag::new();
                drag.set_propagation_phase(gtk::PropagationPhase::Capture);
                {
                    let d = dragging.clone();
                    drag.connect_drag_begin(move |_, _, _| d.set(true));
                    let d = dragging.clone();
                    drag.connect_drag_end(move |_, _, _| d.set(false));
                }
                paned.add_controller(drag);
                paned.connect_notify_local(Some("position"), move |p, _| {
                    if applying.get() || !dragging.get() {
                        return;
                    }
                    let size = size_of(p);
                    if size <= 0 {
                        return;
                    }
                    let ratio = (p.position() as f64 / size as f64).clamp(0.05, 0.95);
                    target.set(ratio);
                    if let Some(id) = pending.take() {
                        id.remove();
                    }
                    let app = app.clone();
                    let pending2 = pending.clone();
                    pending.set(Some(glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                        pending2.set(None);
                        if let Some(app) = app.upgrade() {
                            app.set_split_ratio(split_id, ratio);
                        }
                    })));
                });
                view.paneds.borrow_mut().insert(split_id, (paned.clone(), target2, applying2));
            }
            paned.upcast()
        }
    }
}

fn apply_ratios(view: &WorkspaceView, layout: &Layout) {
    if let Layout::Split { a, b, ratio, split, .. } = layout {
        if let Some(id) = split
            && let Some((paned, target, applying)) = view.paneds.borrow().get(id)
            && (target.get() - ratio).abs() > 0.01
        {
            target.set(*ratio);
            let size = if paned.orientation() == gtk::Orientation::Horizontal { paned.width() } else { paned.height() };
            if size > 0 {
                applying.set(true);
                paned.set_position((ratio * size as f64) as i32);
                applying.set(false);
            }
        }
        apply_ratios(view, a);
        apply_ratios(view, b);
    }
}

pub fn pane_widget(view: &Rc<WorkspaceView>, pane: u64, ctx: &BuildCtx) -> gtk::Widget {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("cmux-pane");
    frame.set_hexpand(true);
    frame.set_vexpand(true);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    bar.add_css_class("cmux-tabbar");
    let tabs_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let tabs_scroll = gtk::ScrolledWindow::new();
    tabs_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
    tabs_scroll.set_hexpand(true);
    tabs_scroll.set_child(Some(&tabs_box));
    bar.append(&tabs_scroll);
    let app = Rc::downgrade(ctx.app);
    let win = ctx.win_id.to_string();
    for (icon, tip, action) in [
        ("list-add-symbolic", "New Tab", "tab"),
        ("cmux-split-right-symbolic", "Split Right", "right"),
        ("cmux-split-down-symbolic", "Split Down", "down"),
    ] {
        let b = gtk::Button::from_icon_name(icon);
        b.set_tooltip_text(Some(tip));
        b.add_css_class("flat");
        b.add_css_class("cmux-tabbar-button");
        let app = app.clone();
        let win = win.clone();
        b.connect_clicked(move |_| {
            if let Some(app) = app.upgrade() {
                match action {
                    "tab" => app.new_tab(&win, pane),
                    d => app.split(&win, pane, d),
                }
            }
        });
        bar.append(&b);
    }
    let stack = gtk::Stack::new();
    // Focus / attention outlines are drawn on this body, not on the whole pane.
    stack.add_css_class("cmux-pane-body");
    stack.set_hexpand(true);
    stack.set_vexpand(true);
    // The pane body sits in an overlay so a drag can show where a dropped
    // pane will go (Mac `PaneDropZoneOverlay`).
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.append(&bar);
    body.append(&stack);
    let over = gtk::Overlay::new();
    over.set_child(Some(&body));
    over.set_hexpand(true);
    over.set_vexpand(true);
    // A full-size layer that paints the drop rectangle itself, so showing
    // or moving it is a redraw, never a relayout.
    let hint = gtk::DrawingArea::new();
    hint.add_css_class("cmux-drop-zone");
    hint.set_can_target(false);
    let rect: Rc<Cell<Option<(f64, f64, f64, f64)>>> = Rc::new(Cell::new(None));
    let r = rect.clone();
    hint.set_draw_func(move |a, cr, _, _| {
        let Some((x, y, w, h)) = r.get() else { return };
        let c = a.color();
        let rad = 8.0_f64.min(w / 2.0).min(h / 2.0);
        cr.new_sub_path();
        cr.arc(x + w - rad, y + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(x + w - rad, y + h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(x + rad, y + h - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(x + rad, y + rad, rad, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
        cr.close_path();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.25);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 1.0);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
    });
    over.add_overlay(&hint);
    frame.append(&over);
    install_pane_drop(&frame, &hint, rect, pane, ctx);
    if ctx.focused_pane == Some(pane) {
        frame.add_css_class("focused");
    }
    let pv = Rc::new(PaneView { id: pane, frame: frame.clone(), tabbar: tabs_box, stack, tabs: RefCell::new(Vec::new()), tab_sig: RefCell::new(String::new()) });
    view.panes.borrow_mut().insert(pane, pv);
    frame.upcast()
}

/// Takes a tab widget out of whichever pane holds it, in any window.
pub fn detach(w: &gtk::Widget) {
    match w.parent().and_downcast::<gtk::Stack>() {
        Some(stack) => stack.remove(w),
        None if w.parent().is_some() => w.unparent(),
        None => {}
    }
}

fn update_pane(pv: &Rc<PaneView>, pane: &Pane, ctx: &BuildCtx) {
    let surfaces: Vec<u64> = pane.tabs.iter().map(|t| t.surface).collect();
    // Local selection wins; fall back to the server default for new panes.
    let selected = {
        let mut sel = ctx.selected_tab.borrow_mut();
        let cur = sel.get(&pane.id).copied().filter(|s| surfaces.contains(s));
        let s = cur.or_else(|| pane.tabs.get(pane.active_tab).map(|t| t.surface)).or(surfaces.first().copied());
        if let Some(s) = s {
            sel.insert(pane.id, s);
        }
        s
    };
    // Tab buttons.
    let hide_close = crate::settings_ui::cfg().bool("app.hideTabCloseButton");
    let sig = format!(
        "{hide_close}|{}",
        pane.tabs.iter().map(|t| format!("{}:{}:{}:{}", t.surface, t.label(), Some(t.surface) == selected, ctx.app.tab_attention(t))).collect::<Vec<_>>().join("|")
    );
    let rebuild_bar = *pv.tab_sig.borrow() != sig;
    if rebuild_bar {
        *pv.tab_sig.borrow_mut() = sig;
        while let Some(c) = pv.tabbar.first_child() {
            pv.tabbar.remove(&c);
        }
    }
    for tab in pane.tabs.iter().filter(|_| rebuild_bar) {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        b.add_css_class("cmux-tab");
        b.set_widget_name(&format!("tab:{}:{}", pane.id, tab.surface));
        if Some(tab.surface) == selected {
            b.add_css_class("active");
        }
        if ctx.app.tab_attention(tab) {
            b.add_css_class("attention");
        }
        let label = gtk::Label::new(Some(&tab.label()));
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label.set_max_width_chars(24);
        label.set_tooltip_text(Some(&tab.label()));
        b.append(&label);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("flat");
        close.add_css_class("cmux-tab-close");
        close.set_visible(!hide_close);
        close.set_tooltip_text(Some("Close Tab"));
        let app = Rc::downgrade(ctx.app);
        let surface = tab.surface;
        close.connect_clicked(move |b| {
            if let Some(app) = app.upgrade() {
                let win = b.root().and_then(|r| app.windows.borrow().iter().find(|w| w.window.upcast_ref::<gtk::Root>() == &r).cloned());
                match win {
                    Some(w) => app.request_close_tab(&w, surface),
                    None => app.close_tab(surface),
                }
            }
        });
        b.append(&close);
        let click = gtk::GestureClick::new();
        let app = Rc::downgrade(ctx.app);
        let win = ctx.win_id.to_string();
        let pane_id = pane.id;
        click.connect_released(move |g, _, _, _| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let Some(app) = app.upgrade() {
                app.select_tab(&win, pane_id, surface);
            }
        });
        b.add_controller(click);
        let rclick = gtk::GestureClick::new();
        rclick.set_button(3);
        let (app, win, bw) = (Rc::downgrade(ctx.app), ctx.win_id.to_string(), b.downgrade());
        rclick.connect_pressed(move |g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            if let (Some(app), Some(b)) = (app.upgrade(), bw.upgrade())
                && let Some(w) = app.win(&win)
            {
                crate::tab_menu::show_tab_menu(&app, &w, b.upcast_ref(), surface, x, y);
            }
        });
        b.add_controller(rclick);
        install_tab_drag(&b, pane.id, surface);
        pv.tabbar.append(&b);
    }
    // Stack children: one per tab.
    let mut wanted: Vec<(u64, gtk::Widget)> = Vec::new();
    for tab in &pane.tabs {
        let w: gtk::Widget = if let Some(tid) = &tab.terminal_resource_id {
            let tv = {
                let mut terms = ctx.terms.borrow_mut();
                terms
                    .entry(tid.clone())
                    .or_insert_with(|| {
                        let tv = TermView::new(&ctx.app.server.session, tid, tab.surface);
                        ctx.app.apply_look(&tv);
                        ctx.app.install_ssh_drop(&tv);
                        let app = Rc::downgrade(ctx.app);
                        let win = ctx.win_id.to_string();
                        *tv.on_focus.borrow_mut() = Some(Box::new(move |surface| {
                            if let Some(app) = app.upgrade() {
                                app.surface_focused(&win, surface);
                            }
                        }));
                        tv
                    })
                    .clone()
            };
            tv.surface.set(tab.surface);
            if tab.dead {
                tv.show_closed();
            }
            tv.root.clone().upcast()
        } else {
            ctx.app.browser_widget(ctx.win_id, tab)
        };
        wanted.push((tab.surface, w));
    }
    let mut child = pv.stack.first_child();
    while let Some(c) = child {
        child = c.next_sibling();
        if !wanted.iter().any(|(_, w)| w == &c) {
            pv.stack.remove(&c);
        }
    }
    for (s, w) in &wanted {
        if w.parent().as_ref() != Some(pv.stack.upcast_ref()) {
            detach(w);
            pv.stack.add_named(w, Some(&s.to_string()));
        }
    }
    if let Some(s) = selected {
        pv.stack.set_visible_child_name(&s.to_string());
    }
    // Blue ring on the pane while any of its tabs needs attention.
    if pane.tabs.iter().any(|t| ctx.app.tab_attention(t)) {
        pv.frame.add_css_class("ring");
    } else {
        pv.frame.remove_css_class("ring");
    }
    *pv.tabs.borrow_mut() = surfaces;
}

/// A tab can be dragged onto any pane (Mac Bonsplit tab drag).
fn install_tab_drag(b: &gtk::Box, pane: u64, surface: u64) {
    let src = gtk::DragSource::new();
    src.set_actions(gtk::gdk::DragAction::MOVE);
    src.connect_prepare(move |_, _, _| {
        let v = glib::BoxedAnyObject::new(cmux_linux_core::panedrop::payload(pane, surface));
        Some(gtk::gdk::ContentProvider::for_value(&v.to_value()))
    });
    let bw = b.downgrade();
    src.connect_drag_begin(move |s, _| {
        if let Some(b) = bw.upgrade() {
            s.set_icon(Some(&gtk::WidgetPaintable::new(Some(&b))), 0, 0);
        }
    });
    b.add_controller(src);
}

/// Every pane takes tab drops in five zones and shows the half it will take.
fn install_pane_drop(frame: &gtk::Box, hint: &gtk::DrawingArea, rect: Rc<Cell<Option<(f64, f64, f64, f64)>>>, target: u64, ctx: &BuildCtx) {
    use cmux_linux_core::panedrop::{overlay, parse_payload, zone};
    let drop = gtk::DropTarget::new(glib::BoxedAnyObject::static_type(), gtk::gdk::DragAction::MOVE);
    let show = {
        let (fw, hw, rect) = (frame.downgrade(), hint.downgrade(), rect.clone());
        Rc::new(move |x: f64, y: f64| {
            let (Some(f), Some(h)) = (fw.upgrade(), hw.upgrade()) else { return };
            let (w, ht) = (f.width() as f64, f.height() as f64);
            let r = Some(overlay(zone(x, y, w, ht), w, ht));
            if rect.get() != r {
                rect.set(r);
                h.queue_draw();
            }
        })
    };
    let s1 = show.clone();
    drop.connect_enter(move |_, x, y| {
        s1(x, y);
        gtk::gdk::DragAction::MOVE
    });
    drop.connect_motion(move |_, x, y| {
        show(x, y);
        gtk::gdk::DragAction::MOVE
    });
    let hide = {
        let (hw, rect) = (hint.downgrade(), rect.clone());
        Rc::new(move || {
            rect.set(None);
            if let Some(h) = hw.upgrade() {
                h.queue_draw();
            }
        })
    };
    let h1 = hide.clone();
    drop.connect_leave(move |_| h1());
    let (app, win, fw) = (Rc::downgrade(ctx.app), ctx.win_id.to_string(), frame.downgrade());
    drop.connect_drop(move |_, value, x, y| {
        hide();
        let Some(payload) = value.get::<glib::BoxedAnyObject>().ok().and_then(|o| o.try_borrow::<String>().ok().map(|s| s.clone())) else { return false };
        let (Some((src, surface)), Some(app), Some(f)) = (parse_payload(&payload), app.upgrade(), fw.upgrade()) else { return false };
        let z = zone(x, y, f.width() as f64, f.height() as f64);
        // Run after the drag finishes; the drop rebuilds this widget.
        let win = win.clone();
        glib::idle_add_local_once(move || {
            if let Some(w) = app.win(&win) {
                app.drop_tab(&w, src, surface, target, z);
            }
        });
        true
    });
    frame.add_controller(drop);
}

pub fn focus_pane_widget(view: &WorkspaceView, pane: u64) {
    if let Some(pv) = view.panes.borrow().get(&pane)
        && let Some(child) = pv.stack.visible_child()
    {
        if let Ok(sw) = child.clone().downcast::<gtk::ScrolledWindow>()
            && let Some(inner) = sw.child()
        {
            inner.grab_focus();
            return;
        }
        child.grab_focus();
    }
}

pub fn set_focused_class(view: &WorkspaceView, pane: Option<u64>) {
    for (id, pv) in view.panes.borrow().iter() {
        if Some(*id) == pane {
            pv.frame.add_css_class("focused");
        } else {
            pv.frame.remove_css_class("focused");
        }
    }
}

#[allow(dead_code)]
pub type WeakApp = Weak<App>;
