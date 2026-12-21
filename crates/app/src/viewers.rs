//! File preview/editor (Mac `FilePreviewPanel`: save, word wrap), the
//! Markdown viewer (zoom in/out/reset) and the diff viewer (`git diff`,
//! j/k and Ctrl+N/P scrolling, next/previous file and hunk).

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::docview;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

thread_local! {
    /// Markdown zoom in points added to the base size (Mac markdownZoom*).
    static MD_ZOOM: Cell<i32> = const { Cell::new(0) };
    static MD_VIEW: std::cell::RefCell<Option<(glib::WeakRef<gtk::Label>, String)>> = const { std::cell::RefCell::new(None) };
    static DIFF_VIEW: std::cell::RefCell<Option<(glib::WeakRef<gtk::TextView>, Rc<docview::DiffIndex>)>> = const { std::cell::RefCell::new(None) };
}

fn dialog(win: &Win, title: &str, w: i32, h: i32) -> (adw::Dialog, adw::HeaderBar, adw::ToolbarView) {
    let d = adw::Dialog::new();
    d.set_title(title);
    d.set_content_width(w);
    d.set_content_height(h);
    let tv = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    tv.add_top_bar(&header);
    d.set_child(Some(&tv));
    let _ = win;
    (d, header, tv)
}

fn render_md(label: &gtk::Label, md: &str) {
    let z = MD_ZOOM.with(|c| c.get());
    let size = (11 + z).clamp(6, 40);
    label.set_markup(&format!("<span size=\"{}\">{}</span>", size * 1024, docview::markdown_to_pango(md)));
}

impl App {
    /// Opens a file: Markdown in the viewer, other text in the editor.
    pub fn open_file_viewer(self: &Rc<Self>, win: &Rc<Win>, path: &Path, line: Option<usize>) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if matches!(ext.as_str(), "md" | "markdown") {
            return self.open_markdown(win, path);
        }
        self.open_editor(win, path, line);
    }

    /// The text editor (save with the button or Ctrl+S, word wrap toggle).
    pub fn open_editor(self: &Rc<Self>, win: &Rc<Win>, path: &Path, line: Option<usize>) {
        let Ok(bytes) = std::fs::read(path) else { return self.error(&format!("Cannot read {}", path.display())) };
        if bytes.len() > 8 << 20 || bytes.iter().take(8192).any(|b| *b == 0) {
            crate::app::open_uri(&format!("file://{}", path.display()));
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (d, header, tv) = dialog(win, &name, 900, 640);
        let save = gtk::Button::with_label(&tr("Save"));
        save.add_css_class("suggested-action");
        let wrap = gtk::ToggleButton::new();
        wrap.set_icon_name("format-justify-fill-symbolic");
        wrap.set_tooltip_text(Some(&tr("Word Wrap")));
        header.pack_end(&save);
        header.pack_end(&wrap);
        let view = gtk::TextView::new();
        view.set_monospace(true);
        view.set_left_margin(8);
        view.buffer().set_text(&String::from_utf8_lossy(&bytes));
        view.buffer().set_modified(false);
        let sc = gtk::ScrolledWindow::new();
        sc.set_child(Some(&view));
        tv.set_content(Some(&sc));
        let v = view.clone();
        wrap.connect_toggled(move |b| v.set_wrap_mode(if b.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None }));
        let (v, p, dd) = (view.clone(), path.to_path_buf(), d.clone());
        let do_save = Rc::new(move || {
            let b = v.buffer();
            match std::fs::write(&p, b.text(&b.start_iter(), &b.end_iter(), false).as_bytes()) {
                Ok(()) => {
                    b.set_modified(false);
                    dd.set_title(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                }
                Err(e) => eprintln!("cmux-linux: save {}: {e}", p.display()),
            }
        });
        let s1 = do_save.clone();
        save.connect_clicked(move |_| s1());
        let (dd, n) = (d.clone(), name.clone());
        view.buffer().connect_modified_changed(move |b| dd.set_title(&if b.is_modified() { format!("● {n}") } else { n.clone() }));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, k, _, m| {
            if k == gdk::Key::s && m.contains(gdk::ModifierType::CONTROL_MASK) {
                do_save();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        view.add_controller(keys);
        d.present(Some(&win.window));
        if let Some(l) = line {
            let v = view.clone();
            glib::idle_add_local_once(move || {
                if let Some(mut it) = v.buffer().iter_at_line(l.saturating_sub(1) as i32) {
                    v.buffer().place_cursor(&it);
                    v.scroll_to_iter(&mut it, 0.0, true, 0.0, 0.3);
                }
                v.grab_focus();
            });
        }
    }

    pub fn open_markdown(self: &Rc<Self>, win: &Rc<Win>, path: &Path) {
        let md = std::fs::read_to_string(path).unwrap_or_default();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (d, header, tv) = dialog(win, &name, 820, 680);
        for (icon, delta) in [("zoom-out-symbolic", -1), ("zoom-original-symbolic", 0), ("zoom-in-symbolic", 1)] {
            let b = gtk::Button::from_icon_name(icon);
            b.connect_clicked(move |_| markdown_zoom(delta));
            header.pack_end(&b);
        }
        let edit = gtk::Button::with_label(&tr("Edit"));
        header.pack_start(&edit);
        let label = gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_yalign(0.0);
        label.set_wrap(true);
        label.set_selectable(true);
        label.set_margin_start(24);
        label.set_margin_end(24);
        label.set_margin_top(16);
        label.connect_activate_link(|_, uri| {
            crate::app::open_uri(uri);
            glib::Propagation::Stop
        });
        render_md(&label, &md);
        MD_VIEW.with(|m| *m.borrow_mut() = Some((label.downgrade(), md)));
        let sc = gtk::ScrolledWindow::new();
        sc.set_child(Some(&label));
        tv.set_content(Some(&sc));
        let (this, w, p, dd) = (self.clone(), win.clone(), path.to_path_buf(), d.clone());
        edit.connect_clicked(move |_| {
            dd.close();
            this.open_editor(&w, &p, None);
        });
        d.present(Some(&win.window));
    }

    /// Mac `openDiffViewer`: `git diff` (staged and unstaged) of the
    /// workspace folder.
    pub fn open_diff_viewer(self: &Rc<Self>, win: &Rc<Win>) {
        let dir = win.selected.borrow().clone().and_then(|k| crate::settings_ui::workspace_dir(&k)).or_else(|| self.current_surface(win).and_then(|s| self.surface_cwd(s)));
        let Some(dir) = dir else { return };
        let run = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&dir).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let mut diff = run(&["diff", "--no-color", "HEAD"]);
        if diff.trim().is_empty() {
            diff = run(&["diff", "--no-color"]);
        }
        let (d, header, tv) = dialog(win, &format!("{} — {dir}", tr("Diff")), 1000, 720);
        let layout = gtk::ToggleButton::with_label(&tr("Wrap"));
        header.pack_end(&layout);
        let view = gtk::TextView::new();
        view.set_editable(false);
        view.set_monospace(true);
        view.set_cursor_visible(false);
        let buf = view.buffer();
        let add = buf.create_tag(Some("add"), &[("foreground", &"#2ec27e")]);
        let del = buf.create_tag(Some("del"), &[("foreground", &"#e01b24")]);
        let hunk = buf.create_tag(Some("hunk"), &[("foreground", &"#3584e4")]);
        let file = buf.create_tag(Some("file"), &[("weight", &700i32), ("paragraph-background", &"#80808030")]);
        if diff.trim().is_empty() {
            buf.set_text(&tr("No changes."));
        }
        for l in diff.lines() {
            let mut end = buf.end_iter();
            let tag = if l.starts_with("diff --git") || l.starts_with("+++") || l.starts_with("---") {
                file.clone()
            } else if l.starts_with("@@") {
                hunk.clone()
            } else if l.starts_with('+') {
                add.clone()
            } else if l.starts_with('-') {
                del.clone()
            } else {
                None
            };
            match tag {
                Some(t) => buf.insert_with_tags(&mut end, &format!("{l}\n"), &[&t]),
                None => buf.insert(&mut end, &format!("{l}\n")),
            }
        }
        buf.place_cursor(&buf.start_iter());
        let v = view.clone();
        layout.connect_toggled(move |b| v.set_wrap_mode(if b.is_active() { gtk::WrapMode::Char } else { gtk::WrapMode::None }));
        let sc = gtk::ScrolledWindow::new();
        sc.set_child(Some(&view));
        tv.set_content(Some(&sc));
        let ix = Rc::new(docview::diff_index(&diff));
        DIFF_VIEW.with(|c| *c.borrow_mut() = Some((view.downgrade(), ix.clone())));
        let keys = gtk::EventControllerKey::new();
        let v = view.clone();
        keys.connect_key_pressed(move |_, k, _, m| {
            let ctrl = m.contains(gdk::ModifierType::CONTROL_MASK);
            let cmd = match k {
                gdk::Key::j | gdk::Key::Down => "down",
                gdk::Key::n if ctrl => "down",
                gdk::Key::k | gdk::Key::Up => "up",
                gdk::Key::p if ctrl => "up",
                gdk::Key::d if ctrl => "half-down",
                gdk::Key::u if ctrl => "half-up",
                gdk::Key::g => "top",
                gdk::Key::G => "bottom",
                gdk::Key::n => "next-file",
                gdk::Key::N => "prev-file",
                gdk::Key::bracketright => "next-hunk",
                gdk::Key::bracketleft => "prev-hunk",
                _ => return glib::Propagation::Proceed,
            };
            diff_step(&v, &ix, cmd);
            glib::Propagation::Stop
        });
        view.add_controller(keys);
        d.present(Some(&win.window));
        view.grab_focus();
    }

    pub fn register_viewers(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("openDiffViewer".into(), Rc::new(|app, win, _| app.open_diff_viewer(win)));
        ex.insert("markdownZoomIn".into(), Rc::new(|_, _, _| markdown_zoom(1)));
        ex.insert("markdownZoomOut".into(), Rc::new(|_, _, _| markdown_zoom(-1)));
        ex.insert("markdownZoomReset".into(), Rc::new(|_, _, _| markdown_zoom(0)));
        for (a, cmd) in [
            ("diffViewerScrollDown", "down"),
            ("diffViewerScrollUp", "up"),
            ("diffViewerScrollDownEmacs", "down"),
            ("diffViewerScrollUpEmacs", "up"),
            ("diffViewerScrollHalfPageDown", "half-down"),
            ("diffViewerScrollHalfPageUp", "half-up"),
            ("diffViewerScrollToTop", "top"),
            ("diffViewerScrollToBottom", "bottom"),
        ] {
            ex.insert(a.into(), Rc::new(move |_, _, _| diff_command(cmd)));
        }
    }
}

/// Runs a navigation command on the open diff viewer.
pub fn diff_command(cmd: &str) {
    let cur = DIFF_VIEW.with(|c| c.borrow().as_ref().and_then(|(w, ix)| w.upgrade().map(|v| (v, ix.clone()))));
    if let Some((v, ix)) = cur {
        diff_step(&v, &ix, cmd);
    }
}

/// 0 resets; ±1 steps.
pub fn markdown_zoom(delta: i32) {
    MD_ZOOM.with(|c| c.set(if delta == 0 { 0 } else { (c.get() + delta * 2).clamp(-6, 30) }));
    MD_VIEW.with(|m| {
        if let Some((w, md)) = m.borrow().as_ref()
            && let Some(l) = w.upgrade()
        {
            render_md(&l, md);
        }
    });
}

pub fn markdown_zoom_level() -> i32 {
    MD_ZOOM.with(|c| c.get())
}

/// Moves the diff view's cursor line and keeps it in view.
pub fn diff_step(v: &gtk::TextView, ix: &docview::DiffIndex, cmd: &str) {
    let buf = v.buffer();
    let cur = buf.iter_at_mark(&buf.get_insert()).line() as usize;
    let page = (v.visible_rect().height() / 18).max(4) as usize;
    let last = buf.line_count().max(1) as usize - 1;
    let target = match cmd {
        "down" => (cur + 1).min(last),
        "up" => cur.saturating_sub(1),
        "half-down" => (cur + page / 2).min(last),
        "half-up" => cur.saturating_sub(page / 2),
        "top" => 0,
        "bottom" => last,
        "next-file" => docview::step(&ix.files, cur, true).unwrap_or(cur),
        "prev-file" => docview::step(&ix.files, cur, false).unwrap_or(cur),
        "next-hunk" => docview::step(&ix.hunks, cur, true).unwrap_or(cur),
        "prev-hunk" => docview::step(&ix.hunks, cur, false).unwrap_or(cur),
        _ => cur,
    };
    if let Some(mut it) = buf.iter_at_line(target as i32) {
        buf.place_cursor(&it);
        let top = matches!(cmd, "next-file" | "prev-file" | "next-hunk" | "prev-hunk" | "top");
        v.scroll_to_iter(&mut it, 0.0, top, 0.0, 0.0);
    }
    DIFF_LINE.with(|c| c.set(target));
}

thread_local! {
    static DIFF_LINE: Cell<usize> = const { Cell::new(0) };
}

pub fn diff_line() -> usize {
    DIFF_LINE.with(|c| c.get())
}
