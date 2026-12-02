//! Self-update awareness for the `cleen` binary.
//!
//! Policy:
//! - At most once a day, any command asks GitHub for the newest `cleen`
//!   release and caches the tag in `config.json`. The lookup is silent on
//!   failure so an offline machine never sees an error from it.
//! - Every command then prints a one-line notice on stderr while a newer
//!   `cleen` is known. Nothing is replaced behind the user's back; the
//!   explicit `cleen self-update` command does that.
//! - A pending *major* upgrade blocks `cleen install`. A new major usually
//!   changes the release layout the manager has to understand, so letting
//!   an old manager install a new compiler is how broken toolchains happen.
//!   The manager itself is never blocked, so recovery is always possible.
//!
//! Escape hatches:
//! - `CLEEN_UPDATE_CHECK=off` disables the lookup and the notice.
//! - `CLEEN_ALLOW_OUTDATED=1` lets `cleen install` run despite a pending
//!   major upgrade (for example on a machine that cannot update yet).
//! - `check_updates = false` in `config.json` disables both as well.

use crate::core::config::Config;
use crate::core::github::GitHubClient;
use crate::error::{CleenError, Result};

pub const REPO_OWNER: &str = "Ivan-Pasco";
pub const REPO_NAME: &str = "clean-language-manager-old";

/// Version of the running `cleen` binary, without a `v` prefix.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn env_is_off(name: &str) -> bool {
    std::env::var(name)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "off" | "0" | "false" | "no"
            )
        })
        .unwrap_or(false)
}

fn env_is_on(name: &str) -> bool {
    std::env::var(name)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// `true` when the user switched the whole mechanism off.
pub fn disabled() -> bool {
    env_is_off("CLEEN_UPDATE_CHECK")
}

/// Parse `1.2.3` or `v1.2.3` into `[major, minor, patch]`. Missing or
/// non-numeric parts read as `0`, so a malformed tag can never look newer
/// than a real version by accident.
fn parse_version(version: &str) -> [u32; 3] {
    let normalized = version.trim().trim_start_matches('v');
    let parts: Vec<&str> = normalized.split('.').collect();
    [
        parts.first().and_then(|s| s.parse().ok()).unwrap_or(0),
        parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
        parts.get(2).and_then(|s| s.parse().ok()).unwrap_or(0),
    ]
}

/// `true` when `latest` is strictly newer than `current`.
pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}

/// `true` when moving from `current` to `latest` changes the major number.
/// Only meaningful when `latest` is newer.
pub fn is_major_upgrade(current: &str, latest: &str) -> bool {
    is_newer(latest, current) && parse_version(latest)[0] > parse_version(current)[0]
}

/// The notice to show for a known `latest`, or `None` when nothing is newer.
pub fn notice_for(current: &str, latest: &str) -> Option<String> {
    if !is_newer(latest, current) {
        return None;
    }
    let latest = latest.trim().trim_start_matches('v');
    if is_major_upgrade(current, latest) {
        Some(format!(
            "⚠️  cleen {latest} is available (you have {current}). This is a major upgrade: \
             `cleen install` is paused until you run `cleen self-update`."
        ))
    } else {
        Some(format!(
            "💡 cleen {latest} is available (you have {current}). Run `cleen self-update` to upgrade."
        ))
    }
}

/// The error returned by `cleen install` while a major upgrade is pending.
pub fn major_upgrade_block_message(current: &str, latest: &str) -> String {
    let latest = latest.trim().trim_start_matches('v');
    format!(
        "cleen {current} is too old to install compiler releases: cleen {latest} is available \
         and the major version changed.\n\
         Run `cleen self-update` first, then retry.\n\
         To proceed anyway, set CLEEN_ALLOW_OUTDATED=1."
    )
}

/// Ask GitHub for the newest `cleen` tag and cache it. Returns the tag.
pub fn refresh_now(config: &mut Config) -> Result<String> {
    let github = GitHubClient::new(config.github_api_token.clone());
    let tag = github.get_latest_tag(REPO_OWNER, REPO_NAME)?;
    config.latest_self_version = Some(tag.trim_start_matches('v').to_string());
    config.update_last_self_check_time()?;
    Ok(tag)
}

/// Refresh the cached latest version if the daily interval has passed.
/// Silent on any failure; returns the cached latest version, if any.
pub fn refresh_if_due() -> Option<String> {
    if disabled() {
        return None;
    }
    let mut config = Config::load().ok()?;
    if config.should_check_self_updates() {
        // A failed lookup still counts as a check so an offline machine
        // does not retry on every single command.
        if refresh_now(&mut config).is_err() {
            let _ = config.update_last_self_check_time();
        }
    }
    config.latest_self_version.clone()
}

/// Print the upgrade notice on stderr when a newer `cleen` is known.
pub fn print_notice() {
    if disabled() {
        return;
    }
    let Ok(config) = Config::load() else { return };
    if !config.check_updates {
        return;
    }
    let Some(latest) = config.latest_self_version.as_deref() else {
        return;
    };
    if let Some(notice) = notice_for(current_version(), latest) {
        eprintln!();
        eprintln!("{notice}");
    }
}

/// Refuse to continue while a major `cleen` upgrade is pending.
///
/// Called at the start of `cleen install`. Uses the cached latest version
/// (refreshing it first when due), so an offline machine with no cache is
/// never blocked.
pub fn ensure_no_major_upgrade_pending() -> Result<()> {
    if disabled() || env_is_on("CLEEN_ALLOW_OUTDATED") {
        return Ok(());
    }
    let Ok(config) = Config::load() else {
        return Ok(());
    };
    if !config.check_updates {
        return Ok(());
    }
    let latest = match refresh_if_due().or(config.latest_self_version) {
        Some(v) => v,
        None => return Ok(()),
    };
    if is_major_upgrade(current_version(), &latest) {
        return Err(CleenError::UpdateError {
            message: major_upgrade_block_message(current_version(), &latest),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_detection_handles_v_prefix_and_each_component() {
        assert!(is_newer("v0.5.39", "0.5.38"));
        assert!(is_newer("0.6.0", "0.5.99"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.5.38", "0.5.38"));
        assert!(!is_newer("v0.5.38", "0.5.38"));
        assert!(!is_newer("0.5.37", "0.5.38"));
    }

    #[test]
    fn malformed_latest_is_never_newer() {
        assert!(!is_newer("", "0.5.38"));
        assert!(!is_newer("latest", "0.5.38"));
        assert!(!is_newer("v", "0.5.38"));
    }

    #[test]
    fn major_upgrade_only_when_major_number_grows() {
        assert!(is_major_upgrade("0.5.38", "1.0.0"));
        assert!(is_major_upgrade("0.5.38", "v2.1.0"));
        assert!(!is_major_upgrade("0.5.38", "0.6.0"));
        assert!(!is_major_upgrade("0.5.38", "0.5.39"));
        assert!(!is_major_upgrade("1.2.0", "1.9.0"));
        // Downgrades are not upgrades, even across majors.
        assert!(!is_major_upgrade("2.0.0", "1.9.9"));
    }

    #[test]
    fn notice_is_absent_when_up_to_date() {
        assert_eq!(notice_for("0.5.38", "0.5.38"), None);
        assert_eq!(notice_for("0.5.38", "v0.5.38"), None);
        assert_eq!(notice_for("0.5.38", "0.5.1"), None);
    }

    #[test]
    fn minor_notice_suggests_self_update_without_blocking() {
        let n = notice_for("0.5.38", "v0.5.40").expect("newer version should notify");
        assert!(n.contains("0.5.40"));
        assert!(n.contains("0.5.38"));
        assert!(n.contains("cleen self-update"));
        assert!(!n.contains("paused"));
    }

    #[test]
    fn major_notice_says_install_is_paused() {
        let n = notice_for("0.5.38", "1.0.0").expect("major version should notify");
        assert!(n.contains("major upgrade"));
        assert!(n.contains("paused"));
        assert!(n.contains("cleen self-update"));
    }

    #[test]
    fn block_message_names_both_versions_and_the_override() {
        let m = major_upgrade_block_message("0.5.38", "v1.0.0");
        assert!(m.contains("0.5.38"));
        assert!(m.contains("1.0.0"));
        assert!(!m.contains("v1.0.0"));
        assert!(m.contains("cleen self-update"));
        assert!(m.contains("CLEEN_ALLOW_OUTDATED=1"));
    }

    #[test]
    fn current_version_matches_cargo_manifest() {
        assert_eq!(current_version(), env!("CARGO_PKG_VERSION"));
        assert!(!current_version().starts_with('v'));
    }
}
