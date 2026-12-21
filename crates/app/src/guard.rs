//! `cmux-linux --attach-guard -- <argv>`: runs one attach client behind a
//! small PTY proxy between VTE and the client.
//!
//! It fixes two `cmux-tui attach` behaviours that matter in a GUI:
//! - the client does not exit when its PTY hangs up (it keeps running and
//!   spinning after the app dies); the guard kills it when VTE's PTY closes;
//! - the client probes the host colors with OSC 10/11 and waits only 150 ms;
//!   when the GUI is busy VTE answers late and the reply leaks into the shell.
//!   The guard strips that query from the stream and answers it at once with
//!   the colors in `CMUX_LINUX_HOST_COLORS` ("rrggbb,rrggbb", fg,bg).

use std::ffi::CString;
use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);
static WINCH: AtomicBool = AtomicBool::new(false);

extern "C" fn on_stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}
extern "C" fn on_winch(_: libc::c_int) {
    WINCH.store(true, Ordering::SeqCst);
}

/// Removes OSC 10/11 queries from `data` (plus any held tail) and returns the
/// passthrough bytes and how many queries were found. A trailing partial
/// sequence is kept in `hold` for the next read.
pub fn strip_color_queries(hold: &mut Vec<u8>, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut buf = std::mem::take(hold);
    buf.extend_from_slice(data);
    let mut out = Vec::with_capacity(buf.len());
    let mut answered = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == 0x1b && buf.get(i + 1) == Some(&b']') {
            let rest = &buf[i + 2..];
            let which = if rest.starts_with(b"10;?") {
                Some(b'0')
            } else if rest.starts_with(b"11;?") {
                Some(b'1')
            } else {
                None
            };
            let maybe_partial = b"10;?".starts_with(&rest[..rest.len().min(4)]) || b"11;?".starts_with(&rest[..rest.len().min(4)]);
            match which {
                Some(w) => {
                    let after = &rest[4..];
                    let term = if after.starts_with(b"\x1b\\") {
                        Some(2)
                    } else if after.first() == Some(&0x07) {
                        Some(1)
                    } else if after.is_empty() || after == b"\x1b" {
                        None
                    } else {
                        Some(0)
                    };
                    match term {
                        Some(t) => {
                            answered.push(w);
                            i += 2 + 4 + t;
                            continue;
                        }
                        None => {
                            *hold = buf[i..].to_vec();
                            return (out, answered);
                        }
                    }
                }
                None if maybe_partial && rest.len() < 4 => {
                    *hold = buf[i..].to_vec();
                    return (out, answered);
                }
                None => {}
            }
        } else if buf[i] == 0x1b && i + 1 == buf.len() {
            *hold = vec![0x1b];
            return (out, answered);
        }
        out.push(buf[i]);
        i += 1;
    }
    (out, answered)
}

fn color_reply(which: u8, fg: &str, bg: &str) -> Vec<u8> {
    let hex = if which == b'0' { fg } else { bg };
    let c = |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
    format!("\x1b]1{};rgb:{:02x}{:02x}/{:02x}{:02x}/{:02x}{:02x}\x1b\\", which as char, c(0), c(0), c(2), c(2), c(4), c(4)).into_bytes()
}

fn write_all(fd: i32, mut b: &[u8]) -> bool {
    while !b.is_empty() {
        let n = unsafe { libc::write(fd, b.as_ptr().cast(), b.len()) };
        if n < 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return false;
        }
        b = &b[n as usize..];
    }
    true
}

pub fn run(argv: &[String]) -> ! {
    if argv.is_empty() {
        eprintln!("cmux-linux --attach-guard: missing command");
        std::process::exit(2);
    }
    let colors = std::env::var("CMUX_LINUX_HOST_COLORS").unwrap_or_else(|_| "d8d9da,131415".into());
    let (fg, bg) = colors.split_once(',').unwrap_or(("d8d9da", "131415"));
    let (fg, bg) = (fg.to_string(), bg.to_string());
    let cargs: Vec<CString> = argv.iter().map(|a| CString::new(a.as_str()).unwrap()).collect();
    let mut ptrs: Vec<*const libc::c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
    ptrs.push(std::ptr::null());
    unsafe {
        // Inner PTY sized like ours.
        let mut ws: libc::winsize = std::mem::zeroed();
        libc::ioctl(0, libc::TIOCGWINSZ, &mut ws);
        let (mut master, mut slave) = (0, 0);
        if libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &ws) != 0 {
            std::process::exit(1);
        }
        let child = libc::fork();
        if child < 0 {
            std::process::exit(1);
        }
        if child == 0 {
            libc::setsid();
            libc::ioctl(slave, libc::TIOCSCTTY, 0);
            libc::dup2(slave, 0);
            libc::dup2(slave, 1);
            libc::dup2(slave, 2);
            libc::close(master);
            if slave > 2 {
                libc::close(slave);
            }
            libc::execvp(ptrs[0], ptrs.as_ptr());
            libc::_exit(127);
        }
        libc::close(slave);
        // Our side of VTE's PTY passes bytes through unchanged.
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut tio) == 0 {
            libc::cfmakeraw(&mut tio);
            libc::tcsetattr(0, libc::TCSANOW, &tio);
        }
        for sig in [libc::SIGHUP, libc::SIGTERM, libc::SIGINT] {
            libc::signal(sig, on_stop as *const () as libc::sighandler_t);
        }
        libc::signal(libc::SIGWINCH, on_winch as *const () as libc::sighandler_t);
        let mut hold = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut status = 0;
        loop {
            if libc::waitpid(child, &mut status, libc::WNOHANG) == child {
                let code = if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 1 };
                std::process::exit(code);
            }
            if WINCH.swap(false, Ordering::SeqCst) {
                libc::ioctl(0, libc::TIOCGWINSZ, &mut ws);
                libc::ioctl(master, libc::TIOCSWINSZ, &ws);
            }
            let mut fds = [
                libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: master, events: libc::POLLIN, revents: 0 },
            ];
            let r = libc::poll(fds.as_mut_ptr(), 2, 300);
            let hung_up = fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
            if STOP.load(Ordering::SeqCst) || (hung_up && fds[0].revents & libc::POLLIN == 0) {
                break;
            }
            if r <= 0 {
                continue;
            }
            if fds[0].revents & libc::POLLIN != 0 {
                let n = libc::read(0, buf.as_mut_ptr().cast(), buf.len());
                if n <= 0 {
                    break;
                }
                if !write_all(master, &buf[..n as usize]) {
                    break;
                }
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLHUP) != 0 {
                let n = libc::read(master, buf.as_mut_ptr().cast(), buf.len());
                if n <= 0 {
                    // The client closed its side; wait for its exit status.
                    libc::waitpid(child, &mut status, 0);
                    let code = if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 1 };
                    std::process::exit(code);
                }
                let (pass, queries) = strip_color_queries(&mut hold, &buf[..n as usize]);
                for q in queries {
                    write_all(master, &color_reply(q, &fg, &bg));
                }
                if !write_all(1, &pass) {
                    break;
                }
            }
        }
        libc::kill(child, libc::SIGTERM);
        for _ in 0..10 {
            if libc::waitpid(child, &mut status, libc::WNOHANG) == child {
                std::process::exit(0);
            }
            libc::usleep(50_000);
        }
        libc::kill(child, libc::SIGKILL);
        libc::waitpid(child, &mut status, 0);
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_queries_and_keeps_text() {
        let mut hold = Vec::new();
        let (out, q) = strip_color_queries(&mut hold, b"a\x1b]10;?\x1b\\\x1b]11;?\x1b\\b\x1b]0;title\x07");
        assert_eq!(out, b"ab\x1b]0;title\x07");
        assert_eq!(q, vec![b'0', b'1']);
    }

    #[test]
    fn holds_split_sequences() {
        let mut hold = Vec::new();
        let (out, q) = strip_color_queries(&mut hold, b"x\x1b]1");
        assert_eq!((out.as_slice(), q.len()), (&b"x"[..], 0));
        let (out, q) = strip_color_queries(&mut hold, b"1;?\x07y");
        assert_eq!((out.as_slice(), q), (&b"y"[..], vec![b'1']));
    }

    #[test]
    fn reply_format() {
        assert_eq!(color_reply(b'1', "d8d9da", "131415"), b"\x1b]11;rgb:1313/1414/1515\x1b\\".to_vec());
        assert_eq!(color_reply(b'0', "d8d9da", "131415"), b"\x1b]10;rgb:d8d8/d9d9/dada\x1b\\".to_vec());
    }
}
