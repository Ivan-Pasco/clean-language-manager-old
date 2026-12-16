//! Opening a page in the person's browser.

use std::process::{Command, Stdio};

const CI_ENV_VARS: &[&str] = &[
    "CI",
    "CONTINUOUS_INTEGRATION",
    "GITHUB_ACTIONS",
    "GITLAB_CI",
    "BUILDKITE",
    "JENKINS_URL",
];

fn set(name: &str) -> bool {
    std::env::var(name).map(|v| !v.is_empty()).unwrap_or(false)
}

/// False when there is no browser to open here: CI, a remote (SSH)
/// session, Linux without a display, or `CLEEN_NO_BROWSER` set.
pub fn available() -> bool {
    if set("CLEEN_NO_BROWSER") || CI_ENV_VARS.iter().any(|v| set(v)) {
        return false;
    }
    if set("SSH_CONNECTION") || set("SSH_TTY") {
        return false;
    }
    if cfg!(target_os = "linux") && !set("DISPLAY") && !set("WAYLAND_DISPLAY") {
        return false;
    }
    true
}

/// Open `url`; true when the system's opener accepted it.
pub fn open(url: &str) -> bool {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(url);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Open `url` when a browser is available here.
pub fn open_if_available(url: &str) -> bool {
    available() && open(url)
}
