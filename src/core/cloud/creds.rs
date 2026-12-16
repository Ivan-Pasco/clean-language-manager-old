//! Where cleen keeps its Clean Cloud sign-in (TERMINAL_API.md §3).
//!
//! - `~/.cleen/cloud.json`, mode 0600: `{"url", "email", "token"}`.
//! - `CLEAN_CLOUD_TOKEN`, when set, is used instead (CI). It is never saved.
//! - `CLEAN_CLOUD_URL`, when set, points cleen at another Cloud (a local
//!   or staging copy). Otherwise the saved `url`, otherwise
//!   `https://deploy.cleanlanguage.dev`.
//! - `~/.cleen/cloud-pending.json`, mode 0600: a sign-in or go-live request
//!   that is still waiting for the person in the browser, so a second run
//!   picks it up instead of starting over.
//!
//! The token is never printed.

use super::api::DEFAULT_URL;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const TOKEN_ENV: &str = "CLEAN_CLOUD_TOKEN";
pub const URL_ENV: &str = "CLEAN_CLOUD_URL";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Saved {
    pub url: String,
    pub email: String,
    pub token: String,
}

/// A sign-in request waiting on the connect page.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingConnect {
    pub url: String,
    pub code: String,
    pub poll_id: String,
    pub page: String,
    /// Unix seconds when the request stops working.
    pub expires_at: i64,
    pub interval: u64,
}

/// A go-live request waiting on the go-live page.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingLive {
    pub url: String,
    pub request_id: String,
    pub go_live_url: String,
    #[serde(default)]
    pub price: serde_json::Value,
    /// The app had never been live when the request started.
    #[serde(default)]
    pub first_time: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<PendingConnect>,
    /// By project name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub live: BTreeMap<String, PendingLive>,
    /// This computer was signed in before (so a new sign-in isn't the
    /// "first time on this computer").
    #[serde(default)]
    pub signed_in_before: bool,
}

fn cleen_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".cleen"))
}

pub fn saved_path() -> Option<PathBuf> {
    cleen_dir().map(|d| d.join("cloud.json"))
}

fn pending_path() -> Option<PathBuf> {
    cleen_dir().map(|d| d.join("cloud-pending.json"))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// True when `value` looks like a deploy token: `clnd_` + 43 base64url characters.
pub fn is_token(value: &str) -> bool {
    value.len() == 48
        && value.starts_with("clnd_")
        && value[5..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn load_saved() -> Option<Saved> {
    let text = std::fs::read_to_string(saved_path()?).ok()?;
    let saved: Saved = serde_json::from_str(&text).ok()?;
    is_token(&saved.token).then_some(saved)
}

/// Write a file only its owner can read. The file is created with mode
/// 0600 before anything is written to it, then moved into place.
fn write_private(path: &PathBuf, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("cloud"),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn save(saved: &Saved) -> std::io::Result<()> {
    let path = saved_path().ok_or_else(|| std::io::Error::other("no home folder"))?;
    write_private(&path, serde_json::to_string_pretty(saved)?.as_bytes())
}

pub fn delete_saved() {
    if let Some(path) = saved_path() {
        let _ = std::fs::remove_file(path);
    }
}

/// The Cloud address to use.
pub fn base_url() -> String {
    if let Some(url) = env_value(URL_ENV) {
        return url.trim_end_matches('/').to_string();
    }
    load_saved()
        .map(|s| s.url)
        .unwrap_or_else(|| DEFAULT_URL.to_string())
}

/// Where the token in use comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Env,
    Saved,
}

/// The token to send, and where it came from. A saved token counts only
/// when it was saved for the Cloud in use.
pub fn token(base: &str) -> Option<(String, Source)> {
    if let Some(token) = env_value(TOKEN_ENV) {
        return Some((token, Source::Env));
    }
    let saved = load_saved()?;
    (saved.url.trim_end_matches('/') == base).then_some((saved.token, Source::Saved))
}

pub fn load_pending() -> Pending {
    pending_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Best effort: losing it only means the next run starts a new request.
pub fn save_pending(pending: &Pending) {
    let Some(path) = pending_path() else { return };
    if pending.connect.is_none() && pending.live.is_empty() && !pending.signed_in_before {
        let _ = std::fs::remove_file(path);
        return;
    }
    if let Ok(text) = serde_json::to_string_pretty(pending) {
        let _ = write_private(&path, text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_shape() {
        let good = format!("clnd_{}", "A".repeat(43));
        assert!(is_token(&good));
        assert!(is_token(&format!("clnd_{}-_", "a".repeat(41))));
        assert!(!is_token(&format!("clnd_{}", "A".repeat(42))));
        assert!(!is_token(&format!("clnx_{}", "A".repeat(43))));
        assert!(!is_token(&format!("clnd_{}=", "A".repeat(42))));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cloud.json");
        write_private(&path, b"{}").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        write_private(&path, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"a\":1}");
    }
}
