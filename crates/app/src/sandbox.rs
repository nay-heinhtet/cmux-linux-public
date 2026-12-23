//! Whether Chromium's sandbox can start here. Chromium aborts the whole
//! process, terminals window included, when it has no usable sandbox, so
//! this is checked before CEF starts.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::OnceLock;

/// Shown in the browser pane, and logged once, when there is no sandbox.
pub const MISSING: &str = "The browser is off: this system does not let Chromium start its sandbox. Allow unprivileged user namespaces (sysctl kernel.unprivileged_userns_clone=1), then restart cmux.";

/// Chromium's own order: user namespaces first, then the setuid helper
/// (`chrome-sandbox`) next to the binary. Checked once per run.
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let ok = user_namespaces() || Path::new(&crate::self_exe()).parent().is_some_and(|d| setuid_helper(&d.join("chrome-sandbox")));
        if !ok {
            eprintln!("cmux-linux: {MISSING}");
        }
        ok
    })
}

/// Tries to create the namespaces in a child process. The second `unshare`
/// catches systems that allow a user namespace but strip its rights.
fn user_namespaces() -> bool {
    // The child only makes async-signal-safe calls, as fork requires in a
    // program with several threads.
    unsafe {
        let pid = libc::fork();
        if pid == 0 {
            let ok = libc::unshare(libc::CLONE_NEWUSER) == 0 && libc::unshare(libc::CLONE_NEWPID | libc::CLONE_NEWNET) == 0;
            libc::_exit(if ok { 0 } else { 1 });
        }
        if pid < 0 {
            return false;
        }
        let mut status = 0;
        while libc::waitpid(pid, &mut status, 0) < 0 {
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                return false;
            }
        }
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
    }
}

/// Chromium accepts the helper only when root owns it, it is setuid and
/// anyone may run it.
fn setuid_helper(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && helper_ok(m.uid(), m.mode()))
}

fn helper_ok(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o4001 == 0o4001
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_needs_root_setuid_and_execute() {
        assert!(helper_ok(0, 0o104755));
        assert!(!helper_ok(0, 0o100755), "not setuid");
        assert!(!helper_ok(1000, 0o104755), "not owned by root");
        assert!(!helper_ok(0, 0o104750), "not runnable by everyone");
    }

    #[test]
    fn missing_helper_is_not_usable() {
        assert!(!setuid_helper(Path::new("/nonexistent/chrome-sandbox")));
    }
}
