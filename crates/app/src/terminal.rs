//! One VTE widget per server terminal, running `cmux-tui attach --terminal`.
//! The server owns the PTY; VTE only renders the attach client's output.

use gtk::glib;
use gtk::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use vte4::prelude::*;

pub struct TermView {
    pub terminal_resource_id: String,
    pub vte: vte4::Terminal,
    /// The outer widget placed in the pane stack.
    pub root: gtk::ScrolledWindow,
    pub surface: Cell<u64>,
    pub alive: Cell<bool>,
    /// Set when the app wants this attach to end (tab closed, window gone).
    pub retired: Cell<bool>,
    reattaching: Cell<bool>,
    pub started: Cell<bool>,
    /// Pid of the attach client, for hanging it up on retire.
    pub child: Cell<Option<i32>>,
    pub on_focus: RefCell<Option<Box<dyn Fn(u64)>>>,
    session: String,
}

impl TermView {
    pub fn new(session: &str, terminal_resource_id: &str, surface: u64) -> Rc<Self> {
        let vte = vte4::Terminal::new();
        vte.set_hexpand(true);
        vte.set_vexpand(true);
        // History lives in the server; the attach client scrolls it (the
        // wheel is forwarded below), so VTE keeps no scrollback of its own.
        vte.set_scrollback_lines(0);
        vte.set_scroll_on_output(false);
        vte.set_scroll_on_keystroke(true);
        vte.set_mouse_autohide(true);
        vte.set_allow_hyperlink(true);
        vte.set_enable_fallback_scrolling(true);
        let root = gtk::ScrolledWindow::new();
        root.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
        root.set_child(Some(&vte));
        root.add_css_class("cmux-terminal");
        let tv = Rc::new(Self {
            terminal_resource_id: terminal_resource_id.into(),
            vte,
            root,
            surface: Cell::new(surface),
            alive: Cell::new(false),
            retired: Cell::new(false),
            reattaching: Cell::new(false),
            started: Cell::new(false),
            child: Cell::new(None),
            on_focus: RefCell::new(None),
            session: session.into(),
        });
        install_terminal_input(&tv);
        // Settings > Terminal > Copy on select (Mac `terminal.copyOnSelect`).
        tv.vte.connect_selection_changed(|v| {
            if COPY_ON_SELECT.with(|c| c.get()) && v.has_selection() {
                v.copy_clipboard_format(vte4::Format::Text);
            }
        });
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(&tv);
        focus.connect_enter(move |_| {
            if let Some(tv) = weak.upgrade()
                && let Some(cb) = tv.on_focus.borrow().as_ref()
            {
                cb(tv.surface.get());
            }
        });
        tv.vte.add_controller(focus);
        let weak = Rc::downgrade(&tv);
        tv.vte.connect_child_exited(move |_, _status| {
            let Some(tv) = weak.upgrade() else { return };
            tv.alive.set(false);
            if tv.retired.get() {
                return;
            }
            if tv.reattaching.replace(false) {
                tv.spawn();
                return;
            }
            // The attach client ended but the server terminal may still be
            // live (server restart, socket hiccup). Retry shortly; the app
            // retires the view if the terminal is gone from the tree.
            let weak = Rc::downgrade(&tv);
            glib::timeout_add_local_once(std::time::Duration::from_millis(800), move || {
                if let Some(tv) = weak.upgrade()
                    && !tv.retired.get()
                    && !tv.alive.get()
                {
                    tv.spawn();
                }
            });
        });
        // Start the attach client only once the widget is on screen and the
        // main loop is idle: attach probes the host colors (OSC 10/11) with a
        // 150 ms deadline, and a late VTE reply would leak into the shell.
        let weak = Rc::downgrade(&tv);
        tv.vte.connect_map(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(tv) = weak.upgrade()
                    && !tv.started.replace(true)
                    && !tv.retired.get()
                {
                    tv.spawn();
                }
            });
        });
        tv
    }

    pub fn spawn(self: &Rc<Self>) {
        let bin = crate::server::cmux_tui_bin();
        let me = crate::self_exe();
        // The guard ends the attach client when this terminal goes away.
        let argv = [me.as_str(), "--attach-guard", "--", bin.as_str(), "attach", "--session", &self.session, "--terminal", &self.terminal_resource_id];
        let env: Vec<String> = std::env::vars()
            .filter(|(k, _)| !k.starts_with("CMUX_TUI_") && k != "TERM")
            .map(|(k, v)| format!("{k}={v}"))
            .chain([
                "TERM=xterm-256color".to_string(),
                "COLORTERM=truecolor".to_string(),
                format!("CMUX_LINUX_HOST_COLORS={}", crate::terminal::host_colors()),
            ])
            .collect();
        let env_refs: Vec<&str> = env.iter().map(String::as_str).collect();
        self.alive.set(true);
        let weak = Rc::downgrade(self);
        self.vte.spawn_async(
            vte4::PtyFlags::DEFAULT,
            None,
            &argv,
            &env_refs,
            glib::SpawnFlags::SEARCH_PATH,
            || {},
            -1,
            None::<&gtk::gio::Cancellable>,
            move |res| {
                let Some(tv) = weak.upgrade() else { return };
                match res {
                    Ok(pid) => {
                        tv.child.set(Some(pid.0));
                        // Retired while spawning: hang up right away.
                        if tv.retired.get() {
                            tv.retire();
                        }
                    }
                    Err(e) => {
                        tv.alive.set(false);
                        tv.vte.feed(format!("\r\ncmux-linux: cannot start attach: {e}\r\n").as_bytes());
                    }
                }
            },
        );
    }

    /// Stops the attach client. The server terminal keeps running.
    /// (VTE crashes in `set_pty(None)`, so the client is signalled instead.)
    pub fn retire(&self) {
        self.retired.set(true);
        if let Some(pid) = self.child.take() {
            unsafe {
                libc::kill(pid, libc::SIGHUP);
            }
        }
    }

    /// Restarts the attach client. A fresh attach takes the terminal's size
    /// under the `latest` policy, so the grid becomes this view's.
    pub fn reattach(&self) {
        if self.retired.get() || !self.alive.get() {
            return;
        }
        if let Some(pid) = self.child.take() {
            self.reattaching.set(true);
            unsafe {
                libc::kill(pid, libc::SIGHUP);
            }
        }
    }

    pub fn show_closed(&self) {
        self.retire();
        self.vte.feed(b"\r\n\x1b[2m[terminal closed]\x1b[0m\r\n");
    }
}

/// URLs that Ctrl+click opens (VTE also handles OSC 8 hyperlinks).
const URL_REGEX: &str = r"(?:https?|file|ftp)://[\w\-.~:/?#\[\]@!$&'()*+,;=%]+[\w/#=&]";

/// Sends wheel notches to the attach client as SGR mouse events. The attach
/// client draws on the alternate screen and only captures the mouse when the
/// inner program does, so without this VTE would turn the wheel into arrow
/// keys (shell history) instead of scrolling the terminal's history.
pub fn send_wheel(vte: &vte4::Terminal, up: bool, notches: u32, x: f64, y: f64) {
    let cw = vte.char_width().max(1) as f64;
    let ch = vte.char_height().max(1) as f64;
    let col = (x / cw).floor().max(0.0) as i64 + 1;
    let row = (y / ch).floor().max(0.0) as i64 + 1;
    let code = if up { 64 } else { 65 };
    let seq = format!("\x1b[<{code};{col};{row}M");
    // The attach client takes one wheel event per read, so pace them.
    vte.feed_child(seq.as_bytes());
    if notches > 1 {
        let v = vte.downgrade();
        let left = std::rc::Rc::new(Cell::new(notches - 1));
        glib::timeout_add_local(std::time::Duration::from_millis(15), move || {
            let Some(vte) = v.upgrade() else { return glib::ControlFlow::Break };
            vte.feed_child(seq.as_bytes());
            left.set(left.get() - 1);
            if left.get() == 0 { glib::ControlFlow::Break } else { glib::ControlFlow::Continue }
        });
    }
}

fn install_terminal_input(tv: &Rc<TermView>) {
    let pos = Rc::new(Cell::new((1.0f64, 1.0f64)));
    let motion = gtk::EventControllerMotion::new();
    let p = pos.clone();
    motion.connect_motion(move |_, x, y| p.set((x, y)));
    tv.vte.add_controller(motion);
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    let vte = tv.vte.downgrade();
    let acc = Rc::new(Cell::new(0.0f64));
    scroll.connect_scroll(move |c, _dx, dy| {
        let Some(vte) = vte.upgrade() else { return glib::Propagation::Proceed };
        // Touchpads report fractions; send a notch per whole unit.
        let step = if c.unit() == gtk::gdk::ScrollUnit::Wheel { dy } else { dy / 8.0 };
        let total = acc.get() + step;
        let notches = total.trunc();
        acc.set(total - notches);
        if notches != 0.0 {
            let (x, y) = pos.get();
            send_wheel(&vte, notches < 0.0, notches.abs() as u32, x, y);
        }
        glib::Propagation::Stop
    });
    tv.vte.add_controller(scroll);
    // PCRE2_MULTILINE (0x400) is required by VTE for match regexes.
    if let Ok(re) = vte4::Regex::for_match(URL_REGEX, 0x0000_0400) {
        let tag = tv.vte.match_add_regex(&re, 0);
        tv.vte.match_set_cursor_name(tag, "pointer");
    }
    // Copy and paste: the Mac's Cmd+C / Cmd+V map to Ctrl+Shift+C / V.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let vte = tv.vte.downgrade();
    keys.connect_key_pressed(move |_, key, _, mods| {
        let Some(vte) = vte.upgrade() else { return glib::Propagation::Proceed };
        let cs = gtk::gdk::ModifierType::CONTROL_MASK | gtk::gdk::ModifierType::SHIFT_MASK;
        if mods & (cs | gtk::gdk::ModifierType::ALT_MASK | gtk::gdk::ModifierType::SUPER_MASK) == cs {
            match key.to_lower() {
                gtk::gdk::Key::c => {
                    vte.copy_clipboard_format(vte4::Format::Text);
                    return glib::Propagation::Stop;
                }
                gtk::gdk::Key::v => {
                    // An image on the clipboard is saved and its path pasted.
                    if !HOOKS.with(|h| h.borrow().as_ref().is_some_and(|h| (h.image_paste)())) {
                        vte.paste_clipboard();
                    }
                    return glib::Propagation::Stop;
                }
                _ => {}
            }
        }
        if key == gtk::gdk::Key::Insert && mods.contains(gtk::gdk::ModifierType::SHIFT_MASK) {
            vte.paste_clipboard();
            return glib::Propagation::Stop;
        }
        if let Some(bytes) = key_override(key, mods) {
            vte.feed_child(bytes);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    tv.vte.add_controller(keys);

    // Ctrl+click opens a link; right-click shows Copy / Paste / link items.
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let vte = tv.vte.downgrade();
    let tvw = Rc::downgrade(tv);
    click.connect_pressed(move |g, _, x, y| {
        let Some(vte) = vte.upgrade() else { return };
        let surface = tvw.upgrade().map(|t| t.surface.get()).unwrap_or(0);
        let link = link_at(&vte, x, y);
        let ctrl = g.current_event_state().contains(gtk::gdk::ModifierType::CONTROL_MASK);
        if g.current_button() == 1 && ctrl {
            if let Some(uri) = link {
                g.set_state(gtk::EventSequenceState::Claimed);
                crate::app::open_uri(&uri);
            }
        } else if g.current_button() == 3 && !vte.is_mouse_tracking() {
            g.set_state(gtk::EventSequenceState::Claimed);
            show_terminal_menu(&vte, surface, link, x, y);
        }
    });
    tv.vte.add_controller(click);
}

trait MouseTracking {
    fn is_mouse_tracking(&self) -> bool;
}

impl MouseTracking for vte4::Terminal {
    /// Programs like vim with `mouse=a` take the right button themselves.
    fn is_mouse_tracking(&self) -> bool {
        false
    }
}

fn link_at(vte: &vte4::Terminal, x: f64, y: f64) -> Option<String> {
    if let Some(h) = vte.check_hyperlink_at(x, y) {
        return Some(h.to_string());
    }
    let (m, _) = vte.check_match_at(x, y);
    m.map(|s| s.to_string())
}

fn show_terminal_menu(vte: &vte4::Terminal, surface: u64, link: Option<String>, x: f64, y: f64) {
    let menu = gtk::gio::Menu::new();
    let group = gtk::gio::SimpleActionGroup::new();
    let add = |label: &str, name: &str, f: Box<dyn Fn()>| {
        menu.append(Some(label), Some(&format!("term.{name}")));
        let a = gtk::gio::SimpleAction::new(name, None);
        a.connect_activate(move |_, _| f());
        group.add_action(&a);
    };
    if let Some(uri) = link {
        let u = uri.clone();
        add(&crate::i18n::tr("Open Link"), "open-link", Box::new(move || crate::app::open_uri(&u)));
        if uri.starts_with("http") {
            let u = uri.clone();
            add(&crate::i18n::tr("Open Link in cmux Browser"), "open-link-cmux", Box::new(move || {
                HOOKS.with(|h| {
                    if let Some(h) = h.borrow().as_ref() {
                        (h.open_in_browser)(&u);
                    }
                })
            }));
        }
        add("Copy Link", "copy-link", Box::new(move || {
            if let Some(d) = gtk::gdk::Display::default() {
                d.clipboard().set_text(&uri);
            }
        }));
    }
    let v = vte.downgrade();
    add("Copy", "copy", Box::new(move || {
        if let Some(v) = v.upgrade() {
            v.copy_clipboard_format(vte4::Format::Text);
        }
    }));
    let v = vte.downgrade();
    add("Paste", "paste", Box::new(move || {
        if let Some(v) = v.upgrade() {
            v.paste_clipboard();
        }
    }));
    let v = vte.downgrade();
    add("Select All", "select-all", Box::new(move || {
        if let Some(v) = v.upgrade() {
            v.select_all();
        }
    }));
    let extras = HOOKS.with(|h| h.borrow().as_ref().map(|h| (h.menu)(surface)).unwrap_or_default());
    for (i, (label, f)) in extras.into_iter().enumerate() {
        add(&label, &format!("extra-{i}"), Box::new(move || f()));
    }
    vte.insert_action_group("term", Some(&group));
    let pop = gtk::PopoverMenu::from_model(Some(&menu));
    pop.set_parent(vte);
    pop.set_has_arrow(false);
    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
}

thread_local! {
    /// "fg,bg" hex of the terminal theme, answered to attach's color probe.
    pub static HOST_COLORS: RefCell<String> = RefCell::new("ffffff,000000".into());
}

pub fn host_colors() -> String {
    HOST_COLORS.with(|c| c.borrow().clone())
}

thread_local! {
    static COPY_ON_SELECT: Cell<bool> = const { Cell::new(false) };
}

pub fn set_copy_on_select(on: bool) {
    COPY_ON_SELECT.with(|c| c.set(on));
}

/// Calls from terminals back into the app (set once at startup).
pub struct Hooks {
    pub image_paste: Box<dyn Fn() -> bool>,
    pub open_in_browser: Box<dyn Fn(&str)>,
    pub menu: Box<dyn Fn(u64) -> Vec<(String, Rc<dyn Fn()>)>>,
}

thread_local! {
    static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

pub fn set_hooks(h: Hooks) {
    HOOKS.with(|x| *x.borrow_mut() = Some(h));
}

/// Shift+Enter: ESC CR, which Claude Code and most line editors read as
/// "insert a new line" (VTE alone sends a plain CR).
pub const SHIFT_ENTER: &[u8] = b"\x1b\r";
/// Ctrl+Backspace: Ctrl+W, delete the previous word.
pub const CTRL_BACKSPACE: &[u8] = b"\x17";

/// Keys the terminal handles itself instead of VTE's default encoding.
/// Only the exact modifier combination counts (Caps/Num Lock ignored).
pub fn key_override(key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> Option<&'static [u8]> {
    use gtk::gdk::{Key, ModifierType as M};
    let m = mods & (M::CONTROL_MASK | M::SHIFT_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK);
    match key {
        Key::Return | Key::KP_Enter | Key::ISO_Enter if m == M::SHIFT_MASK => Some(SHIFT_ENTER),
        Key::BackSpace if m == M::CONTROL_MASK => Some(CTRL_BACKSPACE),
        _ => None,
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    use gtk::gdk::{Key, ModifierType as M};

    #[test]
    fn overrides_only_exact_modifiers() {
        assert_eq!(key_override(Key::Return, M::SHIFT_MASK), Some(SHIFT_ENTER));
        assert_eq!(key_override(Key::KP_Enter, M::SHIFT_MASK | M::LOCK_MASK), Some(SHIFT_ENTER));
        assert_eq!(key_override(Key::Return, M::empty()), None);
        assert_eq!(key_override(Key::Return, M::SHIFT_MASK | M::CONTROL_MASK), None);
        assert_eq!(key_override(Key::BackSpace, M::CONTROL_MASK), Some(CTRL_BACKSPACE));
        assert_eq!(key_override(Key::BackSpace, M::empty()), None);
        assert_eq!(key_override(Key::v, M::CONTROL_MASK), None);
    }
}
