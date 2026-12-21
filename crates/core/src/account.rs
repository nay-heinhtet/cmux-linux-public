//! cmux account sign-in client (Mac `Sources/Auth`, `CmuxAuthRuntime`,
//! `AuthEnvironment.signInURL`, `AuthCallbackRouter`). Sign-in happens on
//! cmux.com in the browser; the site returns to
//! `cmux://auth-callback?stack_refresh=…&stack_access=…&cmux_auth_state=…`.
//! Tokens are kept in the desktop keyring (`secret-tool`), with a 0600 file
//! as the fallback when no keyring is running.

use serde_json::Value;

pub const ORIGIN: &str = "https://cmux.com";
pub const CALLBACK: &str = "cmux://auth-callback";
const SCHEMES: &[&str] = &["cmux", "cmux-nightly", "cmux-rc", "cmux-dev"];

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 3 <= b.len() => {
                if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Mac `AuthEnvironment.signInURL(callbackState:)`: the native sign-in
/// wrapper, which returns through after-sign-in to the app's callback.
pub fn sign_in_url(state: &str) -> String {
    let callback = format!("{CALLBACK}?cmux_auth_state={}", enc(state));
    let after = format!("{ORIGIN}/handler/after-sign-in?native_app_return_to={}", enc(&callback));
    format!("{ORIGIN}/handler/native-sign-in?after_auth_return_to={}", enc(&after))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tokens {
    pub refresh: String,
    pub access: String,
}

/// Mac `AuthCallbackRouter.callbackPayload`: the first value of each name
/// wins, and the state must match the attempt that was started.
pub fn parse_callback(url: &str, expected_state: Option<&str>) -> Result<Tokens, String> {
    let (scheme, rest) = url.split_once("://").ok_or("not a callback link")?;
    if !SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
        return Err(format!("unexpected scheme {scheme}"));
    }
    let (target, query) = rest.split_once('?').unwrap_or((rest, ""));
    if target.trim_matches('/').to_ascii_lowercase() != "auth-callback" {
        return Err("not an auth callback".into());
    }
    let get = |name: &str| {
        query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (k == name).then(|| dec(v).trim().to_string())
        })
    };
    if let Some(want) = expected_state
        && get("cmux_auth_state").as_deref() != Some(want)
    {
        return Err("this sign-in link belongs to another attempt".into());
    }
    let refresh = get("stack_refresh").filter(|s| !s.is_empty()).ok_or("missing refresh token")?;
    let cookie = get("stack_access").filter(|s| !s.is_empty()).ok_or("missing access token")?;
    // The access cookie is either the token or `["refresh", "access"]`.
    let access = if cookie.starts_with('[') {
        serde_json::from_str::<Vec<String>>(&cookie).ok().and_then(|a| a.get(1).cloned()).filter(|s| !s.is_empty()).ok_or("bad access token")?
    } else {
        cookie
    };
    Ok(Tokens { refresh, access })
}

fn b64url(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Who is signed in, from the access token's claims (no network).
pub fn identity(access: &str) -> Option<(String, Option<u64>)> {
    let payload = access.split('.').nth(1)?;
    let v: Value = serde_json::from_slice(&b64url(payload)?).ok()?;
    let who = v["email"].as_str().or(v["name"].as_str()).or(v["sub"].as_str())?.to_string();
    Some((who, v["exp"].as_u64()))
}

fn file() -> std::path::PathBuf {
    crate::state::home().join(".local/share/cmux-linux/account.json")
}

/// Saves the tokens: keyring first, else a private file.
pub fn store(t: &Tokens) -> Result<&'static str, String> {
    let json = serde_json::json!({"refresh": t.refresh, "access": t.access}).to_string();
    let kr = std::process::Command::new("secret-tool")
        .args(["store", "--label", "cmux account", "application", "cmux-linux", "kind", "account"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(json.as_bytes())?;
            c.wait()
        });
    if kr.is_ok_and(|s| s.success()) {
        let _ = std::fs::remove_file(file());
        return Ok("keyring");
    }
    use std::os::unix::fs::OpenOptionsExt;
    let p = file();
    std::fs::create_dir_all(p.parent().unwrap()).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut f, json.as_bytes()).map_err(|e| e.to_string())?;
    Ok("file")
}

pub fn load() -> Option<Tokens> {
    let kr = std::process::Command::new("secret-tool").args(["lookup", "application", "cmux-linux", "kind", "account"]).output().ok();
    let text = kr.filter(|o| o.status.success() && !o.stdout.is_empty()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).or_else(|| std::fs::read_to_string(file()).ok())?;
    let v: Value = serde_json::from_str(&text).ok()?;
    Some(Tokens { refresh: v["refresh"].as_str()?.into(), access: v["access"].as_str()?.into() })
}

pub fn sign_out() {
    let _ = std::process::Command::new("secret-tool").args(["clear", "application", "cmux-linux", "kind", "account"]).status();
    let _ = std::fs::remove_file(file());
}

/// The pending attempt's state, so a callback from another attempt is refused.
pub fn pending_state_path() -> std::path::PathBuf {
    crate::state::home().join(".local/state/cmux-linux/auth-state")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_sign_in_link() {
        let u = sign_in_url("abc");
        assert!(u.starts_with("https://cmux.com/handler/native-sign-in?after_auth_return_to=https%3A%2F%2Fcmux.com%2Fhandler%2Fafter-sign-in"));
        // The callback is encoded twice, inside the after-sign-in link.
        assert!(u.contains("cmux%253A%252F%252Fauth-callback%253Fcmux_auth_state%253Dabc"));
    }

    #[test]
    fn parses_callbacks() {
        let t = parse_callback("cmux://auth-callback?stack_refresh=r1&stack_access=%5B%22r1%22%2C%22a1%22%5D&cmux_auth_state=s&stack_refresh=evil", Some("s")).unwrap();
        assert_eq!(t, Tokens { refresh: "r1".into(), access: "a1".into() });
        assert!(parse_callback("cmux://auth-callback?stack_refresh=r&stack_access=a&cmux_auth_state=x", Some("s")).is_err());
        assert!(parse_callback("evil://auth-callback?stack_refresh=r&stack_access=a", None).is_err());
        assert!(parse_callback("cmux://other?stack_refresh=r&stack_access=a", None).is_err());
    }

    #[test]
    fn reads_identity() {
        // {"email":"a@b.c","exp":5}
        let jwt = "x.eyJlbWFpbCI6ImFAYi5jIiwiZXhwIjo1fQ.y";
        assert_eq!(identity(jwt), Some(("a@b.c".into(), Some(5))));
    }
}
