use crate::core::{
    config::Config,
    frame, github, runner,
    shim::ShimManager,
    version::{normalize, VersionInfo, VersionManager},
};
use crate::error::{CleenError, Result};

pub fn use_version(version: &str, is_frame: bool) -> Result<()> {
    if is_frame {
        // Switch Frame CLI version
        return frame::use_frame_version(version);
    }

    // Switch compiler version
    let mut config = Config::load()?;
    let version_manager = VersionManager::new(config.clone());

    // `cleen use latest` means the newest version installed on this machine.
    let clean_version = if github::is_latest_request(version) {
        newest_installed(&version_manager.list_installed_versions()?)
            .ok_or(CleenError::NoVersionsInstalled)?
    } else {
        normalize::to_clean_version(version)
    };

    // Validate version format
    version_manager.validate_version(&clean_version)?;

    // Check if version is installed (using clean version)
    if !version_manager.is_version_installed(&clean_version) {
        return Err(CleenError::VersionNotFound {
            version: clean_version.clone(),
        });
    }

    activate(&mut config, &clean_version)?;

    println!("Now using Clean Language version {clean_version}");
    println!();
    println!("Verify with: cln --version");

    Ok(())
}

/// Make `version` the global active compiler: record it in the config,
/// point the `cln` shim at it, and make sure a Clean Runner is present so
/// `cln run` works. A runner download failure is reported but does not
/// undo the activation.
pub fn activate(config: &mut Config, version: &str) -> Result<()> {
    config.set_active_version(version.to_string())?;

    let shim_manager = ShimManager::new(config.clone());
    shim_manager.create_shim(version)?;

    ensure_runner(config);
    Ok(())
}

/// Install the pinned Clean Runner when none is present (issue #4). Prints
/// a warning with the manual command when that fails, so a network error
/// on the runner never hides a successful compiler install.
pub fn ensure_runner(config: &mut Config) {
    if let Err(e) = runner::ensure_installed(config) {
        eprintln!("⚠️  Clean Runner was not installed: {e}");
        eprintln!("   'cln run' needs it. Install it later with: cleen runner install");
    }
}

/// Newest installed version that has a working binary. `versions` is the
/// ascending list from `VersionManager::list_installed_versions`.
pub fn newest_installed(versions: &[VersionInfo]) -> Option<String> {
    versions
        .iter()
        .rev()
        .find(|v| v.is_valid)
        .map(|v| v.version.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn info(version: &str, is_valid: bool) -> VersionInfo {
        VersionInfo {
            version: version.to_string(),
            is_active: false,
            binary_path: PathBuf::from(version),
            is_valid,
        }
    }

    // Regression: issue #3 — `cleen use latest` must resolve to the newest
    // installed version instead of looking for a directory named `latest`.
    #[test]
    fn latest_is_the_newest_valid_install() {
        let versions = vec![
            info("0.33.190", true),
            info("0.33.197", true),
            info("0.33.198", false),
        ];
        assert_eq!(newest_installed(&versions).as_deref(), Some("0.33.197"));
    }

    #[test]
    fn latest_with_nothing_installed_is_none() {
        assert_eq!(newest_installed(&[]), None);
        assert_eq!(newest_installed(&[info("0.1.0", false)]), None);
    }
}
