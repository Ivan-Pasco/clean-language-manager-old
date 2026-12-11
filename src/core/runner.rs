//! Clean Runner management.
//!
//! `cln run` hands the compiled module to the `clean-runner` binary, which it
//! looks up under `~/.cleen/clean-runner/<version>/clean-runner` (highest
//! version wins) and then on PATH. The runner has its own release line at
//! <https://github.com/Ivan-Pasco/clean-runner/releases>, independent of the
//! compiler, so the manager pins a known-good runner version and installs it
//! alongside every compiler install and activation.

use crate::core::{
    config::Config,
    download::Downloader,
    github::{self, GitHubClient},
};
use crate::error::{CleenError, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

const RUNNER_REPO_OWNER: &str = "Ivan-Pasco";
const RUNNER_REPO_NAME: &str = "clean-runner";

/// Runner version installed by default. The runner is released separately
/// from the compiler, so this pin is bumped on purpose when a new runner
/// release has been checked against the compiler line this manager ships.
pub const PINNED_RUNNER_VERSION: &str = "0.2.14";

/// `~/.cleen/clean-runner/` — the directory `cln run` searches.
pub fn runners_dir(cleen_dir: &Path) -> PathBuf {
    cleen_dir.join("clean-runner")
}

/// File name of the runner binary on this platform.
fn runner_binary_name() -> &'static str {
    if cfg!(windows) {
        "clean-runner.exe"
    } else {
        "clean-runner"
    }
}

/// `~/.cleen/clean-runner/<version>/clean-runner`
pub fn runner_binary(cleen_dir: &Path, version: &str) -> PathBuf {
    runners_dir(cleen_dir)
        .join(version)
        .join(runner_binary_name())
}

/// Release asset name for this platform, e.g. `clean-runner-macos-aarch64.tar.gz`.
fn platform_asset_name() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("clean-runner-{os}-{arch}.{ext}")
}

/// Installed runner versions, newest first.
pub fn installed_versions(cleen_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(runners_dir(cleen_dir)) else {
        return Vec::new();
    };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().join(runner_binary_name()).is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    versions.sort_by_key(|a| std::cmp::Reverse(version_key(a)));
    versions
}

fn version_key(v: &str) -> Vec<u32> {
    v.trim_start_matches('v')
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Resolve the version argument of `cleen runner install`.
///
/// `None` installs the pinned version. `latest` asks GitHub for the newest
/// release. Anything else is an explicit version, with a leading `v` removed.
fn resolve_runner_version<F>(requested: Option<&str>, fetch_latest_tag: F) -> Result<String>
where
    F: FnOnce() -> anyhow::Result<String>,
{
    match requested {
        None => Ok(PINNED_RUNNER_VERSION.to_string()),
        Some(v) if github::is_latest_request(v) => {
            let tag = fetch_latest_tag().map_err(|e| CleenError::GitHubError {
                message: format!(
                    "Unable to fetch the latest Clean Runner release from \
                     https://github.com/{RUNNER_REPO_OWNER}/{RUNNER_REPO_NAME}/releases: {e}"
                ),
            })?;
            Ok(github::tag_to_version(&tag))
        }
        Some(v) => Ok(github::tag_to_version(v)),
    }
}

/// Make sure a runner is present so `cln run` works. Called after every
/// compiler install and activation. Installs the pinned version when no
/// runner is installed at all; a no-op otherwise.
pub fn ensure_installed(config: &mut Config) -> Result<()> {
    let installed = installed_versions(&config.cleen_dir);
    if let Some(newest) = installed.first() {
        if config.runner_version.as_deref() != Some(newest) {
            config.runner_version = Some(newest.clone());
            config.save()?;
        }
        return Ok(());
    }
    install_runner_into(config, None)
}

/// `cleen runner install [version]`
pub fn install_runner(version: Option<&str>) -> Result<()> {
    let mut config = Config::load()?;
    install_runner_into(&mut config, version)
}

fn install_runner_into(config: &mut Config, version: Option<&str>) -> Result<()> {
    let github_client = GitHubClient::new(config.github_api_token.clone());
    if version.is_some_and(github::is_latest_request) {
        println!("Fetching latest Clean Runner version...");
    }
    let runner_version = resolve_runner_version(version, || {
        github_client.get_latest_tag(RUNNER_REPO_OWNER, RUNNER_REPO_NAME)
    })?;

    let binary_path = runner_binary(&config.cleen_dir, &runner_version);
    if binary_path.is_file() {
        println!("✓ Clean Runner {runner_version} is already installed");
        record_version(config, &runner_version)?;
        return Ok(());
    }

    println!("Installing Clean Runner version: {runner_version}");
    let tag_name = format!("v{runner_version}");
    let release = github_client
        .get_release_by_tag(RUNNER_REPO_OWNER, RUNNER_REPO_NAME, &tag_name)
        .map_err(|_| CleenError::RunnerVersionNotFound {
            version: runner_version.clone(),
        })?;

    let asset_name = platform_asset_name();
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .ok_or_else(|| CleenError::RunnerAssetNotFound {
            version: runner_version.clone(),
            platform: asset_name.clone(),
        })?;

    let version_dir = runners_dir(&config.cleen_dir).join(&runner_version);
    std::fs::create_dir_all(&version_dir)?;

    println!("Downloading {asset_name}...");
    let downloader = Downloader::new();
    let download_path = version_dir.join(&asset.name);
    downloader.download_file(&asset.browser_download_url, &download_path)?;

    println!("Extracting...");
    downloader
        .extract_archive(&download_path, &version_dir)
        .map_err(|_| CleenError::ExtractionError {
            path: download_path.clone(),
        })?;
    let _ = std::fs::remove_file(&download_path);

    if !binary_path.is_file() {
        // The archive did not contain the binary at its root; look one
        // level down in case the release packs a directory.
        if let Some(found) = find_binary(&version_dir) {
            std::fs::rename(&found, &binary_path)?;
        }
    }
    if !binary_path.is_file() {
        return Err(CleenError::BinaryNotFound {
            name: runner_binary_name().to_string(),
        });
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&binary_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&binary_path, perms)?;
    }
    crate::utils::fs::strip_macos_xattrs_recursive(&version_dir);

    match Command::new(&binary_path).arg("--version").output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            println!("✅ Clean Runner installed: {}", text.trim());
        }
        Ok(out) => {
            eprintln!(
                "⚠️  Clean Runner {runner_version} was installed but '--version' failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Err(e) => {
            eprintln!(
                "⚠️  Clean Runner {runner_version} was installed but cannot be executed: {e}"
            );
        }
    }

    record_version(config, &runner_version)?;
    println!("   Location: {}", binary_path.display());
    Ok(())
}

fn record_version(config: &mut Config, version: &str) -> Result<()> {
    if config.runner_version.as_deref() != Some(version) {
        config.runner_version = Some(version.to_string());
        config.save()?;
    }
    Ok(())
}

fn find_binary(dir: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_binary(&path) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(runner_binary_name()) {
            return Some(path);
        }
    }
    None
}

/// `cleen runner list`
pub fn list_versions() -> Result<()> {
    let config = Config::load()?;
    let versions = installed_versions(&config.cleen_dir);
    if versions.is_empty() {
        println!("No Clean Runner versions installed");
        println!();
        println!("To install Clean Runner:");
        println!("   cleen runner install");
        return Ok(());
    }
    println!("Installed Clean Runner versions ('cln run' uses the newest):");
    for v in &versions {
        let marker = if config.runner_version.as_deref() == Some(v) {
            "* "
        } else {
            "  "
        };
        println!("{marker}{v}");
    }
    Ok(())
}

/// `cleen runner uninstall <version>`
pub fn uninstall_version(version: &str) -> Result<()> {
    let mut config = Config::load()?;
    let version = github::tag_to_version(version);
    let version_dir = runners_dir(&config.cleen_dir).join(&version);
    if !version_dir.is_dir() {
        return Err(CleenError::RunnerVersionNotInstalled { version });
    }
    std::fs::remove_dir_all(&version_dir)?;
    config.runner_version = installed_versions(&config.cleen_dir).first().cloned();
    config.save()?;
    println!("✓ Uninstalled Clean Runner {version}");
    if config.runner_version.is_none() {
        println!("⚠️  No Clean Runner left. 'cln run' needs one: cleen runner install");
    }
    Ok(())
}

/// `cleen runner status`
pub fn show_status() -> Result<()> {
    let config = Config::load()?;
    println!("Clean Runner Status");
    println!("===================");
    println!();
    let versions = installed_versions(&config.cleen_dir);
    match versions.first() {
        Some(newest) => {
            let path = runner_binary(&config.cleen_dir, newest);
            println!("Used by 'cln run': {newest}");
            println!("Binary:            {}", path.display());
            if let Ok(out) = Command::new(&path).arg("--version").output() {
                if out.status.success() {
                    println!(
                        "Version info:      {}",
                        String::from_utf8_lossy(&out.stdout).trim()
                    );
                }
            }
            println!("Installed versions: {}", versions.len());
        }
        None => {
            println!("No Clean Runner is installed");
            println!();
            println!("To install Clean Runner:");
            println!("   cleen runner install");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_repo_and_pin() {
        assert_eq!(RUNNER_REPO_OWNER, "Ivan-Pasco");
        assert_eq!(RUNNER_REPO_NAME, "clean-runner");
        assert_eq!(PINNED_RUNNER_VERSION, "0.2.14");
    }

    #[test]
    fn asset_name_matches_release_naming() {
        let name = platform_asset_name();
        assert!(name.starts_with("clean-runner-"));
        assert!(name.ends_with(".tar.gz") || name.ends_with(".zip"));
        assert!(name.contains("-macos-") || name.contains("-linux-") || name.contains("-windows-"));
        assert!(name.contains("-aarch64.") || name.contains("-x86_64."));
    }

    #[test]
    fn no_version_installs_the_pin_without_a_network_call() {
        let v = resolve_runner_version(None, || panic!("must not query GitHub")).unwrap();
        assert_eq!(v, PINNED_RUNNER_VERSION);
    }

    #[test]
    fn latest_resolves_through_github() {
        let v = resolve_runner_version(Some("latest"), || Ok("v0.3.0".to_string())).unwrap();
        assert_eq!(v, "0.3.0");
        assert!(
            resolve_runner_version(Some("LATEST"), || Err(anyhow::anyhow!("offline"))).is_err()
        );
    }

    #[test]
    fn explicit_version_strips_v_prefix() {
        let v = resolve_runner_version(Some("v0.1.1"), || unreachable!()).unwrap();
        assert_eq!(v, "0.1.1");
    }

    fn write_runner(cleen_dir: &Path, version: &str) {
        let dir = runners_dir(cleen_dir).join(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(runner_binary_name()), "").unwrap();
    }

    // Regression: issue #4 — `cln run` picks the highest version directory
    // that holds a binary, so the listing must sort the same way.
    #[test]
    fn installed_versions_newest_first_and_skips_empty_dirs() {
        let home = tempfile::tempdir().unwrap();
        for v in ["0.1.1", "0.2.2", "0.2.10"] {
            write_runner(home.path(), v);
        }
        std::fs::create_dir_all(runners_dir(home.path()).join("9.9.9")).unwrap();
        assert_eq!(
            installed_versions(home.path()),
            vec!["0.2.10", "0.2.2", "0.1.1"]
        );
    }

    #[test]
    fn no_runner_dir_means_nothing_installed() {
        let home = tempfile::tempdir().unwrap();
        assert!(installed_versions(home.path()).is_empty());
    }
}
