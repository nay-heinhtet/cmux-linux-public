//! Browser import (Mac `BrowserDataImporter`, cookies scope): finds
//! Chromium-family profiles on Linux and decrypts their cookies so the app
//! can load them into its browser profile. Chrome on Linux encrypts values
//! with AES-128-CBC; `v10` uses the fixed "peanuts" key, `v11` a key from the
//! keyring's "<Browser> Safe Storage" password. Since cookie DB version 24
//! the plaintext starts with SHA-256(host) (32 bytes), which is dropped.

use aes::cipher::{BlockDecrypt, KeyInit, generic_array::GenericArray};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserProfile {
    pub browser: String,
    /// Keyring application name ("chrome", "chromium", "brave", …).
    pub keyring_app: String,
    pub profile: String,
    pub dir: PathBuf,
}

/// (name, config dir under ~/.config, keyring application)
const BROWSERS: &[(&str, &str, &str)] = &[
    ("Google Chrome", "google-chrome", "chrome"),
    ("Chromium", "chromium", "chromium"),
    ("Brave", "BraveSoftware/Brave-Browser", "brave"),
    ("Vivaldi", "vivaldi", "vivaldi"),
    ("Microsoft Edge", "microsoft-edge", "microsoft-edge"),
];

/// Installed profiles that have a cookie store. `root` overrides ~/.config
/// (tests, or `--user-data-dir` browsers).
pub fn profiles(config_root: &Path) -> Vec<BrowserProfile> {
    let mut out = Vec::new();
    for (name, dir, app) in BROWSERS {
        let base = config_root.join(dir);
        let Ok(entries) = std::fs::read_dir(&base) else { continue };
        let mut found: Vec<BrowserProfile> = entries
            .flatten()
            .filter(|e| cookie_db(&e.path()).is_some())
            .map(|e| BrowserProfile { browser: name.to_string(), keyring_app: app.to_string(), profile: e.file_name().to_string_lossy().to_string(), dir: e.path() })
            .collect();
        found.sort_by_key(|p| (p.profile != "Default", p.profile.clone()));
        out.extend(found);
    }
    out
}

pub fn cookie_db(profile_dir: &Path) -> Option<PathBuf> {
    [profile_dir.join("Network/Cookies"), profile_dir.join("Cookies")].into_iter().find(|p| p.is_file())
}

/// PBKDF2-HMAC-SHA1, one iteration, 16-byte key (Chrome's Linux parameters).
pub fn derive_key(password: &[u8]) -> [u8; 16] {
    let mut mac = <Hmac<sha1::Sha1> as Mac>::new_from_slice(password).expect("hmac key");
    mac.update(b"saltysalt");
    mac.update(&1u32.to_be_bytes());
    let out = mac.finalize().into_bytes();
    let mut k = [0u8; 16];
    k.copy_from_slice(&out[..16]);
    k
}

/// AES-128-CBC decrypt with the 16-space IV and PKCS#7 padding.
fn cbc_decrypt(key: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() % 16 != 0 {
        return None;
    }
    let cipher = aes::Aes128::new(GenericArray::from_slice(key));
    let mut prev = [b' '; 16];
    let mut out = Vec::with_capacity(data.len());
    for block in data.chunks(16) {
        let mut b = GenericArray::clone_from_slice(block);
        cipher.decrypt_block(&mut b);
        for (i, x) in b.iter().enumerate() {
            out.push(x ^ prev[i]);
        }
        prev.copy_from_slice(block);
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || out.len() < pad || !out[out.len() - pad..].iter().all(|b| *b as usize == pad) {
        return None;
    }
    out.truncate(out.len() - pad);
    Some(out)
}

/// Decrypts one `encrypted_value`. `v11_key` is from the keyring password.
pub fn decrypt(enc: &[u8], v11_key: Option<&[u8; 16]>, strip_hash: bool) -> Option<String> {
    let (tag, body) = enc.split_at_checked(3)?;
    let key = match tag {
        b"v10" => derive_key(b"peanuts"),
        b"v11" => *v11_key?,
        _ => return None,
    };
    let mut plain = cbc_decrypt(&key, body)?;
    if strip_hash && plain.len() >= 32 {
        plain.drain(..32);
    }
    String::from_utf8(plain).ok()
}

/// The keyring password for a browser ("Chrome Safe Storage"), via
/// `secret-tool`. None when there is no keyring entry (basic store).
pub fn keyring_password(app: &str) -> Option<String> {
    let out = std::process::Command::new("secret-tool").args(["lookup", "application", app]).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Chrome time (µs since 1601) to Unix seconds.
fn unix_secs(chrome_us: i64) -> f64 {
    chrome_us as f64 / 1_000_000.0 - 11_644_473_600.0
}

/// Reads and decrypts a profile's cookies as CDP `Network.CookieParam`s,
/// keeping hosts that match one of `domains` (all when empty). Expired
/// cookies are skipped. Returns (cookies, undecryptable count).
pub fn read_cookies(p: &BrowserProfile, domains: &[String]) -> Result<(Vec<Value>, usize), String> {
    let db = cookie_db(&p.dir).ok_or("no cookie store")?;
    // The browser may hold a lock: read a copy.
    let tmp = std::env::temp_dir().join(format!("cmux-import-{}.sqlite", std::process::id()));
    std::fs::copy(&db, &tmp).map_err(|e| format!("{}: {e}", db.display()))?;
    let conn = rusqlite::Connection::open_with_flags(&tmp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| e.to_string())?;
    let version: i64 = conn.query_row("SELECT value FROM meta WHERE key='version'", [], |r| r.get::<_, String>(0)).ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let v11 = keyring_password(&p.keyring_app).map(|pw| derive_key(pw.as_bytes()));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let mut stmt = conn
        .prepare("SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, samesite, has_expires FROM cookies")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let (mut out, mut failed) = (Vec::new(), 0);
    for row in rows.flatten() {
        let (host, name, value, enc, path, expires, secure, http_only, samesite, has_expires) = row;
        let bare = host.trim_start_matches('.');
        if !domains.is_empty() && !domains.iter().any(|d| bare == d || bare.ends_with(&format!(".{d}"))) {
            continue;
        }
        let value = if !value.is_empty() {
            value
        } else {
            match decrypt(&enc, v11.as_ref(), version >= 24) {
                Some(v) => v,
                None => {
                    failed += 1;
                    continue;
                }
            }
        };
        let mut c = json!({"name": name, "value": value, "domain": host, "path": path, "secure": secure != 0, "httpOnly": http_only != 0});
        if has_expires != 0 {
            let exp = unix_secs(expires);
            if exp < now {
                continue;
            }
            c["expires"] = json!(exp);
        }
        if let Some(s) = match samesite {
            0 => Some("None"),
            1 => Some("Lax"),
            2 => Some("Strict"),
            _ => None,
        } {
            c["sameSite"] = json!(s);
        }
        out.push(c);
    }
    let _ = std::fs::remove_file(&tmp);
    Ok((out, failed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peanuts_key_matches_chromium() {
        // Chromium's Linux v10 key, PBKDF2-SHA1("peanuts", "saltysalt", 1, 16).
        assert_eq!(derive_key(b"peanuts"), [0xfd, 0x62, 0x1f, 0xe5, 0xa2, 0xb4, 0x02, 0x53, 0x9d, 0xfa, 0x14, 0x7c, 0xa9, 0x27, 0x27, 0x78]);
    }

    #[test]
    fn decrypts_what_it_encrypts() {
        use aes::cipher::BlockEncrypt;
        let key = derive_key(b"peanuts");
        let cipher = aes::Aes128::new(GenericArray::from_slice(&key));
        let mut plain = vec![7u8; 32]; // the host hash
        plain.extend_from_slice(b"hello-cookie");
        let pad = 16 - plain.len() % 16;
        plain.extend(std::iter::repeat_n(pad as u8, pad));
        let mut prev = [b' '; 16];
        let mut enc = b"v10".to_vec();
        for block in plain.chunks(16) {
            let mut b = [0u8; 16];
            for i in 0..16 {
                b[i] = block[i] ^ prev[i];
            }
            let mut g = GenericArray::clone_from_slice(&b);
            cipher.encrypt_block(&mut g);
            prev.copy_from_slice(&g);
            enc.extend_from_slice(&g);
        }
        assert_eq!(decrypt(&enc, None, true).as_deref(), Some("hello-cookie"));
        assert_eq!(decrypt(b"v11abc", None, true), None);
    }
}
