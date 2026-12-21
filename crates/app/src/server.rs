//! Connection to the cmux-tui server through the Rust SDK.
//!
//! Commands go over one blocking connection owned by the GTK main thread
//! (a local Unix socket answers in well under a millisecond). Events come
//! from a second connection on a background thread and are forwarded to the
//! main loop through a channel.

use cmux::raw::{Client, ClientConfig, Event, SubscriptionBuilder, default_socket_path};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// What the UI needs to know from the event stream.
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// Something in the tree may have changed; refetch the snapshot.
    TreeDirty,
    Notification { id: u64, surface: Option<u64>, title: String, body: String },
    Bell { surface: u64 },
    Title { surface: u64 },
    Agent { surface: u64, state: String },
    Connected,
    Disconnected(String),
}

pub struct Server {
    pub session: String,
    pub socket: PathBuf,
    client: RefCell<Option<Client>>,
}

pub fn cmux_tui_bin() -> String {
    std::env::var("CMUX_LINUX_SERVER_BIN").unwrap_or_else(|_| "cmux-tui".into())
}

impl Server {
    pub fn new(session: &str) -> Self {
        Self { session: session.into(), socket: default_socket_path(session), client: RefCell::new(None) }
    }

    /// Starts a detached server for the session when none is running.
    ///
    /// The server is started with `--agent-browser-provider`, as cmux-browser
    /// does on macOS, so every terminal gets the agent-browser `cmux`
    /// provider plugin and agents can script this app's browser panes.
    pub fn ensure_running(&self) -> Result<(), String> {
        if std::os::unix::net::UnixStream::connect(&self.socket).is_ok() {
            return Ok(());
        }
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(cmux_tui_bin());
        cmd.args(["server", "start", "--session", &self.session, "--agent-browser-provider"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn().map_err(|e| format!("cannot start {}: {e}", cmux_tui_bin()))?;
        // A cold boot can take a while to start the server.
        for _ in 0..400 {
            if std::os::unix::net::UnixStream::connect(&self.socket).is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("the cmux-tui server did not start within 20 s".into())
    }

    /// Stops the session's server, ending its terminals. The layout is kept,
    /// so the next start restores workspaces with fresh shells.
    pub fn stop(&self) {
        *self.client.borrow_mut() = None;
        let _ = Command::new(cmux_tui_bin())
            .args(["server", "stop", "--session", &self.session])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    fn connect(&self) -> Result<Client, String> {
        let config = ClientConfig::from_socket_path(&self.socket).with_timeout(Duration::from_secs(5));
        let mut c = Client::connect(config).map_err(|e| e.to_string())?;
        c.identify_server().map_err(|e| e.to_string())?;
        Ok(c)
    }

    /// Sends one command and returns its `data`.
    pub fn call(&self, cmd: &str, params: Value) -> Result<Value, String> {
        let mut map = match params {
            Value::Object(m) => m,
            Value::Null => Map::new(),
            other => return Err(format!("params must be an object, got {other}")),
        };
        map.insert("cmd".into(), Value::String(cmd.into()));
        for attempt in 0..2 {
            let mut slot = self.client.borrow_mut();
            if slot.is_none() {
                *slot = Some(self.connect()?);
            }
            let res = slot.as_mut().unwrap().request_raw(map.clone());
            match res {
                Ok(v) => return unwrap_response(v),
                Err(e) => {
                    let msg = e.to_string();
                    // A dropped connection gets one reconnect; a command error does not.
                    let io = matches!(e, cmux::raw::Error::ConnectionIo { .. } | cmux::raw::Error::Closed);
                    if io && attempt == 0 {
                        *slot = None;
                        continue;
                    }
                    return Err(msg);
                }
            }
        }
        unreachable!()
    }

    pub fn tree(&self) -> Result<cmux_linux_core::model::Tree, String> {
        let v = self.call("list-workspaces", Value::Null)?;
        cmux_linux_core::model::Tree::from_value(&v).map_err(|e| e.to_string())
    }

    /// Runs the event thread. It reconnects forever with a short backoff.
    pub fn spawn_events(&self, tx: async_channel::Sender<AppEvent>) {
        let socket = self.socket.clone();
        std::thread::Builder::new()
            .name("cmux-events".into())
            .spawn(move || {
                loop {
                    let config = ClientConfig::from_socket_path(&socket)
                        .with_max_queued_events(65_536)
                        // A quiet session sends nothing for a long time; that is not an error.
                        .with_timeout(Duration::from_secs(7 * 24 * 3600));
                    let res = Client::connect(config).and_then(|mut c| {
                        c.identify_server()?;
                        SubscriptionBuilder::deltas().open(&mut c)
                    });
                    match res {
                        Ok(mut stream) => {
                            if tx.send_blocking(AppEvent::Connected).is_err() {
                                return;
                            }
                            loop {
                                match stream.recv() {
                                    Ok(ev) => {
                                        if let Some(app) = map_event(ev)
                                            && tx.send_blocking(app).is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Err(e) => {
                                        let _ = tx.send_blocking(AppEvent::Disconnected(e.to_string()));
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            if tx.send_blocking(AppEvent::Disconnected(e.to_string())).is_err() {
                                return;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(700));
                }
            })
            .expect("spawn event thread");
    }
}

fn unwrap_response(v: Value) -> Result<Value, String> {
    if v.get("ok") == Some(&Value::Bool(false)) {
        let err = v.get("error").cloned().unwrap_or(json!("unknown error"));
        return Err(match err {
            Value::String(s) => s,
            Value::Object(o) => o.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| Value::Object(o).to_string()),
            other => other.to_string(),
        });
    }
    Ok(v.get("data").cloned().unwrap_or(v))
}

fn map_event(ev: Event) -> Option<AppEvent> {
    Some(match ev {
        // High-rate events that never change the tree.
        Event::Output(_) | Event::ScrollChanged(_) | Event::SurfaceOutput(_) => return None,
        Event::Notification(n) => AppEvent::Notification {
            id: n.notification,
            surface: n.surface.into_option(),
            title: n.title,
            body: n.body,
        },
        Event::Bell(b) => AppEvent::Bell { surface: b.surface },
        Event::TitleChanged(t) => AppEvent::Title { surface: t.surface },
        Event::AgentChanged(a) => AppEvent::Agent {
            surface: a.surface,
            state: serde_json::to_value(a.state).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
        },
        _ => AppEvent::TreeDirty,
    })
}
