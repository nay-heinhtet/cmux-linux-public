//! Browser extras (Mac `toggleBrowserFocusMode`, `toggleBrowserDesignMode`,
//! `toggleReactGrab`, `BrowserScreenshot`, `BrowserPanel+MoveTabToNewWorkspace`).

use crate::app::App;
use crate::i18n::tr;
use crate::window::Win;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::rc::Rc;

/// Element picker in the page: hover outlines, click resolves with the
/// element's tag, selector, text, outer HTML and React component (from the
/// fiber the React DOM renderer attaches), Escape cancels.
const REACT_GRAB_JS: &str = r#"new Promise((resolve) => {
  const box = document.createElement('div');
  box.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;border:2px solid #3584e4;background:rgba(53,132,228,.12);border-radius:3px';
  document.documentElement.appendChild(box);
  const sel = (el) => { const p = []; while (el && el.nodeType === 1 && p.length < 5) { let s = el.tagName.toLowerCase(); if (el.id) { p.unshift(s + '#' + el.id); break; } if (el.classList.length) s += '.' + [...el.classList].slice(0, 2).join('.'); p.unshift(s); el = el.parentElement; } return p.join(' > '); };
  const comp = (el) => { for (const k in el) { if (k.startsWith('__reactFiber$') || k.startsWith('__reactInternalInstance$')) { let f = el[k]; while (f) { const t = f.type; if (typeof t === 'function' || (t && typeof t === 'object')) { const n = t.displayName || t.name || (t.render && (t.render.displayName || t.render.name)); if (n) { const src = f._debugSource; return n + (src ? ' (' + src.fileName + ':' + src.lineNumber + ')' : ''); } } f = f.return; } } } return null; };
  const move = (e) => { const r = e.target.getBoundingClientRect(); Object.assign(box.style, {left: r.left + 'px', top: r.top + 'px', width: r.width + 'px', height: r.height + 'px'}); };
  const done = (v) => { document.removeEventListener('mousemove', move, true); document.removeEventListener('click', click, true); document.removeEventListener('keydown', key, true); box.remove(); resolve(v); };
  const click = (e) => { e.preventDefault(); e.stopPropagation(); const el = e.target; const c = comp(el); done(JSON.stringify({component: c, selector: sel(el), text: (el.innerText || '').slice(0, 200), html: el.outerHTML.slice(0, 2000)})); };
  const key = (e) => { if (e.key === 'Escape') done(''); };
  document.addEventListener('mousemove', move, true); document.addEventListener('click', click, true); document.addEventListener('keydown', key, true);
})"#;

/// What React Grab copies (Mac copies the element context for an agent).
pub fn grab_text(v: &Value) -> String {
    let mut s = String::new();
    if let Some(c) = v["component"].as_str() {
        s.push_str(&format!("React component: {c}\n"));
    }
    s.push_str(&format!("Selector: {}\n", v["selector"].as_str().unwrap_or("")));
    if let Some(t) = v["text"].as_str().filter(|t| !t.trim().is_empty()) {
        s.push_str(&format!("Text: {}\n", t.trim()));
    }
    s.push_str(&format!("HTML:\n{}\n", v["html"].as_str().unwrap_or("")));
    s
}

fn screenshot_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("CMUX_LINUX_SCREENSHOT_DIR") {
        return d.into();
    }
    let pics = std::process::Command::new("xdg-user-dir").arg("PICTURES").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|s| !s.is_empty());
    std::path::PathBuf::from(pics.unwrap_or_else(|| cmux_linux_core::state::home().join("Pictures").display().to_string())).join("cmux")
}

impl App {
    fn browser_target(&self, win: &Win) -> Option<(Rc<crate::cef_host::BrowserView>, String)> {
        let v = self.current_browser(win)?;
        let t = v.target.borrow().clone();
        if t.is_none() {
            eprintln!("cmux-linux: browser page has no DevTools target yet");
        }
        Some((v, t?))
    }

    pub fn browser_focus_mode(&self, win: &Rc<Win>) {
        if let Some(v) = self.current_browser(win) {
            let on = v.toggle_focus_mode();
            eprintln!("cmux-linux: browser focus mode {on}");
        }
    }

    pub fn browser_design_mode(&self, win: &Rc<Win>) {
        if let Some(v) = self.current_browser(win) {
            v.run_js("document.designMode = document.designMode === 'on' ? 'off' : 'on'; console.log('cmux design mode', document.designMode);");
        }
    }

    /// Runs a page call off the main thread and hands the result back.
    fn cdp(&self, target: String, method: &'static str, params: Value, timeout: u64, done: impl FnOnce(Result<Value, String>) + 'static) {
        let Some(port) = crate::cef_host::port() else { return done(Err("no DevTools port".into())) };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(crate::cef_host::cdp_page_call(port, &target, method, params, timeout));
        });
        glib::spawn_future_local(async move {
            if let Ok(r) = rx.recv().await {
                done(r);
            }
        });
    }

    pub fn browser_react_grab(self: &Rc<Self>, win: &Rc<Win>) {
        let Some((_, t)) = self.browser_target(win) else { return };
        win.toasts.add_toast(adw::Toast::new(&tr("Click an element to copy it (Esc cancels)")));
        let w = win.clone();
        self.cdp(t, "Runtime.evaluate", json!({"expression": REACT_GRAB_JS, "awaitPromise": true, "returnByValue": true}), 300, move |r| {
            let text = r.ok().and_then(|v| v["result"]["value"].as_str().map(str::to_string)).unwrap_or_default();
            let Ok(v) = serde_json::from_str::<Value>(&text) else { return };
            let out = grab_text(&v);
            if let Some(d) = gdk::Display::default() {
                d.clipboard().set_text(&out);
            }
            eprintln!("cmux-linux: react grab copied {}", out.lines().next().unwrap_or(""));
            w.toasts.add_toast(adw::Toast::new(&format!("{} {}", tr("Copied"), v["component"].as_str().or(v["selector"].as_str()).unwrap_or(""))));
        });
    }

    /// Saves a PNG of the page and copies it to the clipboard.
    pub fn browser_screenshot(self: &Rc<Self>, win: &Rc<Win>) {
        let Some((_, t)) = self.browser_target(win) else { return };
        let w = win.clone();
        self.cdp(t, "Page.captureScreenshot", json!({"format": "png"}), 20, move |r| {
            let data = match r {
                Ok(v) => v["data"].as_str().map(str::to_string),
                Err(e) => {
                    eprintln!("cmux-linux: browser screenshot failed: {e}");
                    w.toasts.add_toast(adw::Toast::new(&format!("{}: {e}", tr("Screenshot failed"))));
                    return;
                }
            };
            let Some(bytes) = data.and_then(|d| glib::base64_decode(&d).into()) else { return };
            let dir = screenshot_dir();
            let _ = std::fs::create_dir_all(&dir);
            let name = glib::DateTime::now_local().ok().and_then(|d| d.format("cmux-browser-%Y%m%d-%H%M%S.png").ok()).map(|s| s.to_string()).unwrap_or_else(|| "cmux-browser.png".into());
            let path = dir.join(name);
            if std::fs::write(&path, &bytes).is_ok() {
                if let (Some(d), Ok(tex)) = (gdk::Display::default(), gdk::Texture::from_bytes(&glib::Bytes::from(&bytes))) {
                    d.clipboard().set_texture(&tex);
                }
                eprintln!("cmux-linux: browser screenshot {}", path.display());
                w.toasts.add_toast(adw::Toast::new(&format!("{} {}", tr("Screenshot saved to"), path.display())));
            }
        });
    }

    /// Moves the current browser tab into a new workspace (server
    /// `move-tab-to-workspace` without a destination).
    pub fn browser_move_to_new_workspace(self: &Rc<Self>, win: &Rc<Win>) {
        let Some(s) = self.current_surface(win) else { return };
        if self.current_browser(win).is_none() {
            return;
        }
        let before: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        if let Err(e) = self.server.call("move-tab-to-workspace", json!({"surface": s})) {
            return self.error(&format!("Move failed: {e}"));
        }
        self.refresh_now();
        let new = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).find(|k| !before.contains(k));
        if let Some(k) = new {
            win.claims.borrow_mut().push(k.clone());
            self.refresh_now();
            self.select_workspace(&win.id, &k);
        }
    }

    /// Test hook: evaluates JavaScript on the current page and logs the value.
    pub fn browser_eval_log(self: &Rc<Self>, win: &Rc<Win>, js: &str) {
        let Some((_, t)) = self.browser_target(win) else { return };
        self.cdp(t, "Runtime.evaluate", json!({"expression": js, "returnByValue": true}), 10, |r| {
            eprintln!("cmux-linux: bx-eval {}", r.map(|v| v["result"]["value"].to_string()).unwrap_or_else(|e| e));
        });
    }

    pub fn browser_extras_menu(&self) -> gio::MenuModel {
        let m = gio::Menu::new();
        m.append(Some(&tr("Take Screenshot")), Some("bx.browser-screenshot"));
        m.append(Some(&tr("React Grab")), Some("bx.browser-react-grab"));
        m.append(Some(&tr("Design Mode")), Some("bx.browser-design-mode"));
        m.append(Some(&tr("Focus Mode")), Some("bx.browser-focus-mode"));
        m.append(Some(&tr("Move Tab to New Workspace")), Some("bx.browser-move-new-workspace"));
        m.upcast()
    }

    pub fn register_browser_extras(self: &Rc<Self>) {
        let mut ex = self.extra_actions.borrow_mut();
        ex.insert("toggleBrowserFocusMode".into(), Rc::new(|app, win, _| app.browser_focus_mode(win)));
        ex.insert("toggleBrowserDesignMode".into(), Rc::new(|app, win, _| app.browser_design_mode(win)));
        ex.insert("toggleReactGrab".into(), Rc::new(|app, win, _| app.browser_react_grab(win)));
    }
}

/// Window actions behind the toolbar menu.
pub fn install_window_actions(app: &Rc<App>, win: &Rc<Win>) {
    let group = gio::SimpleActionGroup::new();
    type F = fn(&Rc<App>, &Rc<Win>);
    let items: [(&str, F); 5] = [
        ("browser-screenshot", |a, w| a.browser_screenshot(w)),
        ("browser-react-grab", |a, w| a.browser_react_grab(w)),
        ("browser-design-mode", |a, w| a.browser_design_mode(w)),
        ("browser-focus-mode", |a, w| a.browser_focus_mode(w)),
        ("browser-move-new-workspace", |a, w| a.browser_move_to_new_workspace(w)),
    ];
    for (name, f) in items {
        let act = gio::SimpleAction::new(name, None);
        let (aw, ww) = (Rc::downgrade(app), Rc::downgrade(win));
        act.connect_activate(move |_, _| {
            if let (Some(a), Some(w)) = (aw.upgrade(), ww.upgrade()) {
                f(&a, &w);
            }
        });
        group.add_action(&act);
    }
    win.window.insert_action_group("bx", Some(&group));
}

#[cfg(test)]
mod tests {
    #[test]
    fn grab_text_lists_component_first() {
        let v = serde_json::json!({"component": "Button (src/App.jsx:12)", "selector": "div > button.primary", "text": "Save", "html": "<button>Save</button>"});
        let t = super::grab_text(&v);
        assert!(t.starts_with("React component: Button (src/App.jsx:12)\nSelector: div > button.primary\nText: Save\n"));
    }
}
