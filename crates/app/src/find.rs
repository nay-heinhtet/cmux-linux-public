//! Find in the focused terminal or browser (Cmd+F on Mac) and Global
//! Search across terminals, browser tabs and agent transcripts (Opt+Cmd+F).

use crate::app::App;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::transcripts;
use gtk::{gdk, glib};
use serde_json::{Map, Value, json};
use std::rc::Rc;
use vte4::prelude::*;
use cef::ImplBrowserHost;

/// Matches in one terminal's server history, newest first.
pub struct FindState {
    pub surface: u64,
    pub query: String,
    /// Line indexes into scrollback+screen, newest first.
    pub matches: Vec<usize>,
    pub total: usize,
    pub current: usize,
    /// Wheel notches currently scrolled up from the bottom by find.
    pub notches_up: i64,
}

pub struct FindBar {
    pub state: std::cell::RefCell<Option<FindState>>,
    pub revealer: gtk::Revealer,
    pub entry: gtk::SearchEntry,
    pub case: gtk::ToggleButton,
    pub status: gtk::Label,
}

impl FindBar {
    pub fn new() -> Self {
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.add_css_class("cmux-find-bar");
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Find"));
        entry.set_hexpand(true);
        let case = gtk::ToggleButton::with_label("Aa");
        case.set_tooltip_text(Some("Match case"));
        case.add_css_class("flat");
        let status = gtk::Label::new(None);
        status.add_css_class("dim-label");
        status.add_css_class("caption");
        let prev = gtk::Button::from_icon_name("go-up-symbolic");
        prev.set_tooltip_text(Some("Previous match (Shift+Return)"));
        let next = gtk::Button::from_icon_name("go-down-symbolic");
        next.set_tooltip_text(Some("Next match (Return)"));
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.set_tooltip_text(Some("Close (Esc)"));
        for b in [&prev, &next, &close] {
            b.add_css_class("flat");
        }
        bar.append(&entry);
        bar.append(&status);
        bar.append(&case);
        bar.append(&prev);
        bar.append(&next);
        bar.append(&close);
        prev.set_action_name(Some("win.find-previous"));
        next.set_action_name(Some("win.find-next"));
        close.set_action_name(Some("win.hide-find"));
        revealer.set_child(Some(&bar));
        Self { state: Default::default(), revealer, entry, case, status }
    }
}

impl App {
    pub fn register_find(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("find".into(), Rc::new(|app, win, _| app.open_find(win, None)));
        ex.insert("findNext".into(), Rc::new(|app, win, _| app.find_step(win, true)));
        ex.insert("findPrevious".into(), Rc::new(|app, win, _| app.find_step(win, false)));
        ex.insert("hideFind".into(), Rc::new(|app, win, _| app.hide_find(win)));
        ex.insert("useSelectionForFind".into(), Rc::new(|app, win, _| {
            let sel = app.current_terminal_view(win).and_then(|tv| tv.vte.text_selected(vte4::Format::Text)).map(|s| s.to_string());
            app.open_find(win, sel.as_deref());
        }));
        ex.insert("globalSearch".into(), Rc::new(|app, win, _| app.open_global_search(win, None)));
    }

    pub fn wire_find_bar(self: &Rc<Self>, win: &Rc<Win>) {
        let fb = &win.find;
        let (a, w) = (Rc::downgrade(self), Rc::downgrade(win));
        fb.entry.connect_search_changed(move |_| {
            if let (Some(app), Some(win)) = (a.upgrade(), w.upgrade()) {
                app.find_apply(&win, true);
            }
        });
        let (a, w) = (Rc::downgrade(self), Rc::downgrade(win));
        fb.case.connect_toggled(move |_| {
            if let (Some(app), Some(win)) = (a.upgrade(), w.upgrade()) {
                app.find_apply(&win, true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let (a, w) = (Rc::downgrade(self), Rc::downgrade(win));
        keys.connect_key_pressed(move |_, k, _, m| {
            let (Some(app), Some(win)) = (a.upgrade(), w.upgrade()) else { return glib::Propagation::Proceed };
            match k {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    app.find_step(&win, !m.contains(gdk::ModifierType::SHIFT_MASK));
                    glib::Propagation::Stop
                }
                gdk::Key::Escape => {
                    app.hide_find(&win);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        fb.entry.add_controller(keys);
    }

    pub fn current_terminal_view(&self, win: &Win) -> Option<Rc<crate::terminal::TermView>> {
        let s = self.current_surface(win)?;
        let tid = self.tree.borrow().locate_surface(s).and_then(|(_, _, p, i)| p.tabs[i].terminal_resource_id.clone())?;
        win.terms.borrow().get(&tid).cloned()
    }

    pub fn open_find(self: &Rc<Self>, win: &Rc<Win>, text: Option<&str>) {
        win.find.revealer.set_reveal_child(true);
        if let Some(t) = text {
            win.find.entry.set_text(t);
        }
        win.find.entry.grab_focus();
        win.find.entry.select_region(0, -1);
        self.find_apply(win, true);
    }

    pub fn hide_find(self: &Rc<Self>, win: &Rc<Win>) {
        win.find.revealer.set_reveal_child(false);
        let st = win.find.state.borrow_mut().take();
        if let Some(tv) = self.current_terminal_view(win) {
            tv.vte.search_set_regex(None, 0);
            tv.vte.unselect_all();
            // Back to the live bottom.
            if let Some(f) = st.filter(|f| f.notches_up > 0) {
                crate::terminal::send_wheel(&tv.vte, false, f.notches_up as u32, 1.0, 1.0);
            }
        }
        if let Some(h) = self.current_browser(win).and_then(|b| b.host()) {
            h.stop_finding(1);
        }
        self.focus_current(win);
    }

    /// Sets the query on the focused surface and jumps to the nearest match.
    fn find_apply(self: &Rc<Self>, win: &Rc<Win>, reset: bool) {
        let q = win.find.entry.text().to_string();
        let case = win.find.case.is_active();
        if let Some(b) = self.current_browser(win) {
            if let Some(h) = b.host() {
                if q.is_empty() {
                    h.stop_finding(1);
                } else {
                    h.find(Some(&q.as_str().into()), 1, case as i32, (!reset) as i32);
                }
            }
            win.find.status.set_label("");
            return;
        }
        let Some(tv) = self.current_terminal_view(win) else { return };
        let Some(surface) = self.current_surface(win) else { return };
        // Leave any earlier find position: back to the live bottom.
        let prev = win.find.state.borrow_mut().take();
        if let Some(p) = prev.filter(|p| p.surface == surface && p.notches_up > 0) {
            crate::terminal::send_wheel(&tv.vte, false, p.notches_up as u32, 1.0, 1.0);
        }
        if q.is_empty() {
            tv.vte.search_set_regex(None, 0);
            win.find.entry.remove_css_class("error");
            win.find.status.set_label("");
            return;
        }
        let lines = self.history_lines(surface);
        let needle = if case { q.clone() } else { q.to_lowercase() };
        let mut matches: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| if case { l.contains(&needle) } else { l.to_lowercase().contains(&needle) })
            .map(|(i, _)| i)
            .collect();
        matches.reverse();
        if matches.is_empty() {
            win.find.entry.add_css_class("error");
            win.find.status.set_label("No results");
            tv.vte.search_set_regex(None, 0);
            return;
        }
        win.find.entry.remove_css_class("error");
        *win.find.state.borrow_mut() =
            Some(FindState { surface, query: q, matches, total: lines.len(), current: 0, notches_up: 0 });
        self.find_show(win);
    }

    /// Scrolls the attach view so the current match is visible, then marks it.
    fn find_show(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(tv) = self.current_terminal_view(win) else { return };
        let mut st = win.find.state.borrow_mut();
        let Some(f) = st.as_mut() else { return };
        let line = f.matches[f.current];
        let rows = tv.vte.row_count().max(1) as usize;
        let from_bottom = f.total.saturating_sub(1 + line);
        // Wheel notches are 3 rows; aim for the middle of the view.
        let want = if from_bottom + 1 <= rows { 0 } else { ((from_bottom + 1 - rows / 2) as i64 + 2) / 3 };
        let delta = want - f.notches_up;
        if delta != 0 {
            crate::terminal::send_wheel(&tv.vte, delta > 0, delta.unsigned_abs() as u32, 1.0, 1.0);
        }
        f.notches_up = want;
        win.find.status.set_label(&format!("{} of {}", f.current + 1, f.matches.len()));
        let (q, case) = (f.query.clone(), win.find.case.is_active());
        drop(st);
        // Highlight on the repainted screen.
        let vte = tv.vte.clone();
        let wait = 200 + 16 * delta.unsigned_abs();
        glib::timeout_add_local_once(std::time::Duration::from_millis(wait), move || {
            let flags = 0x0000_0400 | if case { 0 } else { 0x0000_0008 };
            if let Ok(re) = vte4::Regex::for_search(&regex_escape(&q), flags) {
                vte.search_set_regex(Some(&re), 0);
                vte.search_set_wrap_around(true);
                vte.unselect_all();
                vte.search_find_previous();
            }
        });
    }

    /// The terminal's server scrollback plus its current screen, as lines.
    pub fn history_lines(&self, surface: u64) -> Vec<String> {
        let mut lines = Vec::new();
        if let Ok(first) = self.server.call("read-scrollback", json!({"surface": surface, "start": 0, "count": 0})) {
            let total = first.get("total").and_then(Value::as_u64).unwrap_or(0);
            let mut start = 0;
            while start < total {
                let Ok(page) = self.server.call("read-scrollback", json!({"surface": surface, "start": start, "count": 5000})) else { break };
                let rows = page.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
                if rows.is_empty() {
                    break;
                }
                start += rows.len() as u64;
                for r in rows {
                    let l: String = r.get("runs").and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.get("text").and_then(Value::as_str)).collect();
                    lines.push(l);
                }
            }
        }
        if let Ok(s) = self.server.call("read-screen", json!({"surface": surface})) {
            lines.extend(s.get("text").and_then(Value::as_str).unwrap_or("").lines().map(str::to_string));
        }
        lines
    }

    /// Next = towards older matches in a terminal (Return), previous = newer.
    pub fn find_step(self: &Rc<Self>, win: &Rc<Win>, next: bool) {
        if !win.find.revealer.reveals_child() {
            return self.open_find(win, None);
        }
        if let Some(b) = self.current_browser(win) {
            let q = win.find.entry.text().to_string();
            if let Some(h) = b.host()
                && !q.is_empty()
            {
                h.find(Some(&q.as_str().into()), next as i32, win.find.case.is_active() as i32, 1);
            }
            return;
        }
        let moved = {
            let mut st = win.find.state.borrow_mut();
            match st.as_mut() {
                Some(f) if !f.matches.is_empty() => {
                    let n = f.matches.len();
                    f.current = if next { (f.current + 1) % n } else { (f.current + n - 1) % n };
                    true
                }
                _ => false,
            }
        };
        if moved {
            self.find_show(win);
        } else {
            self.find_apply(win, true);
        }
    }

    // ---- Global Search ----

    pub fn open_global_search(self: &Rc<Self>, win: &Rc<Win>, query: Option<&str>) {
        let dialog = adw::Dialog::new();
        dialog.set_title("Search");
        dialog.set_content_width(720);
        dialog.set_content_height(520);
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bx.set_margin_top(10);
        bx.set_margin_bottom(10);
        bx.set_margin_start(10);
        bx.set_margin_end(10);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some("Search all windows, panels, browser tabs, agent sessions…"));
        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.add_css_class("dim-label");
        status.add_css_class("caption");
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_child(Some(&list));
        bx.append(&entry);
        bx.append(&status);
        bx.append(&scroll);
        dialog.set_child(Some(&bx));
        let results: Rc<std::cell::RefCell<Vec<SearchHit>>> = Rc::default();
        let generation = Rc::new(std::cell::Cell::new(0u64));

        let run_search = {
            let (this, w, list, status, results, generation) =
                (Rc::downgrade(self), Rc::downgrade(win), list.clone(), status.clone(), results.clone(), generation.clone());
            move |q: String| {
                let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) else { return };
                let g = generation.get() + 1;
                generation.set(g);
                if q.trim().len() < 2 {
                    status.set_label("");
                    while let Some(c) = list.first_child() {
                        list.remove(&c);
                    }
                    return;
                }
                status.set_label("Searching…");
                let targets = app.search_targets(&win);
                let socket = app.server.socket.clone();
                let (tx, rx) = async_channel::bounded(1);
                std::thread::spawn(move || {
                    let _ = tx.send_blocking(search_everything(&socket, targets, &q));
                });
                let (list, status, results, generation) = (list.clone(), status.clone(), results.clone(), generation.clone());
                glib::spawn_future_local(async move {
                    let Ok(hits) = rx.recv().await else { return };
                    if generation.get() != g {
                        return; // a newer query is running
                    }
                    while let Some(c) = list.first_child() {
                        list.remove(&c);
                    }
                    status.set_label(&if hits.is_empty() { "No results".to_string() } else { format!("{} results", hits.len()) });
                    for h in &hits {
                        list.append(&hit_row(h));
                    }
                    *results.borrow_mut() = hits;
                    if let Some(r) = list.row_at_index(0) {
                        list.select_row(Some(&r));
                    }
                });
            }
        };
        let pending: Rc<std::cell::Cell<Option<glib::SourceId>>> = Rc::default();
        let rs = run_search.clone();
        entry.connect_search_changed(move |e| {
            if let Some(id) = pending.take() {
                id.remove();
            }
            let q = e.text().to_string();
            let rs = rs.clone();
            let p2 = pending.clone();
            pending.set(Some(glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
                p2.set(None);
                rs(q);
            })));
        });
        let activate = {
            let (this, w, list, results, dialog) = (Rc::downgrade(self), Rc::downgrade(win), list.clone(), results.clone(), dialog.clone());
            let entry = entry.clone();
            Rc::new(move || {
                let Some(row) = list.selected_row() else { return };
                let Some(hit) = results.borrow().get(row.index() as usize).cloned() else { return };
                dialog.close();
                let q = entry.text().to_string();
                if let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) {
                    glib::idle_add_local_once(move || app.open_search_hit(&win, &hit, &q));
                }
            })
        };
        let a = activate.clone();
        list.connect_row_activated(move |_, _| a());
        let a = activate.clone();
        entry.connect_activate(move |_| a());
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let l = list.clone();
        keys.connect_key_pressed(move |_, k, _, _| {
            let d = match k {
                gdk::Key::Down => 1,
                gdk::Key::Up => -1,
                _ => return glib::Propagation::Proceed,
            };
            let cur = l.selected_row().map(|r| r.index()).unwrap_or(0);
            if let Some(r) = l.row_at_index((cur + d).max(0)) {
                l.select_row(Some(&r));
            }
            glib::Propagation::Stop
        });
        dialog.add_controller(keys);
        dialog.present(Some(&win.window));
        entry.grab_focus();
        if let Some(q) = query {
            entry.set_text(q);
            run_search(q.to_string());
        }
        *self.search_dialog.borrow_mut() = Some((dialog, activate));
    }

    /// Terminals and browser tabs to search, from the current tree.
    fn search_targets(&self, _win: &Win) -> Vec<(String, String, u64, bool, String)> {
        let tree = self.tree.borrow();
        let mut out = Vec::new();
        for ws in &tree.workspaces {
            for (_, t) in ws.all_tabs() {
                out.push((ws.display_name(), t.label(), t.surface, t.is_browser(), t.url.clone().unwrap_or_default()));
            }
        }
        out
    }

    fn open_search_hit(self: &Rc<Self>, win: &Rc<Win>, hit: &SearchHit, query: &str) {
        match &hit.target {
            HitTarget::Surface(s) => {
                let key = self.tree.borrow().locate_surface(*s).map(|(w, ..)| w.key.clone());
                if let Some(k) = key {
                    let owner = self.windows.borrow().iter().find(|w| w.visible.borrow().contains(&k)).cloned().unwrap_or_else(|| win.clone());
                    self.select_workspace(&owner.id, &k);
                    self.focus_surface(&owner, *s);
                    self.open_find(&owner, Some(query));
                }
            }
            HitTarget::Transcript { agent, session, cwd } => self.resume_session(win, agent, session, cwd.as_deref()),
        }
    }

    /// Resumes an agent session in a new tab, in its folder.
    pub fn resume_session(self: &Rc<Self>, win: &Rc<Win>, agent: &str, session: &str, cwd: Option<&str>) {
        let Some(pane) = self.current_pane(win) else { return };
        let mut p = json!({"pane": pane});
        if let Some(c) = cwd.filter(|c| std::path::Path::new(c).is_dir()) {
            p["cwd"] = json!(c);
        }
        let Ok(v) = self.server.call("new-tab", p) else { return };
        let Some(s) = v.get("surface").and_then(Value::as_u64) else { return };
        let cmd = if agent == "Codex" { format!("codex resume {session}") } else { format!("claude --resume {session}") };
        let _ = self.server.call("send", json!({"surface": s, "text": format!("{cmd}\n")}));
        self.refresh_now();
        self.focus_surface(win, s);
    }

    /// Test hook: run the open search's selected result.
    pub fn search_test_open(&self) {
        let d = self.search_dialog.borrow().clone();
        if let Some((_, a)) = d {
            a();
        }
    }
}

#[derive(Clone, Debug)]
pub enum HitTarget {
    Surface(u64),
    Transcript { agent: String, session: String, cwd: Option<String> },
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub kind: String,
    pub title: String,
    pub snippet: String,
    pub target: HitTarget,
}

fn hit_row(h: &SearchHit) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_top(3);
    row.set_margin_bottom(3);
    let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
    texts.set_hexpand(true);
    let t = gtk::Label::new(Some(&h.title));
    t.set_xalign(0.0);
    t.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let s = gtk::Label::new(Some(&h.snippet));
    s.set_xalign(0.0);
    s.add_css_class("caption");
    s.add_css_class("dim-label");
    s.set_ellipsize(gtk::pango::EllipsizeMode::End);
    texts.append(&t);
    texts.append(&s);
    row.append(&texts);
    let k = gtk::Label::new(Some(&h.kind));
    k.add_css_class("cmux-palette-kind");
    row.append(&k);
    row
}

/// Runs on a worker thread with its own server connection.
fn search_everything(socket: &std::path::Path, targets: Vec<(String, String, u64, bool, String)>, q: &str) -> Vec<SearchHit> {
    let ql = q.to_lowercase();
    let mut hits = Vec::new();
    let mut client = cmux::raw::Client::connect(cmux::raw::ClientConfig::from_socket_path(socket)).ok();
    let mut call = |cmd: &str, params: Value| -> Option<Value> {
        let c = client.as_mut()?;
        let mut m = match params {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        m.insert("cmd".into(), json!(cmd));
        let v = c.request_raw(m).ok()?;
        (v.get("ok") != Some(&Value::Bool(false))).then(|| v.get("data").cloned()).flatten()
    };
    for (ws, label, surface, browser, url) in &targets {
        if *browser {
            let hay = format!("{label} {url}");
            if hay.to_lowercase().contains(&ql) {
                hits.push(SearchHit { kind: "Browser".into(), title: format!("{label} — {ws}"), snippet: url.clone(), target: HitTarget::Surface(*surface) });
            }
            continue;
        }
        let mut text = String::new();
        if let Some(first) = call("read-scrollback", json!({"surface": surface, "start": 0, "count": 0})) {
            let total = first.get("total").and_then(Value::as_u64).unwrap_or(0);
            let start = total.saturating_sub(3000);
            if let Some(page) = call("read-scrollback", json!({"surface": surface, "start": start, "count": (total - start).min(3000)})) {
                for r in page.get("rows").and_then(Value::as_array).into_iter().flatten() {
                    for run in r.get("runs").and_then(Value::as_array).into_iter().flatten() {
                        text.push_str(run.get("text").and_then(Value::as_str).unwrap_or(""));
                    }
                    text.push('\n');
                }
            }
        }
        if let Some(s) = call("read-screen", json!({"surface": surface})) {
            text.push_str(s.get("text").and_then(Value::as_str).unwrap_or(""));
        }
        // One hit per matching line, newest first, at most 3 per terminal.
        let mut n = 0;
        for line in text.lines().rev() {
            if line.to_lowercase().contains(&ql) {
                hits.push(SearchHit {
                    kind: "Terminal".into(),
                    title: format!("{label} — {ws}"),
                    snippet: transcripts::snippet(line.trim(), &ql, 60).unwrap_or_default(),
                    target: HitTarget::Surface(*surface),
                });
                n += 1;
                if n >= 3 {
                    break;
                }
            }
        }
    }
    // The newest 300 transcripts keep a large history responsive.
    let mut all = transcripts::list(&transcripts::roots());
    all.truncate(300);
    for h in transcripts::search(&all, q, 3, 120) {
        let folder = h.cwd.clone().unwrap_or_default();
        hits.push(SearchHit {
            kind: h.transcript.agent.to_string(),
            title: format!("{} session {} {}", h.transcript.agent, &h.transcript.session_id[..h.transcript.session_id.len().min(8)], folder),
            snippet: h.snippet,
            target: HitTarget::Transcript { agent: h.transcript.agent.into(), session: h.transcript.session_id.clone(), cwd: h.cwd },
        });
    }
    hits
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
