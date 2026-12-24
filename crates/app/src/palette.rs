//! Command Palette (Shift+Cmd+P on Mac) and Go to Workspace (Cmd+P), plus
//! running `cmux.json` custom commands.

use crate::app::App;
use crate::window::Win;
use adw::prelude::*;
use cmux_linux_core::cmuxjson::{self, LayoutNode, PaletteCommand, Run, WorkspaceDef};
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone)]
enum Entry {
    Action(String),
    Custom(PaletteCommand),
    ConfigError(PathBuf),
    Workspace(String),
    Surface(u64),
}

struct Item {
    title: String,
    subtitle: String,
    kind: String,
    keys: String,
    search: String,
    entry: Entry,
}

fn trust_path() -> PathBuf {
    cmux_linux_core::state::state_dir().join("trusted-commands.json")
}

fn global_cmux_json() -> PathBuf {
    crate::app::settings_path().with_file_name("cmux.json")
}

impl App {
    pub fn register_palette(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("commandPalette".into(), Rc::new(|app, win, _| app.open_palette(win, false)));
        ex.insert("goToWorkspace".into(), Rc::new(|app, win, _| app.open_palette(win, true)));
    }

    /// Custom commands for the focused terminal's folder, plus config errors.
    pub fn custom_commands(&self, win: &Win) -> (Vec<PaletteCommand>, Vec<(PathBuf, String)>) {
        let cwd = self.current_surface(win).and_then(|s| self.surface_cwd(s)).unwrap_or_else(|| cmux_linux_core::state::home().to_string_lossy().into());
        let mut errors = Vec::new();
        let mut load = |p: &Path, project: bool| -> Vec<PaletteCommand> {
            match std::fs::read_to_string(p) {
                Ok(t) => cmuxjson::parse_file(&t, p, project).unwrap_or_else(|e| {
                    errors.push((p.to_path_buf(), e));
                    vec![]
                }),
                Err(_) => vec![],
            }
        };
        let project = cmuxjson::find_project(Path::new(&cwd)).map(|p| load(&p, true)).unwrap_or_default();
        let global = load(&global_cmux_json(), false);
        (cmuxjson::merge(project, global), errors)
    }

    fn palette_items(&self, win: &Win, switcher: bool) -> Vec<Item> {
        let mut items = Vec::new();
        if switcher {
            let tree = self.tree.borrow();
            for key in win.visible.borrow().iter() {
                let Some(ws) = tree.workspace(key) else { continue };
                items.push(Item {
                    title: ws.display_name(),
                    subtitle: String::new(),
                    kind: "Workspace".into(),
                    keys: String::new(),
                    search: ws.display_name(),
                    entry: Entry::Workspace(key.clone()),
                });
                for (_, t) in ws.all_tabs() {
                    items.push(Item {
                        title: t.label(),
                        subtitle: ws.display_name(),
                        kind: if t.is_browser() { "Browser".into() } else { "Terminal".into() },
                        keys: String::new(),
                        search: format!("{} {}", t.label(), ws.display_name()),
                        entry: Entry::Surface(t.surface),
                    });
                }
            }
            return items;
        }
        let (custom, errors) = self.custom_commands(win);
        for (p, e) in errors {
            items.push(Item {
                title: "cmux.json Schema Error".into(),
                subtitle: format!("{}: {e}", p.display()),
                kind: "Error".into(),
                keys: String::new(),
                search: "cmux.json schema error".into(),
                entry: Entry::ConfigError(p),
            });
        }
        for c in custom {
            items.push(Item {
                search: format!("{} {} {}", c.title, c.subtitle.clone().unwrap_or_default(), c.keywords.join(" ")),
                title: c.title.clone(),
                subtitle: c.subtitle.clone().unwrap_or_else(|| c.source.display().to_string()),
                kind: if c.project { "Project".into() } else { "Custom".into() },
                keys: String::new(),
                entry: Entry::Custom(c),
            });
        }
        items.push(Item {
            title: "Use Newest Backup".into(),
            subtitle: "Replace layouts with the backup from before this start".into(),
            kind: String::new(),
            keys: String::new(),
            search: "use newest backup restore layout".into(),
            entry: Entry::Action("useNewestBackup".into()),
        });
        for (action, label, ctx, accel) in crate::shortcuts::bindings(self) {
            if !matches!(ctx, "global" | "canvas") || !self.implemented(action) || matches!(action, "commandPalette" | "goToWorkspace") {
                continue;
            }
            items.push(Item {
                title: crate::i18n::tr(label).trim_end_matches('…').to_string(),
                subtitle: String::new(),
                kind: String::new(),
                keys: accel.map(|a| a.to_string()).unwrap_or_default(),
                search: format!("{label} {}", crate::i18n::tr(label)),
                entry: Entry::Action(action.to_string()),
            });
        }
        items
    }

    pub fn open_palette(self: &Rc<Self>, win: &Rc<Win>, switcher: bool) {
        let items = Rc::new(self.palette_items(win, switcher));
        let dialog = adw::Dialog::new();
        dialog.set_title(&crate::i18n::tr(if switcher { "Go to Workspace" } else { "Command Palette" }));
        dialog.set_content_width(640);
        dialog.set_content_height(440);
        dialog.set_follows_content_size(false);
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 6);
        bx.set_margin_top(10);
        bx.set_margin_bottom(10);
        bx.set_margin_start(10);
        bx.set_margin_end(10);
        let entry = gtk::SearchEntry::new();
        entry.set_placeholder_text(Some(if switcher { "Go to workspace or tab…" } else { "Type a command…" }));
        let list = gtk::ListBox::new();
        list.add_css_class("navigation-sidebar");
        list.set_selection_mode(gtk::SelectionMode::Single);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_child(Some(&list));
        bx.append(&entry);
        bx.append(&scroll);
        dialog.set_child(Some(&bx));
        let shown: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(Vec::new()));

        let fill = {
            let (items, list, shown) = (items.clone(), list.clone(), shown.clone());
            move |q: &str| {
                while let Some(c) = list.first_child() {
                    list.remove(&c);
                }
                let mut scored: Vec<(i64, usize)> = items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, it)| cmuxjson::fuzzy_score(q, &it.search).map(|s| (s, i)))
                    .collect();
                if !q.trim().is_empty() {
                    scored.sort_by(|a, b| b.0.cmp(&a.0));
                }
                let idx: Vec<usize> = scored.iter().take(200).map(|(_, i)| *i).collect();
                for i in &idx {
                    let it = &items[*i];
                    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                    row.set_margin_top(3);
                    row.set_margin_bottom(3);
                    let texts = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    texts.set_hexpand(true);
                    let t = gtk::Label::new(Some(&it.title));
                    t.set_xalign(0.0);
                    t.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    texts.append(&t);
                    if !it.subtitle.is_empty() {
                        let s = gtk::Label::new(Some(&it.subtitle));
                        s.set_xalign(0.0);
                        s.add_css_class("caption");
                        s.add_css_class("dim-label");
                        s.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                        texts.append(&s);
                    }
                    row.append(&texts);
                    for (text, css) in [(&it.kind, "cmux-palette-kind"), (&it.keys, "cmux-palette-keys")] {
                        if !text.is_empty() {
                            let l = gtk::Label::new(Some(text));
                            l.add_css_class(css);
                            l.add_css_class("dim-label");
                            row.append(&l);
                        }
                    }
                    list.append(&row);
                }
                *shown.borrow_mut() = idx;
                if let Some(r) = list.row_at_index(0) {
                    list.select_row(Some(&r));
                }
            }
        };
        fill("");
        let f = fill.clone();
        entry.connect_search_changed(move |e| f(&e.text()));

        let run = {
            let (items, shown, list, dialog) = (items.clone(), shown.clone(), list.clone(), dialog.clone());
            let this = Rc::downgrade(self);
            let w = Rc::downgrade(win);
            Rc::new(move || {
                let Some(row) = list.selected_row() else { return };
                let Some(&i) = shown.borrow().get(row.index() as usize) else { return };
                let e = items[i].entry.clone();
                dialog.close();
                let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) else { return };
                glib::idle_add_local_once(move || app.run_palette_entry(&win, e));
            })
        };
        let r = run.clone();
        entry.connect_activate(move |_| r());
        let r = run.clone();
        list.connect_row_activated(move |_, _| r());
        // Up/Down and Ctrl+N/Ctrl+P move the selection (Mac palette keys).
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let l = list.clone();
        keys.connect_key_pressed(move |_, k, _, m| {
            let ctrl = m.contains(gdk::ModifierType::CONTROL_MASK);
            let delta = match k {
                gdk::Key::Down => 1,
                gdk::Key::Up => -1,
                gdk::Key::n if ctrl => 1,
                gdk::Key::p if ctrl => -1,
                _ => return glib::Propagation::Proceed,
            };
            let cur = l.selected_row().map(|r| r.index()).unwrap_or(0);
            if let Some(r) = l.row_at_index((cur + delta).max(0)) {
                l.select_row(Some(&r));
                r.grab_focus();
            }
            glib::Propagation::Stop
        });
        dialog.add_controller(keys);
        dialog.present(Some(&win.window));
        entry.grab_focus();
        *self.palette_dialog.borrow_mut() = Some((dialog, entry, run));
    }

    /// Test hook: type into the open palette and run the selection.
    pub fn palette_test(&self, query: Option<&str>) {
        let open = self.palette_dialog.borrow().clone();
        let Some((_, entry, run)) = open else { return };
        match query {
            Some(q) => {
                entry.set_text(q);
                entry.emit_by_name::<()>("search-changed", &[]);
            }
            None => run(),
        }
    }

    fn run_palette_entry(self: &Rc<Self>, win: &Rc<Win>, e: Entry) {
        match e {
            Entry::Action(a) => {
                self.run_action(win, &a, 1);
            }
            Entry::Workspace(k) => self.select_workspace(&win.id, &k),
            Entry::Surface(s) => {
                let key = self.tree.borrow().locate_surface(s).map(|(w, ..)| w.key.clone());
                if let Some(k) = key {
                    self.select_workspace(&win.id, &k);
                    self.focus_surface(win, s);
                }
            }
            Entry::ConfigError(p) => crate::app::open_uri(&gtk::gio::File::for_path(&p).uri()),
            Entry::Custom(c) => self.run_custom(win, c),
        }
    }

    /// Runs a cmux.json command, asking for trust (project files) and
    /// confirmation (`confirm: true`) first.
    pub fn run_custom(self: &Rc<Self>, win: &Rc<Win>, c: PaletteCommand) {
        let fp = cmuxjson::fingerprint(&c);
        let trusted: Vec<String> = std::fs::read_to_string(trust_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if c.project && !trusted.contains(&fp) {
            let this = Rc::downgrade(self);
            let w = Rc::downgrade(win);
            let body = format!("“{}” comes from {}.\n\n{}", c.title, c.source.display(), describe(&c.run));
            self.ask(win, "Run Project Command?", &body, &[("cancel", "Cancel", false), ("trust", "Trust and Run", false)], move |r| {
                if r != "trust" {
                    return;
                }
                let mut t = trusted.clone();
                t.push(fp.clone());
                let _ = std::fs::create_dir_all(cmux_linux_core::state::state_dir());
                let _ = std::fs::write(trust_path(), serde_json::to_string(&t).unwrap());
                if let (Some(app), Some(win)) = (this.upgrade(), w.upgrade()) {
                    let mut c = c.clone();
                    c.project = false;
                    app.run_custom(&win, c);
                }
            });
            return;
        }
        if c.confirm {
            let this = Rc::downgrade(self);
            let w = Rc::downgrade(win);
            let c2 = c.clone();
            self.ask(win, &c.title, &describe(&c.run), &[("cancel", "Cancel", false), ("run", "Run", false)], move |r| {
                if r == "run"
                    && let (Some(app), Some(win)) = (this.upgrade(), w.upgrade())
                {
                    let mut c = c2.clone();
                    c.confirm = false;
                    c.project = false;
                    app.run_custom(&win, c);
                }
            });
            return;
        }
        // Relative paths are relative to the project folder (the parent of
        // `.cmux/` for `.cmux/cmux.json`).
        let mut base = c.source.parent().map(Path::to_path_buf).unwrap_or_default();
        if base.file_name().is_some_and(|n| n == ".cmux") {
            base.pop();
        }
        match &c.run {
            Run::Shell { command, new_tab } => {
                let target = if *new_tab { self.new_terminal_tab(win) } else { self.current_surface(win) };
                if let Some(s) = target {
                    let _ = self.server.call("send", json!({"surface": s, "text": format!("{command}\n")}));
                    self.focus_surface(win, s);
                }
            }
            Run::Agent { cli, args } => {
                if let Some(s) = self.new_terminal_tab(win) {
                    let line = std::iter::once(cli.clone()).chain(args.iter().map(|a| shell_quote(a))).collect::<Vec<_>>().join(" ");
                    let _ = self.server.call("send", json!({"surface": s, "text": format!("{line}\n")}));
                    self.focus_surface(win, s);
                }
            }
            Run::Builtin(id) => {
                let a = match id.as_str() {
                    "cmux.newTerminal" => "newSurface",
                    "cmux.newBrowser" => "openBrowser",
                    "cmux.splitRight" => "splitRight",
                    "cmux.splitDown" => "splitDown",
                    "cmux.newWorkspace" => "newTab",
                    other => other.trim_start_matches("cmux."),
                };
                self.run_action(win, a, 1);
            }
            Run::Workspace(def) => {
                if let Err(e) = self.build_workspace(win, def, &base) {
                    self.error(&format!("“{}” failed: {e}", c.title));
                }
            }
        }
    }

    fn new_terminal_tab(self: &Rc<Self>, win: &Rc<Win>) -> Option<u64> {
        let pane = self.current_pane(win)?;
        let mut p = json!({"pane": pane});
        if let Some(c) = self.current_surface(win).and_then(|s| self.surface_cwd(s)) {
            p["cwd"] = json!(c);
        }
        let v = self.server.call("new-tab", p).ok()?;
        self.refresh_now();
        v.get("surface").and_then(Value::as_u64)
    }

    /// Creates a workspace from a cmux.json definition.
    pub fn build_workspace(self: &Rc<Self>, win: &Rc<Win>, def: &WorkspaceDef, base: &Path) -> Result<(), String> {
        let resolve = |p: &Option<String>| -> Option<String> {
            p.as_ref().map(|c| {
                let c = c.strip_prefix("~/").map(|r| cmux_linux_core::state::home().join(r)).unwrap_or_else(|| PathBuf::from(c));
                if c.is_absolute() { c } else { base.join(c) }.to_string_lossy().to_string()
            })
        };
        let ws_cwd = resolve(&def.cwd);
        let created = self.server.call("create-workspace", json!({"name": def.name.clone().unwrap_or_else(|| "Workspace".into())}))?;
        let key = created.get("key").and_then(Value::as_str).unwrap_or_default().to_string();
        let mut t = json!({"key": key});
        if let Some(c) = &ws_cwd {
            t["cwd"] = json!(c);
        }
        let root = self.server.call("create-terminal", t)?;
        let root_pane = root.get("pane").and_then(Value::as_u64).ok_or("no pane")?;
        let root_surface = root.get("surface").and_then(Value::as_u64).ok_or("no surface")?;
        self.claim(win, &key);
        let mut focus = None;
        let node = def.layout.clone().unwrap_or(LayoutNode::Pane { pane: Default::default() });
        self.build_node(&node, root_pane, Some(root_surface), def, ws_cwd.as_deref(), &resolve, &mut focus)?;
        self.refresh_now();
        *win.selected.borrow_mut() = Some(key.clone());
        self.refresh_now();
        self.save_projection(win);
        if let Some(s) = focus {
            self.focus_surface(win, s);
        } else {
            self.focus_current(win);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_node(
        self: &Rc<Self>,
        node: &LayoutNode,
        pane: u64,
        placeholder: Option<u64>,
        def: &WorkspaceDef,
        ws_cwd: Option<&str>,
        resolve: &dyn Fn(&Option<String>) -> Option<String>,
        focus: &mut Option<u64>,
    ) -> Result<(), String> {
        match node {
            LayoutNode::Split { direction, split, children } => {
                // Siblings first (a chain of splits), then each child's inside.
                let dir = if direction == "vertical" { "down" } else { "right" };
                let mut panes = vec![(pane, placeholder)];
                let n = children.len().max(1);
                for i in 1..n {
                    let (prev, _) = panes[i - 1];
                    let v = self.server.call("split", json!({"pane": prev, "dir": dir}))?;
                    let s = v.get("surface").and_then(Value::as_u64).ok_or("split gave no surface")?;
                    self.refresh_now();
                    let p = self.tree.borrow().locate_surface(s).map(|(_, _, p, _)| p.id).ok_or("new pane missing")?;
                    panes.push((p, Some(s)));
                }
                // Ratios: the first child takes `split` (default an even share).
                self.refresh_now();
                if let Some(layout) = self.tree.borrow().locate_pane(pane).and_then(|(_, s, _)| s.layout.clone()) {
                    let first = split.unwrap_or(1.0 / n as f64);
                    let mut ids = Vec::new();
                    collect_splits_between(&layout, &panes.iter().map(|p| p.0).collect::<Vec<_>>(), &mut ids);
                    for (k, id) in ids.iter().enumerate() {
                        let remaining = n - k;
                        let r = if k == 0 { first } else { 1.0 / remaining as f64 };
                        self.set_split_ratio(*id, r);
                    }
                }
                for (child, (p, ph)) in children.iter().zip(panes) {
                    self.build_node(child, p, ph, def, ws_cwd, resolve, focus)?;
                }
                Ok(())
            }
            LayoutNode::Pane { pane: pd } => {
                let mut used_placeholder = false;
                for (i, sd) in pd.surfaces.iter().enumerate() {
                    let browser = sd.kind.as_deref() == Some("browser");
                    let cwd = resolve(&sd.cwd).or(ws_cwd.map(str::to_string));
                    let surface = if browser {
                        let url = crate::cef_host::normalize_url(sd.url.as_deref().unwrap_or("about:blank"));
                        self.server.call("new-browser-tab", json!({"pane": pane, "url": url}))?.get("surface").and_then(Value::as_u64)
                    } else if i == 0 && placeholder.is_some() {
                        used_placeholder = true;
                        placeholder
                    } else {
                        let mut p = json!({"pane": pane});
                        if let Some(c) = &cwd {
                            p["cwd"] = json!(c);
                        }
                        self.server.call("new-tab", p)?.get("surface").and_then(Value::as_u64)
                    };
                    let Some(s) = surface else { continue };
                    if let Some(n) = &sd.name {
                        let _ = self.server.call("rename-surface", json!({"surface": s, "name": n}));
                    }
                    if !browser {
                        let mut line = String::new();
                        if used_placeholder && i == 0 && let Some(c) = &cwd {
                            line.push_str(&format!("cd {} && ", shell_quote(c)));
                        }
                        for (k, v) in def.env.iter().chain(sd.env.iter()) {
                            line.push_str(&format!("export {k}={} && ", shell_quote(v)));
                        }
                        if let Some(cmd) = &sd.command {
                            line.push_str(cmd);
                        }
                        let line = line.trim_end_matches(" && ").to_string();
                        if !line.is_empty() {
                            let _ = self.server.call("send", json!({"surface": s, "text": format!("{line}\n")}));
                        }
                    }
                    if sd.focus {
                        *focus = Some(s);
                    }
                }
                // A pane whose first surface is a browser drops the shell
                // the split created for it.
                if let (Some(ph), false) = (placeholder, used_placeholder)
                    && !pd.surfaces.is_empty()
                {
                    self.refresh_now();
                    self.close_surface_and_terminal(ph);
                }
                Ok(())
            }
        }
    }
}

/// Split ids on the path that separates consecutive sibling panes.
fn collect_splits_between(layout: &cmux_linux_core::model::Layout, panes: &[u64], out: &mut Vec<u64>) {
    use cmux_linux_core::model::Layout;
    fn contains(l: &Layout, p: u64) -> bool {
        match l {
            Layout::Leaf { pane } => *pane == p,
            Layout::Stack { panes, .. } => panes.contains(&p),
            Layout::Split { a, b, .. } => contains(a, p) || contains(b, p),
        }
    }
    if let Layout::Split { a, b, split, .. } = layout {
        let a_has = panes.iter().any(|p| contains(a, *p));
        let b_has = panes.iter().any(|p| contains(b, *p));
        if a_has && b_has {
            if let Some(id) = split {
                out.push(*id);
            }
            collect_splits_between(b, panes, out);
        } else if a_has {
            collect_splits_between(a, panes, out);
        } else if b_has {
            collect_splits_between(b, panes, out);
        }
    }
}

fn describe(r: &Run) -> String {
    match r {
        Run::Shell { command, .. } => format!("Runs: {command}"),
        Run::Agent { cli, args } => format!("Starts: {cli} {}", args.join(" ")),
        Run::Workspace(w) => format!("Creates workspace “{}”", w.name.clone().unwrap_or_default()),
        Run::Builtin(id) => format!("Runs {id}"),
    }
}

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
