//! In-process Chromium (CEF) browser host.
//!
//! Each canonical browser tab in the server tree gets one windowless CEF
//! browser. Frames from `on_paint` are shown in a `gtk::Picture`; GTK input
//! is forwarded to CEF. CEF's DevTools endpoint (loopback only) and each
//! tab's target id are registered with `register-browser-provider`, so the
//! server, the CLI and agents can script the same page.

use cef::*;
use cmux_linux_core::browser_keys;
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::rc::Rc;

type CmuxApp = crate::app::App;

pub struct BrowserView {
    pub tab_id: String,
    pub root: gtk::Box,
    picture: gtk::Picture,
    entry: gtk::Entry,
    back: gtk::Button,
    forward: gtk::Button,
    pub browser: RefCell<Option<Browser>>,
    size: Cell<(i32, i32)>,
    scale: Cell<i32>,
    pub target: RefCell<Option<String>>,
    pub pending_url: RefCell<Option<String>>,
    pub url: RefCell<String>,
    pub title: RefCell<String>,
    pub zoom: Cell<f64>,
    /// Server surface id, for reporting the grid with `resize-surface`.
    pub surface: Cell<u64>,
    reported: Cell<(i32, i32)>,
}

thread_local! {
    /// Terminal cell size in px, as reported to the server (`set-cell-pixels`).
    pub static CELL: Cell<(i32, i32)> = const { Cell::new((9, 18)) };
    static VIEWS: RefCell<HashMap<String, Rc<BrowserView>>> = RefCell::new(HashMap::new());
    static STATE: RefCell<Option<HostState>> = const { RefCell::new(None) };
}

struct HostState {
    port: u16,
    provider: Option<cmux::raw::Client>,
    session: String,
}

fn view(tab: &str) -> Option<Rc<BrowserView>> {
    VIEWS.with(|v| v.borrow().get(tab).cloned())
}

/// Call first thing in `main`: runs CEF subprocesses (renderer, GPU...).
/// Returns when this is the browser process.
pub fn run_subprocess_if_needed() {
    if !std::env::args().any(|a| a.starts_with("--type=")) {
        return;
    }
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let mut app = HostApp::new();
    let code = execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    std::process::exit(code.max(0));
}

wrap_app! {
    struct HostApp;
    impl App {
        fn on_before_command_line_processing(&self, _process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            if let Some(cl) = command_line {
                // Windowless only: no native windows, software compositing,
                // and never prompt the desktop keyring.
                cl.append_switch_with_value(Some(&"ozone-platform".into()), Some(&"headless".into()));
                cl.append_switch(Some(&"disable-gpu".into()));
                cl.append_switch(Some(&"disable-gpu-compositing".into()));
                cl.append_switch_with_value(Some(&"password-store".into()), Some(&"basic".into()));
                cl.append_switch(Some(&"use-mock-keychain".into()));
            }
        }
    }
}

wrap_render_handler! {
    struct Render { tab: String }
    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            let (w, h) = view(&self.tab).map(|v| v.size.get()).unwrap_or((800, 600));
            if let Some(r) = rect {
                *r = Rect { x: 0, y: 0, width: w.max(1), height: h.max(1) };
            }
        }
        fn screen_info(&self, _browser: Option<&mut Browser>, info: Option<&mut ScreenInfo>) -> ::std::os::raw::c_int {
            let scale = view(&self.tab).map(|v| v.scale.get()).unwrap_or(1);
            if let Some(i) = info {
                i.device_scale_factor = scale as f32;
                return 1;
            }
            0
        }
        fn on_paint(&self, _browser: Option<&mut Browser>, type_: PaintElementType, _dirty: Option<&[Rect]>, buffer: *const u8, width: ::std::os::raw::c_int, height: ::std::os::raw::c_int) {
            if type_ != PaintElementType::from(sys::cef_paint_element_type_t::PET_VIEW) || width <= 0 || height <= 0 {
                return;
            }
            let Some(v) = view(&self.tab) else { return };
            let len = (width * height * 4) as usize;
            let bytes = glib::Bytes::from(unsafe { std::slice::from_raw_parts(buffer, len) });
            let tex = gdk::MemoryTexture::new(width, height, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, (width * 4) as usize);
            v.picture.set_paintable(Some(&tex));
        }
    }
}

wrap_display_handler! {
    struct Display { tab: String }
    impl DisplayHandler {
        fn on_address_change(&self, _browser: Option<&mut Browser>, frame: Option<&mut Frame>, url: Option<&CefString>) {
            let main = frame.map(|f| f.is_main() != 0).unwrap_or(true);
            if let (true, Some(v), Some(u)) = (main, view(&self.tab), url) {
                let u = u.to_string();
                if !v.entry.has_focus() && !u.starts_with("about:blank#cmux-tab=") {
                    v.entry.set_text(&u);
                }
                *v.url.borrow_mut() = u;
            }
        }
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let (Some(v), Some(t)) = (view(&self.tab), title) {
                *v.title.borrow_mut() = t.to_string();
            }
        }
    }
}

wrap_load_handler! {
    struct Load { tab: String }
    impl LoadHandler {
        fn on_loading_state_change(&self, _browser: Option<&mut Browser>, _is_loading: ::std::os::raw::c_int, can_go_back: ::std::os::raw::c_int, can_go_forward: ::std::os::raw::c_int) {
            if let Some(v) = view(&self.tab) {
                v.back.set_sensitive(can_go_back != 0);
                v.forward.set_sensitive(can_go_forward != 0);
            }
        }
    }
}

wrap_life_span_handler! {
    struct Life { tab: String }
    impl LifeSpanHandler {
        // Pop-ups open in the same tab (the Mac app opens them in-pane).
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>
        ) -> ::std::os::raw::c_int {
            if let (Some(b), Some(u)) = (browser, target_url)
                && let Some(f) = b.main_frame()
            {
                f.load_url(Some(u));
            }
            1
        }
    }
}

wrap_client! {
    struct HostClient { render: RenderHandler, display: DisplayHandler, load: LoadHandler, life: LifeSpanHandler }
    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
    }
}

/// Directory holding libcef.so and its resources, found from this process.
fn cef_dir() -> Option<std::path::PathBuf> {
    if let Ok(d) = std::env::var("CMUX_LINUX_CEF_DIR") {
        return Some(d.into());
    }
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    maps.lines()
        .find_map(|l| l.split_whitespace().last().filter(|p| p.ends_with("/libcef.so")).map(std::path::PathBuf::from))
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

pub fn profile_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| cmux_linux_core::state::home().join(".local/share"))
        .join("cmux-linux/cef-profile")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(9333)
}

/// Starts CEF once, on first use. Returns false when it cannot start, which
/// includes a system without a usable sandbox: pages never run unsandboxed.
pub fn ensure_started(session: &str) -> bool {
    if STATE.with(|s| s.borrow().is_some()) {
        return true;
    }
    if !crate::sandbox::available() {
        return false;
    }
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let port = free_port();
    let profile = profile_dir();
    let _ = std::fs::create_dir_all(&profile);
    let dir = cef_dir().unwrap_or_default();
    let exe = crate::self_exe();
    let settings = Settings {
        no_sandbox: 0,
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        remote_debugging_port: port as i32,
        root_cache_path: profile.to_string_lossy().as_ref().into(),
        cache_path: profile.join("Default").to_string_lossy().as_ref().into(),
        persist_session_cookies: 1,
        browser_subprocess_path: exe.as_str().into(),
        resources_dir_path: dir.to_string_lossy().as_ref().into(),
        locales_dir_path: dir.join("locales").to_string_lossy().as_ref().into(),
        log_severity: LogSeverity::from(if std::env::var_os("CMUX_LINUX_CEF_VERBOSE").is_some() { sys::cef_log_severity_t::LOGSEVERITY_VERBOSE } else { sys::cef_log_severity_t::LOGSEVERITY_ERROR }),
        ..Default::default()
    };
    let mut app = HostApp::new();
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        eprintln!("cmux-linux: CEF failed to initialize");
        return false;
    }
    glib::timeout_add_local(std::time::Duration::from_millis(8), || {
        if STATE.with(|s| s.borrow().is_none()) {
            return glib::ControlFlow::Break;
        }
        do_message_loop_work();
        glib::ControlFlow::Continue
    });
    // Cookies (including session cookies) reach disk every 15 s even if the
    // app is killed; a normal quit flushes them at once.
    glib::timeout_add_local(std::time::Duration::from_secs(15), || {
        if STATE.with(|s| s.borrow().is_none()) {
            return glib::ControlFlow::Break;
        }
        flush_cookies();
        glib::ControlFlow::Continue
    });
    STATE.with(|s| *s.borrow_mut() = Some(HostState { port, provider: None, session: session.into() }));
    true
}

pub fn flush_cookies() {
    if let Some(m) = cookie_manager_get_global_manager(None) {
        m.flush_store(None);
    }
    // SSH workspaces keep their own profiles.
    let contexts: Vec<RequestContext> = CONTEXTS.with(|m| m.borrow().values().map(|(c, _)| c.clone()).collect());
    for c in contexts {
        if let Some(m) = c.cookie_manager(None) {
            m.flush_store(None);
        }
    }
}

/// Flushes the profile and shuts CEF down (on quit).
pub fn shutdown() {
    if STATE.with(|s| s.borrow().is_none()) {
        return;
    }
    flush_cookies();
    let views: Vec<Rc<BrowserView>> = VIEWS.with(|m| m.borrow_mut().drain().map(|(_, v)| v).collect());
    for v in &views {
        if let Some(h) = v.host() {
            h.close_browser(1);
        }
    }
    // Let the flush and the closes complete.
    let until = std::time::Instant::now() + std::time::Duration::from_millis(600);
    while std::time::Instant::now() < until {
        do_message_loop_work();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for v in views {
        v.browser.borrow_mut().take();
    }
    STATE.with(|s| s.borrow_mut().take());
    cef::shutdown();
}

pub fn port() -> Option<u16> {
    STATE.with(|s| s.borrow().as_ref().map(|s| s.port))
}

/// GET a DevTools JSON endpoint on the loopback port.
fn devtools_get_blocking(port: u16, path: &str) -> Option<Value> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(std::time::Duration::from_millis(800))).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").ok()?;
    // Read until the body named by Content-Length is complete; Chromium may
    // keep the connection open, so a read-to-end would only time out.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if let Some(h) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..h]).to_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)));
            if let Some(len) = len
                && buf.len() >= h + 4 + len
            {
                return serde_json::from_slice(&buf[h + 4..h + 4 + len]).ok();
            }
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let h = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    serde_json::from_slice(&buf[h + 4..]).ok()
}

/// DevTools HTTP requests are answered on CEF's UI thread, which is this
/// GTK main thread, so they must be made from a worker and awaited.
async fn devtools_get(path: &str) -> Option<Value> {
    let port = port()?;
    let (tx, rx) = async_channel::bounded(1);
    let path = path.to_string();
    std::thread::spawn(move || {
        let _ = tx.send_blocking(devtools_get_blocking(port, &path));
    });
    rx.recv().await.ok().flatten()
}

/// Sends CDP commands to one page target on a worker thread and returns
/// the replies (in order). Used for things the server's own CDP session
/// does not cover.
pub async fn cdp(target: &str, commands: Vec<Value>) -> Vec<Value> {
    let Some(port) = port() else { return vec![] };
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{target}");
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Ok((mut ws, _)) = tungstenite::connect(url.as_str()) {
            for (i, mut c) in commands.into_iter().enumerate() {
                c["id"] = json!(i + 1);
                if ws.send(tungstenite::Message::text(c.to_string())).is_err() {
                    break;
                }
                // Skip events until the matching reply.
                loop {
                    match ws.read() {
                        Ok(tungstenite::Message::Text(t)) => {
                            let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                            if v.get("id").and_then(Value::as_u64) == Some(i as u64 + 1) {
                                out.push(v);
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
            }
            let _ = ws.close(None);
        }
        let _ = tx.send_blocking(out);
    });
    rx.recv().await.unwrap_or_default()
}

/// The server's CDP session sizes pages from its cell grid
/// (`Emulation.setDeviceMetricsOverride`). This app draws the real pane
/// size, so it clears that override for its own pages.
///
/// Emulation state is per DevTools session, so `clearDeviceMetricsOverride`
/// from this app's session cannot touch the server's. Setting an override
/// from a second session replaces it, and Chromium drops that override when
/// the session closes, which leaves the page at the view's real size.
pub fn clear_metrics_override(tab_id: &str) {
    let tab = tab_id.to_string();
    glib::spawn_future_local(async move {
        for delay in [0u64, 400, 1500] {
            glib::timeout_future(std::time::Duration::from_millis(delay)).await;
            let Some(v) = view(&tab) else { return };
            let Some(target) = v.target.borrow().clone() else { return };
            let (w, h) = v.size.get();
            cdp(
                &target,
                vec![json!({"method": "Emulation.setDeviceMetricsOverride",
                            "params": {"width": w, "height": h, "deviceScaleFactor": v.scale.get(), "mobile": false}})],
            )
            .await;
        }
    });
}

thread_local! {
    static SEARCH: RefCell<(String, String)> = RefCell::new(("google".into(), String::new()));
}

/// Settings > Browser > Search engine.
pub fn set_search(engine: &str, custom: &str) {
    SEARCH.with(|s| *s.borrow_mut() = (engine.to_string(), custom.to_string()));
}

/// Text that is not a URL is searched; bare domains get `https://`;
/// schemes and special pages pass through.
pub fn normalize_url(input: &str) -> String {
    let t = input.trim();
    if cmux_linux_core::settings::looks_like_search(t) {
        return SEARCH.with(|s| {
            let s = s.borrow();
            cmux_linux_core::settings::search_url(&s.0, &s.1, t)
        });
    }
    if t.contains("://") || ["about:", "file:", "data:", "chrome:", "devtools:"].iter().any(|p| t.starts_with(p)) {
        t.to_string()
    } else if t.starts_with("localhost") || t.starts_with("127.0.0.1") {
        format!("http://{t}")
    } else {
        format!("https://{t}")
    }
}

// (widget_for follows)
thread_local! {
    /// SOCKS port -> (request context, ready). A context is ready once CEF
    /// has initialized it and the proxy preference is set.
    static CONTEXTS: RefCell<HashMap<u16, (RequestContext, Rc<Cell<bool>>)>> = RefCell::new(HashMap::new());
}

/// Sets a preference through the C API. The cef-rs 158 wrapper's
/// `set_preference` always returns 0 (see PARITY.md upstream issues).
fn raw_set_preference(ctx: &RequestContext, name: &str, value: cef::Value) -> Result<(), String> {
    let name: CefString = name.into();
    unsafe {
        let pm = ImplPreferenceManager::get_raw(ctx);
        let Some(f) = (*pm).set_preference else { return Err("no set_preference".into()) };
        // The callee takes a reference on the value.
        value.add_ref();
        let mut err: sys::cef_string_t = std::mem::zeroed();
        let ok = f(pm, (&name).into(), ImplValue::get_raw(&value), &mut err);
        let msg = if err.str_.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(err.str_, err.length)) };
        if let Some(dtor) = err.dtor {
            dtor(err.str_);
        }
        if ok == 1 { Ok(()) } else { Err(msg) }
    }
}

fn set_proxy(ctx: &RequestContext, port: u16) {
    let Some(mut dict) = dictionary_value_create() else { return };
    dict.set_string(Some(&"mode".into()), Some(&"fixed_servers".into()));
    dict.set_string(Some(&"server".into()), Some(&format!("socks5://127.0.0.1:{port}").as_str().into()));
    // Proxy loopback too: `localhost` means the remote host.
    dict.set_string(Some(&"bypass_list".into()), Some(&"<-loopback>".into()));
    let Some(value) = value_create() else { return };
    value.set_dictionary(Some(&mut dict));
    if let Err(e) = raw_set_preference(ctx, "proxy", value) {
        eprintln!("cmux-linux: proxy preference for :{port}: {e}");
    }
}

wrap_request_context_handler! {
    struct ProxyContextHandler { port: u16 }
    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _request_context: Option<&mut RequestContext>) {
            // Preferences cannot be changed from inside this callback; set
            // the proxy on the next main-loop turn, then mark it ready.
            let port = self.port;
            glib::idle_add_local_once(move || {
                CONTEXTS.with(|m| {
                    if let Some((ctx, ready)) = m.borrow().get(&port) {
                        set_proxy(ctx, port);
                        ready.set(true);
                    }
                });
            });
        }
    }
}

/// A request context that sends traffic through a SOCKS tunnel, shared by
/// all browsers using that tunnel, with its own profile folder.
fn proxied_context((port, key): (u16, String)) -> Option<(RequestContext, Rc<Cell<bool>>)> {
    if let Some(c) = CONTEXTS.with(|m| m.borrow().get(&port).cloned()) {
        return Some(c);
    }
    // One profile per SSH workspace, so its cookies survive restarts.
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    let dir = profile_dir().join(format!("ssh-{safe}"));
    let settings = RequestContextSettings {
        cache_path: dir.to_string_lossy().as_ref().into(),
        persist_session_cookies: 1,
        ..Default::default()
    };
    let ready = Rc::new(Cell::new(false));
    // Registered before creation: the handler may run during it.
    let mut handler = ProxyContextHandler::new(port);
    let ctx = request_context_create_context(Some(&settings), Some(&mut handler))?;
    CONTEXTS.with(|m| m.borrow_mut().insert(port, (ctx.clone(), ready.clone())));
    Some((ctx, ready))
}

pub fn widget_for(app: &Rc<CmuxApp>, tab_id: &str, surface: u64, url: Option<&str>, proxy: Option<(u16, String)>) -> gtk::Widget {
    if let Some(v) = view(tab_id) {
        v.surface.set(surface);
        return v.root.clone().upcast();
    }
    if !ensure_started(&app.server.session) {
        let l = gtk::Label::new(Some(if crate::sandbox::available() { "Chromium could not start (see log)." } else { crate::sandbox::MISSING }));
        l.set_wrap(true);
        return l.upcast();
    }
    let v = build_view(app, tab_id);
    v.add_menu(&app.browser_extras_menu());
    v.surface.set(surface);
    *v.pending_url.borrow_mut() = Some(normalize_url(url.filter(|u| !u.is_empty()).unwrap_or("about:blank")));
    VIEWS.with(|m| m.borrow_mut().insert(tab_id.to_string(), v.clone()));
    let window_info = WindowInfo { windowless_rendering_enabled: 1, ..Default::default() };
    let t = tab_id.to_string();
    let mut client = HostClient::new(Render::new(t.clone()), Display::new(t.clone()), Load::new(t.clone()), Life::new(t.clone()));
    let bs = BrowserSettings { windowless_frame_rate: 60, ..Default::default() };
    // A unique first URL lets us find this browser's DevTools target id.
    let marker = format!("about:blank#cmux-tab={tab_id}");
    let rc = proxy.and_then(proxied_context);
    let mut create = {
        let tab = tab_id.to_string();
        let app = Rc::downgrade(app);
        move |mut ctx: Option<RequestContext>| {
            let b = browser_host_create_browser_sync(Some(&window_info), Some(&mut client), Some(&marker.as_str().into()), Some(&bs), None, ctx.as_mut());
            if let Some(v) = view(&tab) {
                *v.browser.borrow_mut() = b;
            }
            if let Some(app) = app.upgrade() {
                resolve_target(&app, &tab, 0);
            }
        }
    };
    match rc {
        Some((ctx, ready)) if !ready.get() => {
            // Wait for CEF to initialize the proxied context.
            let create = RefCell::new(Some(create));
            let mut tries = 0;
            glib::timeout_add_local(std::time::Duration::from_millis(30), move || {
                tries += 1;
                if ready.get() || tries > 200 {
                    if let Some(mut f) = create.borrow_mut().take() {
                        f(Some(ctx.clone()));
                    }
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        }
        Some((ctx, _)) => create(Some(ctx)),
        None => create(None),
    }
    v.root.clone().upcast()
}

/// Finds the DevTools target for a new browser, registers it, then loads
/// the tab's real URL.
fn resolve_target(_app: &Rc<CmuxApp>, tab_id: &str, _attempt: u32) {
    let tab_id = tab_id.to_string();
    glib::spawn_future_local(async move {
        let marker = format!("#cmux-tab={tab_id}");
        for _ in 0..100 {
            if view(&tab_id).is_none() {
                return;
            }
            let found = devtools_get("/json/list").await.and_then(|list| {
                list.as_array()?.iter().find_map(|t| {
                    (t.get("url")?.as_str()?.ends_with(&marker)).then(|| t.get("id")?.as_str().map(str::to_string)).flatten()
                })
            });
            if let Some(id) = found {
                if let Some(v) = view(&tab_id) {
                    *v.target.borrow_mut() = Some(id);
                    let url = v.pending_url.borrow_mut().take();
                    if let (Some(b), Some(u)) = (v.browser.borrow().as_ref(), url)
                        && let Some(f) = b.main_frame()
                    {
                        f.load_url(Some(&u.as_str().into()));
                    }
                }
                register_provider();
                clear_metrics_override(&tab_id);
                return;
            }
            glib::timeout_future(std::time::Duration::from_millis(100)).await;
        }
        eprintln!("cmux-linux: no DevTools target for {tab_id}");
    });
}

/// Publishes every live tab's target to the server (replaces the set).
pub fn register_provider() {
    glib::spawn_future_local(async {
        let Some(version) = devtools_get("/json/version").await else { return };
        let Some(endpoint) = version.get("webSocketDebuggerUrl").and_then(Value::as_str).map(str::to_string) else { return };
        register_with(&endpoint);
    });
}

fn register_with(endpoint: &str) {
    let targets: Vec<Value> = VIEWS.with(|m| {
        m.borrow()
            .values()
            .filter_map(|v| v.target.borrow().clone().map(|t| json!({"tab_id": v.tab_id, "target_id": t})))
            .collect()
    });
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.as_mut() else { return };
        for attempt in 0..2 {
            if st.provider.is_none() {
                let cfg = cmux::raw::ClientConfig::from_socket_path(cmux::raw::default_socket_path(&st.session))
                    .with_provider_authority(true)
                    .with_timeout(std::time::Duration::from_secs(5));
                st.provider = cmux::raw::Client::connect(cfg).and_then(|mut c| c.identify_server().map(|_| c)).ok();
            }
            let Some(c) = st.provider.as_mut() else { return };
            let mut req = serde_json::Map::new();
            req.insert("cmd".into(), json!("register-browser-provider"));
            req.insert("provider_id".into(), json!(format!("cmux-linux-{}", std::process::id())));
            req.insert("endpoint".into(), json!(endpoint));
            req.insert("authentication".into(), json!("none"));
            req.insert("targets".into(), json!(targets));
            match c.request_raw(req) {
                Ok(v) if v.get("ok") == Some(&Value::Bool(false)) => {
                    eprintln!("cmux-linux: register-browser-provider: {}", v.get("error").cloned().unwrap_or_default());
                    return;
                }
                Ok(_) => return,
                Err(e) => {
                    eprintln!("cmux-linux: provider connection: {e}");
                    st.provider = None;
                    if attempt == 1 {
                        return;
                    }
                }
            }
        }
    });
}

/// Closes browsers whose tabs left the tree and re-registers.
pub fn retain_tabs(live: &std::collections::HashSet<String>) {
    let gone: Vec<Rc<BrowserView>> = VIEWS.with(|m| {
        let mut m = m.borrow_mut();
        let keys: Vec<String> = m.keys().filter(|k| !live.contains(*k)).cloned().collect();
        keys.into_iter().filter_map(|k| m.remove(&k)).collect()
    });
    if gone.is_empty() {
        return;
    }
    for v in gone {
        if let Some(h) = v.browser.borrow().as_ref().and_then(|b| b.host()) {
            h.close_browser(1);
        }
        crate::layout::detach(v.root.upcast_ref());
    }
    register_provider();
}

pub fn invalidate_reported_sizes() {
    VIEWS.with(|m| m.borrow().values().for_each(|v| v.reported.set((0, 0))));
}

pub fn tab_view(tab_id: &str) -> Option<Rc<BrowserView>> {
    view(tab_id)
}

impl BrowserView {
    pub fn navigate(&self, url: &str) {
        let url = normalize_url(url);
        self.entry.set_text(&url);
        if let Some(f) = self.browser.borrow().as_ref().and_then(|b| b.main_frame()) {
            f.load_url(Some(&url.as_str().into()));
        }
    }
    pub fn back(&self) {
        if let Some(b) = self.browser.borrow().as_ref() {
            b.go_back();
        }
    }
    pub fn forward(&self) {
        if let Some(b) = self.browser.borrow().as_ref() {
            b.go_forward();
        }
    }
    pub fn reload(&self, hard: bool) {
        if let Some(b) = self.browser.borrow().as_ref() {
            if hard { b.reload_ignore_cache() } else { b.reload() }
        }
    }
    /// Chromium zoom levels: each step is 20% (Mac WebKit uses the same steps).
    pub fn zoom(&self, delta: f64) {
        let z = if delta == 0.0 { 0.0 } else { (self.zoom.get() + delta).clamp(-5.0, 8.0) };
        self.zoom.set(z);
        if let Some(h) = self.browser.borrow().as_ref().and_then(|b| b.host()) {
            h.set_zoom_level(z);
        }
    }
    pub fn focus_address_bar(&self) {
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }
    pub fn host(&self) -> Option<BrowserHost> {
        self.browser.borrow().as_ref().and_then(|b| b.host())
    }
    pub fn devtools_url(&self) -> Option<String> {
        let port = port()?;
        let t = self.target.borrow().clone()?;
        Some(format!("http://127.0.0.1:{port}/devtools/inspector.html?ws=127.0.0.1:{port}/devtools/page/{t}"))
    }
    pub fn run_js(&self, code: &str) {
        if let Some(f) = self.browser.borrow().as_ref().and_then(|b| b.main_frame()) {
            f.execute_java_script(Some(&code.into()), Some(&"".into()), 0);
        }
    }
}

fn build_view(app: &Rc<CmuxApp>, tab_id: &str) -> Rc<BrowserView> {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.add_css_class("cmux-browser");
    root.set_hexpand(true);
    root.set_vexpand(true);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("cmux-browser-bar");
    let back = gtk::Button::from_icon_name("go-previous-symbolic");
    back.set_tooltip_text(Some("Back"));
    let forward = gtk::Button::from_icon_name("go-next-symbolic");
    forward.set_tooltip_text(Some("Forward"));
    let reload = gtk::Button::from_icon_name("view-refresh-symbolic");
    reload.set_tooltip_text(Some("Reload Page"));
    let entry = gtk::Entry::new();
    entry.set_hexpand(true);
    entry.set_placeholder_text(Some("Search or enter address"));
    let devtools = gtk::Button::from_icon_name("applications-engineering-symbolic");
    devtools.set_tooltip_text(Some("Toggle Browser Developer Tools"));
    for b in [&back, &forward, &reload, &devtools] {
        b.add_css_class("flat");
    }
    bar.append(&back);
    bar.append(&forward);
    bar.append(&reload);
    bar.append(&entry);
    bar.append(&devtools);
    let picture = gtk::Picture::new();
    // The page is drawn 1:1 at the top-left of `area`; `area` takes the
    // space and its size drives the CEF view size.
    picture.set_content_fit(gtk::ContentFit::Fill);
    picture.set_can_shrink(true);
    picture.set_halign(gtk::Align::Start);
    picture.set_valign(gtk::Align::Start);
    let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.add_css_class("cmux-browser-area");
    area.append(&picture);
    picture.set_focusable(true);
    picture.set_can_target(true);
    root.append(&bar);
    root.append(&area);
    let v = Rc::new(BrowserView {
        tab_id: tab_id.into(),
        root,
        picture,
        entry,
        back,
        forward,
        browser: RefCell::new(None),
        size: Cell::new((800, 600)),
        scale: Cell::new(1),
        target: RefCell::new(None),
        pending_url: RefCell::new(None),
        url: RefCell::new(String::new()),
        title: RefCell::new(String::new()),
        zoom: Cell::new(0.0),
        surface: Cell::new(0),
        reported: Cell::new((0, 0)),
    });
    wire_view(app, &v);
    v
}

fn mouse_event(x: f64, y: f64, state: gdk::ModifierType) -> MouseEvent {
    MouseEvent { x: x as i32, y: y as i32, modifiers: mods(state) }
}

fn mods(state: gdk::ModifierType) -> u32 {
    let mut m = browser_keys::cef_modifiers(
        state.contains(gdk::ModifierType::SHIFT_MASK),
        state.contains(gdk::ModifierType::CONTROL_MASK),
        state.contains(gdk::ModifierType::ALT_MASK),
        state.contains(gdk::ModifierType::SUPER_MASK),
    );
    if state.contains(gdk::ModifierType::BUTTON1_MASK) {
        m |= 16;
    }
    if state.contains(gdk::ModifierType::BUTTON2_MASK) {
        m |= 32;
    }
    if state.contains(gdk::ModifierType::BUTTON3_MASK) {
        m |= 64;
    }
    m
}

fn wire_view(app: &Rc<CmuxApp>, v: &Rc<BrowserView>) {
    let tab = v.tab_id.clone();
    {
        let t = tab.clone();
        v.back.connect_clicked(move |_| {
            if let Some(v) = view(&t) {
                v.back();
            }
        });
        let t = tab.clone();
        v.forward.connect_clicked(move |_| {
            if let Some(v) = view(&t) {
                v.forward();
            }
        });
        let reload = v.root.first_child().and_then(|bar| bar.first_child()).and_then(|b| b.next_sibling()).and_then(|b| b.next_sibling());
        if let Some(r) = reload.and_then(|w| w.downcast::<gtk::Button>().ok()) {
            let t = tab.clone();
            r.connect_clicked(move |_| {
                if let Some(v) = view(&t) {
                    v.reload(false);
                }
            });
        }
        let t = tab.clone();
        v.entry.connect_activate(move |e| {
            if let Some(v) = view(&t) {
                v.navigate(&e.text());
                v.picture.grab_focus();
            }
        });
        let devtools = v.root.first_child().and_then(|bar| bar.last_child());
        if let Some(d) = devtools.and_then(|w| w.downcast::<gtk::Button>().ok()) {
            let t = tab.clone();
            let a = Rc::downgrade(app);
            d.connect_clicked(move |_| {
                if let (Some(app), Some(v)) = (a.upgrade(), view(&t)) {
                    app.open_devtools(&v);
                }
            });
        }
    }
    // Keep CEF's view size in step with the widget. The server sizes the
    // page (Emulation.setDeviceMetricsOverride) from the surface grid times
    // the cell size, so the view snaps to whole cells and the grid is
    // reported with `resize-surface`; both then agree.
    let t = tab.clone();
    let appw = Rc::downgrade(app);
    let area = v.picture.parent().expect("browser area");
    area.add_tick_callback(move |w, _| {
        if let Some(v) = view(&t) {
            let (cw, ch) = CELL.with(|c| c.get());
            let grid = ((w.width() / cw.max(1)).max(1), (w.height() / ch.max(1)).max(1));
            if w.width() > 0 && grid != v.reported.get() && v.surface.get() != 0
                && let Some(app) = appw.upgrade()
            {
                v.reported.set(grid);
                let _ = app.server.call("resize-surface", json!({"surface": v.surface.get(), "cols": grid.0, "rows": grid.1}));
                clear_metrics_override(&v.tab_id);
            }
            let size = (w.width(), w.height());
            let scale = w.scale_factor();
            if size.0 > 0 && (size != v.size.get() || scale != v.scale.get()) {
                v.size.set(size);
                v.scale.set(scale);
                if let Some(h) = v.host() {
                    h.notify_screen_info_changed();
                    h.was_resized();
                }
            }
        }
        glib::ControlFlow::Continue
    });
    let click = gtk::GestureClick::new();
    click.set_button(0);
    let t = tab.clone();
    click.connect_pressed(move |g, n, x, y| {
        let Some(v) = view(&t) else { return };
        v.picture.grab_focus();
        if let Some(h) = v.host() {
            h.set_focus(1);
            let ev = mouse_event(x, y, g.current_event_state());
            h.send_mouse_click_event(Some(&ev), button_type(g.current_button()), 0, n);
        }
    });
    let t = tab.clone();
    click.connect_released(move |g, n, x, y| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            let ev = mouse_event(x, y, g.current_event_state());
            h.send_mouse_click_event(Some(&ev), button_type(g.current_button()), 1, n);
        }
    });
    v.picture.add_controller(click);
    let motion = gtk::EventControllerMotion::new();
    let t = tab.clone();
    motion.connect_motion(move |c, x, y| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            h.send_mouse_move_event(Some(&mouse_event(x, y, c.current_event_state())), 0);
        }
    });
    let t = tab.clone();
    motion.connect_leave(move |c| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            h.send_mouse_move_event(Some(&mouse_event(0.0, 0.0, c.current_event_state())), 1);
        }
    });
    v.picture.add_controller(motion);
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let t = tab.clone();
    let last = Rc::new(Cell::new((0.0f64, 0.0f64)));
    let motion_pos = last.clone();
    let track = gtk::EventControllerMotion::new();
    track.connect_motion(move |_, x, y| motion_pos.set((x, y)));
    v.picture.add_controller(track);
    scroll.connect_scroll(move |c, dx, dy| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            let (x, y) = last.get();
            let step = if c.unit() == gdk::ScrollUnit::Wheel { 100.0 } else { 1.0 };
            h.send_mouse_wheel_event(Some(&mouse_event(x, y, c.current_event_state())), (-dx * step) as i32, (-dy * step) as i32);
        }
        glib::Propagation::Stop
    });
    v.picture.add_controller(scroll);
    let keys = gtk::EventControllerKey::new();
    let t = tab.clone();
    keys.connect_key_pressed(move |_, key, code, state| {
        let Some(h) = view(&t).and_then(|v| v.host()) else { return glib::Propagation::Proceed };
        send_key(&h, key, code, state, true);
        glib::Propagation::Stop
    });
    let t = tab.clone();
    keys.connect_key_released(move |_, key, code, state| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            send_key(&h, key, code, state, false);
        }
    });
    v.picture.add_controller(keys);
    let focus = gtk::EventControllerFocus::new();
    let t = tab.clone();
    focus.connect_enter(move |_| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            h.set_focus(1);
        }
    });
    let t = tab;
    focus.connect_leave(move |_| {
        if let Some(h) = view(&t).and_then(|v| v.host()) {
            h.set_focus(0);
        }
    });
    v.picture.add_controller(focus);
}

fn button_type(b: u32) -> MouseButtonType {
    MouseButtonType::from(match b {
        2 => sys::cef_mouse_button_type_t::MBT_MIDDLE,
        3 => sys::cef_mouse_button_type_t::MBT_RIGHT,
        _ => sys::cef_mouse_button_type_t::MBT_LEFT,
    })
}

fn send_key(h: &BrowserHost, key: gdk::Key, code: u32, state: gdk::ModifierType, down: bool) {
    let vk = browser_keys::vk_for_keyval(glib::translate::IntoGlib::into_glib(key));
    let m = mods(state);
    let ch = key.to_unicode().map(|c| {
        let mut b = [0u16; 2];
        c.encode_utf16(&mut b)[0]
    });
    let ev = KeyEvent {
        size: std::mem::size_of::<sys::_cef_key_event_t>(),
        type_: KeyEventType::from(if down { sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN } else { sys::cef_key_event_type_t::KEYEVENT_KEYUP }),
        modifiers: m,
        windows_key_code: vk,
        native_key_code: code as i32,
        character: ch.unwrap_or(0),
        unmodified_character: ch.unwrap_or(0),
        ..Default::default()
    };
    h.send_key_event(Some(&ev));
    // Text input: a CHAR event for printable keys without Ctrl/Alt.
    let text_mods = state.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK);
    if down && !text_mods && !browser_keys::is_control_key(vk) {
        let c = if vk == 0x0d { Some(13u16) } else { ch };
        if let Some(c) = c {
            let ev = KeyEvent {
                type_: KeyEventType::from(sys::cef_key_event_type_t::KEYEVENT_CHAR),
                windows_key_code: c as i32,
                character: c,
                unmodified_character: c,
                ..ev
            };
            h.send_key_event(Some(&ev));
        }
    }
}

/// Loads cookies (CDP `Network.CookieParam`s) into the default browser
/// profile through the browser-level DevTools session, then flushes them to
/// disk. Starts CEF if needed. `done` gets the count or an error.
pub fn import_cookies(session: &str, cookies: Vec<Value>, done: impl FnOnce(Result<usize, String>) + 'static) {
    if !ensure_started(session) {
        done(Err("the browser engine did not start".into()));
        return;
    }
    let Some(port) = port() else {
        done(Err("no DevTools port".into()));
        return;
    };
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let r = (|| -> Result<usize, String> {
            let mut endpoint = None;
            for _ in 0..50 {
                endpoint = devtools_get_blocking(port, "/json/version").and_then(|v| v.get("webSocketDebuggerUrl").and_then(Value::as_str).map(str::to_string));
                if endpoint.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let endpoint = endpoint.ok_or("DevTools endpoint not ready")?;
            let (mut ws, _) = tungstenite::connect(endpoint.as_str()).map_err(|e| e.to_string())?;
            let n = cookies.len();
            let msg = serde_json::json!({"id": 1, "method": "Storage.setCookies", "params": {"cookies": cookies}});
            ws.send(tungstenite::Message::text(msg.to_string())).map_err(|e| e.to_string())?;
            loop {
                let m = ws.read().map_err(|e| e.to_string())?;
                if let tungstenite::Message::Text(t) = m {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
                    if v.get("id") == Some(&Value::from(1)) {
                        if let Some(e) = v.get("error") {
                            return Err(e.to_string());
                        }
                        return Ok(n);
                    }
                }
            }
        })();
        let _ = tx.send_blocking(r);
    });
    glib::spawn_future_local(async move {
        let r = rx.recv().await.unwrap_or_else(|_| Err("import thread failed".into()));
        if r.is_ok() {
            flush_cookies();
        }
        done(r);
    });
}

/// One DevTools call on a page target (blocking; run it off the main
/// thread, with the port read on the main thread via `port()`).
pub fn cdp_page_call(port: u16, target: &str, method: &str, params: Value, timeout_secs: u64) -> Result<Value, String> {
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{target}");
    let (mut ws, _) = tungstenite::connect(url.as_str()).map_err(|e| e.to_string())?;
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(timeout_secs)));
    }
    let msg = serde_json::json!({"id": 1, "method": method, "params": params});
    ws.send(tungstenite::Message::text(msg.to_string())).map_err(|e| e.to_string())?;
    loop {
        let m = ws.read().map_err(|e| e.to_string())?;
        if let tungstenite::Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap_or(Value::Null);
            if v.get("id") == Some(&Value::from(1)) {
                if let Some(e) = v.get("error") {
                    return Err(e.to_string());
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

impl BrowserView {
    /// Mac browser focus mode: hide the toolbar.
    pub fn toggle_focus_mode(&self) -> bool {
        let Some(bar) = self.root.first_child() else { return false };
        bar.set_visible(!bar.is_visible());
        !bar.is_visible()
    }

    /// Adds the extras menu (screenshot, design mode, React Grab, focus mode,
    /// move tab) to the toolbar, once.
    pub fn add_menu(&self, menu: &gtk::gio::MenuModel) {
        let Some(bar) = self.root.first_child().and_then(|b| b.downcast::<gtk::Box>().ok()) else { return };
        if bar.last_child().is_some_and(|c| c.widget_name() == "cmux-browser-menu") {
            return;
        }
        let b = gtk::MenuButton::new();
        b.set_widget_name("cmux-browser-menu");
        b.set_icon_name("view-more-symbolic");
        b.add_css_class("flat");
        b.set_menu_model(Some(menu));
        bar.append(&b);
    }
}
