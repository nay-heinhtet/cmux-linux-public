//! SSH workspaces (Mac `RemoteTui`): `cmux ssh` records the workspace in the
//! shared `ssh-workspaces` projection; the app keeps one SOCKS tunnel per
//! such workspace so its browser panes browse from the remote network
//! (remote `localhost:3000` works), and uploads dropped files with scp.

use crate::app::App;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub struct SshWorkspace {
    pub target: String,
    pub ssh_args: Vec<String>,
}

pub struct Tunnel {
    pub child: std::process::Child,
    pub port: u16,
}

impl App {
    /// Reads the shared projection written by `cmux ssh`.
    pub fn load_ssh_workspaces(&self) -> HashMap<String, SshWorkspace> {
        let v = self
            .server
            .call("get-frontend-projection", json!({"frontend": "cmux-linux", "scope": "shared", "subject_key": "ssh-workspaces"}))
            .ok();
        let mut out = HashMap::new();
        if let Some(map) = v.as_ref().and_then(|v| v.get("projection")).and_then(Value::as_object) {
            for (k, e) in map {
                let target = e.get("target").and_then(Value::as_str).unwrap_or_default().to_string();
                let ssh_args = e
                    .get("ssh_args")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                if !target.is_empty() {
                    out.insert(k.clone(), SshWorkspace { target, ssh_args });
                }
            }
        }
        out
    }

    /// Keeps tunnels for live SSH workspaces, ends the rest.
    pub fn sync_ssh(&self) {
        let map = self.load_ssh_workspaces();
        let live: Vec<String> = self.tree.borrow().workspaces.iter().map(|w| w.key.clone()).collect();
        let mut tunnels = self.ssh_tunnels.borrow_mut();
        tunnels.retain(|k, t| {
            let keep = map.contains_key(k) && live.contains(k);
            if !keep {
                let _ = t.child.kill();
            }
            keep
        });
        for (k, s) in &map {
            if !live.contains(k) {
                continue;
            }
            let alive = tunnels.get_mut(k).is_some_and(|t| matches!(t.child.try_wait(), Ok(None)));
            if !alive {
                match start_tunnel(s) {
                    Ok(t) => {
                        tunnels.insert(k.clone(), t);
                    }
                    Err(e) => eprintln!("cmux-linux: ssh tunnel to {}: {e}", s.target),
                }
            }
        }
        *self.ssh_workspaces.borrow_mut() = map;
    }

    /// The SOCKS port for a workspace's browsers, if it is an SSH workspace.
    pub fn proxy_port_for(&self, key: &str) -> Option<u16> {
        self.ssh_tunnels.borrow().get(key).map(|t| t.port)
    }

    pub fn stop_ssh_tunnels(&self) {
        for (_, mut t) in self.ssh_tunnels.borrow_mut().drain() {
            let _ = t.child.kill();
            let _ = t.child.wait();
        }
    }

    /// Drop files on an SSH terminal: copy them to the remote /tmp and type
    /// their remote paths (Mac: drag an image into a remote session).
    pub fn install_ssh_drop(self: &Rc<Self>, tv: &crate::terminal::TermView) {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        let surface = tv.surface.clone();
        drop.connect_drop(move |_, value, _, _| {
            let Some(app) = this.upgrade() else { return false };
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            let files: Vec<std::path::PathBuf> = list.files().iter().filter_map(gio::prelude::FileExt::path).collect();
            app.upload_to_remote(surface.get(), files)
        });
        tv.vte.add_controller(drop);
    }

    pub fn upload_to_remote(self: &Rc<Self>, surface: u64, files: Vec<std::path::PathBuf>) -> bool {
        let key = self.tree.borrow().locate_surface(surface).map(|(w, ..)| w.key.clone());
        let Some(ssh) = key.and_then(|k| self.ssh_workspaces.borrow().get(&k).cloned()) else { return false };
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let mut remote_paths = Vec::new();
            for f in files {
                let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "upload".into());
                let remote = format!("/tmp/{name}");
                let mut c = std::process::Command::new("scp");
                c.args(scp_args(&ssh.ssh_args)).arg("-q").arg(&f).arg(format!("{}:{remote}", ssh.target));
                match c.status() {
                    Ok(s) if s.success() => remote_paths.push(remote),
                    other => eprintln!("cmux-linux: scp {}: {other:?}", f.display()),
                }
            }
            let _ = tx.send_blocking(remote_paths);
        });
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(paths) = rx.recv().await else { return };
            if let (Some(app), false) = (this.upgrade(), paths.is_empty()) {
                let text = paths.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(" ") + " ";
                let _ = app.server.call("send", json!({"surface": surface, "text": text}));
            }
        });
        true
    }
}

/// `ssh` options that also apply to `scp` (it spells the port `-P`).
fn scp_args(ssh_args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = ssh_args.iter();
    while let Some(a) = it.next() {
        if a == "-p" {
            out.push("-P".into());
        } else {
            out.push(a.clone());
        }
        if matches!(a.as_str(), "-p" | "-F" | "-i" | "-o" | "-J") {
            if let Some(v) = it.next() {
                out.push(v.clone());
            }
        }
    }
    out
}

fn start_tunnel(s: &SshWorkspace) -> std::io::Result<Tunnel> {
    use std::os::unix::process::CommandExt;
    let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port())?;
    let mut c = std::process::Command::new("ssh");
    c.args(&s.ssh_args)
        .args(["-N", "-o", "ExitOnForwardFailure=yes", "-o", "ServerAliveInterval=30", "-o", "BatchMode=yes"])
        .arg("-D")
        .arg(format!("127.0.0.1:{port}"))
        .arg(&s.target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    // The tunnel ends with the app (forked from the main thread).
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let child = c.spawn()?;
    Ok(Tunnel { child, port })
}

#[cfg(test)]
mod tests {
    use super::scp_args;

    #[test]
    fn scp_spells_port_capital_p_and_keeps_values() {
        let a: Vec<String> = ["-p", "2222", "-F", "/x/cfg", "-o", "A=b", "-v"].iter().map(|s| s.to_string()).collect();
        assert_eq!(scp_args(&a), ["-P", "2222", "-F", "/x/cfg", "-o", "A=b", "-v"]);
    }
}
