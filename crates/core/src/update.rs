//! Update check (Mac `Sources/Update`, Sparkle). Linux has no Sparkle feed;
//! it reads the latest GitHub release of the upstream repository and says
//! when it is newer than the cmux version this port tracks.

/// The Mac cmux version this port matches (`MARKETING_VERSION`).
pub const BASE_VERSION: &str = "0.65.2";
pub const REPOSITORY: &str = "manaflow-ai/cmux";

fn parts(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split(['.', '-', '+']).map_while(|p| p.parse().ok()).collect()
}

/// Numeric dotted-version comparison (`v0.66.0` > `0.65.2`).
pub fn is_newer(current: &str, candidate: &str) -> bool {
    let (a, b) = (parts(current), parts(candidate));
    if b.is_empty() {
        return false;
    }
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return y > x;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub linux_asset: Option<String>,
}

/// From `GET /repos/{repo}/releases/latest`.
pub fn parse_release(json: &serde_json::Value) -> Option<Release> {
    let tag = json["tag_name"].as_str()?.to_string();
    let url = json["html_url"].as_str().unwrap_or("").to_string();
    let linux_asset = json["assets"].as_array().and_then(|a| {
        a.iter().find_map(|x| {
            let n = x["name"].as_str()?.to_lowercase();
            (n.contains("linux") || n.ends_with(".pkg.tar.zst") || n.ends_with(".appimage")).then(|| x["browser_download_url"].as_str().unwrap_or("").to_string())
        })
    });
    Some(Release { tag, url, linux_asset })
}

/// Fetches the latest release with curl (no account, no cookies).
pub fn fetch_latest(repo: &str) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let out = std::process::Command::new("curl")
        .args(["-fsSL", "--max-time", "15", "-H", "Accept: application/vnd.github+json", "-A", "cmux-linux", &url])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("GitHub said: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    parse_release(&v).ok_or_else(|| "no release found".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.65.2", "v0.66.0"));
        assert!(is_newer("0.65.2", "0.65.10"));
        assert!(!is_newer("0.65.2", "v0.65.2"));
        assert!(!is_newer("0.65.2", "0.64.9"));
        assert!(!is_newer("0.65.2", "nightly"));
    }

    #[test]
    fn parses_releases() {
        let v = serde_json::json!({"tag_name": "v0.66.0", "html_url": "https://github.com/x/y/releases/tag/v0.66.0",
            "assets": [{"name": "cmux-macos.dmg", "browser_download_url": "a"}, {"name": "cmux-linux-x86_64.pkg.tar.zst", "browser_download_url": "b"}]});
        let r = parse_release(&v).unwrap();
        assert_eq!(r.tag, "v0.66.0");
        assert_eq!(r.linux_asset.as_deref(), Some("b"));
    }
}
