//! The math pane: a loopback web server that serves the viewer page
//! (KaTeX + Markdown, embedded in the binary) and the data it shows, and the
//! action that opens it in a browser split.
//!
//! The page lives in `assets/math`. Browser splits already survive restarts,
//! show in `cmux pane list` and accept `cmux browser` commands, so the pane
//! is a normal browser tab pointing at this server.
//!
//! Safety: the server binds 127.0.0.1 only, rejects other `Host` headers (DNS
//! rebinding), needs a secret token for every `/api` call, and reads only
//! inside the allowed roots.

use crate::app::App;
use crate::window::Win;
use gtk::prelude::GtkWindowExt;
use cmux_linux_core::{mathview, state};
use include_dir::{Dir, include_dir};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;

static ASSETS: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets/math");
const PREFERRED_PORT: u16 = 47821;

struct Server {
    port: u16,
    token: String,
}

static SERVER: OnceLock<Server> = OnceLock::new();

/// Folders the pane may read: the home folder and `CMUX_LINUX_MATH_ROOTS` (colon-separated, default `/mnt/shared`).
fn roots() -> Vec<PathBuf> {
    let extra = std::env::var("CMUX_LINUX_MATH_ROOTS").unwrap_or_else(|_| "/mnt/shared".into());
    let mut r = vec![state::home()];
    r.extend(extra.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    r
}

/// Where Claude Code keeps chats; `CMUX_LINUX_MATH_PROJECTS` overrides it (used by tests).
fn projects_root() -> PathBuf {
    std::env::var_os("CMUX_LINUX_MATH_PROJECTS").map(PathBuf::from).unwrap_or_else(|| state::home().join(".claude/projects"))
}

/// The secret that every `/api` call must carry. Kept in a private file so a page restored
/// after a restart still works.
fn load_token() -> String {
    let path = state::state_dir().join("math-token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        if t.trim().len() >= 32 {
            return t.trim().to_string();
        }
    }
    let t = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let _ = std::fs::create_dir_all(state::state_dir());
    if std::fs::write(&path, &t).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    t
}

/// Starts the server on first use and returns `(port, token)`.
fn ensure_server() -> Option<(u16, &'static str)> {
    if let Some(s) = SERVER.get() {
        return Some((s.port, &s.token));
    }
    let listener = TcpListener::bind(("127.0.0.1", PREFERRED_PORT)).or_else(|_| TcpListener::bind(("127.0.0.1", 0))).ok()?;
    let port = listener.local_addr().ok()?.port();
    let s = SERVER.get_or_init(|| Server { port, token: load_token() });
    // Another thread may have won the race; only the winner serves.
    if s.port == port {
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = handle(conn);
                });
            }
        });
    }
    Some((s.port, &s.token))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = if b[i] == b'%' && i + 3 <= b.len() { std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) } else { None };
        match (b[i], hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(s: &str) -> String {
    s.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-_.~/".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect()
}

fn query(q: &str) -> std::collections::HashMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "woff2" => "font/woff2",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn respond(conn: &mut TcpStream, code: u16, ctype: &str, no_store: bool, body: &[u8]) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let cache = if no_store { "no-store" } else { "max-age=300" };
    write!(conn, "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n", body.len())?;
    conn.write_all(body)
}

fn json_reply(conn: &mut TcpStream, code: u16, v: Value) -> std::io::Result<()> {
    respond(conn, code, "application/json", true, v.to_string().as_bytes())
}

fn mtime_secs(p: &std::path::Path) -> f64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn handle(mut conn: TcpStream) -> std::io::Result<()> {
    conn.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16384 {
        let n = conn.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let port = SERVER.get().map(|s| s.port).unwrap_or(0);
    let host_ok = lines.filter_map(|l| l.split_once(':')).any(|(k, v)| k.eq_ignore_ascii_case("host") && matches!(v.trim(), h if h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")));
    if method != "GET" || !host_ok {
        return respond(&mut conn, 403, "text/plain", true, b"forbidden");
    }
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let path = percent_decode(path);
    if let Some(api) = path.strip_prefix("/api/") {
        return api_call(&mut conn, api, &query(q));
    }
    let name = match path.trim_start_matches('/') {
        "" => "index.html",
        p => p,
    };
    if name.contains("..") {
        return respond(&mut conn, 400, "text/plain", true, b"bad path");
    }
    match ASSETS.get_file(name) {
        Some(f) => respond(&mut conn, 200, mime(name), false, f.contents()),
        None => respond(&mut conn, 404, "text/plain", true, b"not found"),
    }
}

fn api_call(conn: &mut TcpStream, api: &str, q: &std::collections::HashMap<String, String>) -> std::io::Result<()> {
    let token = SERVER.get().map(|s| s.token.as_str()).unwrap_or("");
    if q.get("k").map(String::as_str) != Some(token) || token.is_empty() {
        return json_reply(conn, 403, json!({"error": "bad token"}));
    }
    // A chat is picked by explicit file, else the newest transcript for a working folder.
    let file: Option<PathBuf> = match q.get("file").filter(|f| !f.is_empty()) {
        Some(f) => Some(PathBuf::from(f)),
        None if matches!(api, "transcript" | "mtime") => mathview::latest_transcript(&projects_root(), q.get("cwd").map(String::as_str).unwrap_or("")),
        None => None,
    };
    let Some(file) = file.filter(|f| f.is_file() && mathview::allowed(f, &roots())) else {
        return json_reply(conn, 404, json!({"error": "file not found or not allowed"}));
    };
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match api {
        "mtime" => json_reply(conn, 200, json!({"mtime": mtime_secs(&file), "name": name})),
        "md" => match std::fs::read_to_string(&file) {
            Ok(text) => json_reply(conn, 200, json!({"mtime": mtime_secs(&file), "name": name, "text": text})),
            Err(e) => json_reply(conn, 404, json!({"error": e.to_string()})),
        },
        "transcript" => match std::fs::read_to_string(&file) {
            Ok(text) => json_reply(conn, 200, json!({"mtime": mtime_secs(&file), "name": name, "turns": mathview::turns(&text, q.get("tools").is_some_and(|t| t == "1"))})),
            Err(e) => json_reply(conn, 404, json!({"error": e.to_string()})),
        },
        _ => json_reply(conn, 404, json!({"error": "unknown call"})),
    }
}

/// What the pane shows.
enum Source<'a> {
    /// The newest chat for a working folder (follows new sessions).
    Follow(Option<&'a str>),
    /// One chat transcript.
    Chat(&'a str),
    /// One Markdown file.
    Markdown(&'a str),
}

fn page_url(port: u16, token: &str, src: &Source) -> String {
    let base = format!("http://127.0.0.1:{port}/?k={token}");
    match src {
        Source::Markdown(f) => format!("{base}&md={}", percent_encode(f)),
        Source::Chat(f) => format!("{base}&chat={}", percent_encode(f)),
        Source::Follow(Some(c)) => format!("{base}&follow=1&cwd={}", percent_encode(c)),
        Source::Follow(None) => format!("{base}&follow=1"),
    }
}

impl App {
    /// The surface of a math pane in this window's selected workspace, if one is open.
    fn math_pane_surface(&self, win: &Win) -> Option<u64> {
        let port = SERVER.get()?.port;
        let prefix = format!("http://127.0.0.1:{port}/");
        let key = win.selected.borrow().clone()?;
        let tree = self.tree.borrow();
        let ws = tree.workspaces.iter().find(|w| w.key == key)?;
        ws.screens.iter().flat_map(|s| s.panes.iter()).flat_map(|p| p.tabs.iter()).find(|t| !t.dead && t.url.as_deref().is_some_and(|u| u.starts_with(&prefix))).map(|t| t.surface)
    }

    fn open_math(self: &Rc<Self>, win: &Rc<Win>, make: impl Fn(Option<&str>) -> String, focus_it: bool) {
        let Some((port, token)) = ensure_server() else { return self.error("Math pane: could not start its local server") };
        if let Some(existing) = self.math_pane_surface(win) {
            if focus_it {
                self.focus_surface(win, existing);
            }
            return;
        }
        let prev = self.current_surface(win);
        let cwd = prev.and_then(|s| self.surface_cwd(s));
        let src = make(cwd.as_deref());
        let url = page_url_from(port, token, &src);
        self.split_browser(win, "right", &url);
        // The new pane takes focus; an automatic opening must not steal the keyboard.
        if !focus_it {
            if let Some(p) = prev {
                self.focus_surface(win, p);
            }
        }
    }

    /// Opens the math pane to the right of the current pane: a Markdown file when `file`
    /// is given, otherwise the whole conversation of the Claude Code session in this folder.
    /// If the workspace already has one, it is focused instead.
    pub fn open_math_pane(self: &Rc<Self>, win: &Rc<Win>, file: Option<&str>) {
        let file = file.filter(|f| !f.is_empty()).map(|f| std::fs::canonicalize(f).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| f.to_string()));
        self.open_math(win, |cwd| match &file {
            Some(f) => format!("md\t{f}"),
            None => format!("follow\t{}", cwd.unwrap_or("")),
        }, true);
    }

    /// Watches the newest Claude Code transcript and opens the math pane (without taking focus)
    /// the first time a reply contains a formula, once per window and chat.
    pub fn start_math_watch(self: &Rc<Self>) {
        struct Watch {
            path: Option<PathBuf>,
            offset: u64,
            opened: std::collections::HashSet<(String, PathBuf)>,
        }
        let st = Rc::new(std::cell::RefCell::new(Watch { path: None, offset: 0, opened: Default::default() }));
        let weak = Rc::downgrade(self);
        gtk::glib::timeout_add_seconds_local(1, move || {
            let Some(app) = weak.upgrade() else { return gtk::glib::ControlFlow::Break };
            if !app.cfg().bool("app.mathPaneAuto") {
                return gtk::glib::ControlFlow::Continue;
            }
            let Some(path) = mathview::latest_transcript(&projects_root(), "") else { return gtk::glib::ControlFlow::Continue };
            let Ok(len) = std::fs::metadata(&path).map(|m| m.len()) else { return gtk::glib::ControlFlow::Continue };
            let mut w = st.borrow_mut();
            match &w.path {
                // First sight of a chat: skip what is already in it.
                None => {
                    w.path = Some(path);
                    w.offset = len;
                    return gtk::glib::ControlFlow::Continue;
                }
                // A chat that started after launch: read it from the beginning.
                Some(p) if *p != path => {
                    w.path = Some(path);
                    w.offset = 0;
                }
                _ => {}
            }
            if len < w.offset {
                w.offset = len;
            }
            if len == w.offset {
                return gtk::glib::ControlFlow::Continue;
            }
            let Some(chunk) = read_new_lines(w.path.as_ref().unwrap(), w.offset, len) else { return gtk::glib::ControlFlow::Continue };
            w.offset += chunk.len() as u64;
            let found = mathview::turns(&chunk, false).iter().any(|t| t["role"] == "assistant" && t["text"].as_str().is_some_and(mathview::has_math));
            if !found {
                return gtk::glib::ControlFlow::Continue;
            }
            let chat = w.path.clone().unwrap();
            let win = {
                let wins = app.windows.borrow();
                wins.iter().find(|x| x.window.is_active()).or(wins.first()).cloned()
            };
            let Some(win) = win else { return gtk::glib::ControlFlow::Continue };
            if w.opened.insert((win.id.clone(), chat.clone())) {
                drop(w);
                let chat = chat.to_string_lossy().into_owned();
                app.open_math(&win, |_| format!("chat\t{chat}"), false);
            }
            gtk::glib::ControlFlow::Continue
        });
    }
}

/// `kind\tvalue` (see `open_math`) to a page address.
fn page_url_from(port: u16, token: &str, src: &str) -> String {
    let (kind, v) = src.split_once('\t').unwrap_or(("follow", ""));
    let source = match kind {
        "md" => Source::Markdown(v),
        "chat" => Source::Chat(v),
        _ => Source::Follow(Some(v).filter(|c| !c.is_empty())),
    };
    page_url(port, token, &source)
}

/// The complete lines in `path` between `from` and `to` (a half-written last line waits for the next look).
fn read_new_lines(path: &std::path::Path, from: u64, to: u64) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = vec![0u8; (to - from).min(8 << 20) as usize];
    f.read_exact(&mut buf).ok()?;
    let end = buf.iter().rposition(|b| *b == b'\n')? + 1;
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_round_trip() {
        let s = "/home/o/my file & más.md";
        assert_eq!(percent_decode(&percent_encode(s)), s);
        assert_eq!(percent_decode("a%2Fb+c%"), "a/b c%");
        assert_eq!(percent_decode("100%zz"), "100%zz");
    }

    #[test]
    fn page_url_shapes() {
        assert_eq!(page_url(1, "t", &Source::Follow(Some("/a b"))), "http://127.0.0.1:1/?k=t&follow=1&cwd=/a%20b");
        assert_eq!(page_url(1, "t", &Source::Markdown("/x.md")), "http://127.0.0.1:1/?k=t&md=/x.md");
        assert_eq!(page_url_from(1, "t", "chat\t/c.jsonl"), "http://127.0.0.1:1/?k=t&chat=/c.jsonl");
        assert_eq!(page_url_from(1, "t", "follow\t"), "http://127.0.0.1:1/?k=t&follow=1");
    }

    #[test]
    fn read_new_lines_waits_for_a_complete_line() {
        let p = std::env::temp_dir().join(format!("cmux-math-lines-{}", std::process::id()));
        std::fs::write(&p, "one\ntwo\nthr").unwrap();
        assert_eq!(read_new_lines(&p, 0, 11).as_deref(), Some("one\ntwo\n"));
        assert_eq!(read_new_lines(&p, 8, 11), None);
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn every_viewer_file_is_embedded() {
        for f in ["index.html", "app.js", "style.css", "vendor/marked.umd.js", "vendor/purify.min.js", "vendor/katex/katex.min.js", "vendor/katex/katex.min.css"] {
            assert!(ASSETS.get_file(f).is_some(), "missing {f}");
        }
    }
}
