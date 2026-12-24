//! `cleen frame install <v>` on an already-installed frame version
//! re-asserts the per-plugin pins recorded in the meta-bundle manifest
//! (`reactivate_frame_plugins`). Issue #7: it re-copied every plugin root
//! even when the pin was already right, which on macOS evicted every root
//! into a `*.locked-*` graveyard, replaced locally rebuilt `plugin.wasm`
//! files, and never pruned the graveyards.
//!
//! Asserts:
//!   - a plugin whose `.active-version` already matches is left untouched
//!     (its root `plugin.wasm` is not replaced);
//!   - a plugin whose pin drifted is re-activated;
//!   - eviction graveyards are pruned after a re-activation.

use cleen::core::config::Config;
use cleen::core::frame::reactivate_frame_plugins;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn test_config(cleen_dir: &Path) -> Config {
    Config {
        active_version: None,
        frame_version: None,
        server_version: None,
        runner_version: None,
        cleen_dir: cleen_dir.to_path_buf(),
        auto_cleanup: false,
        github_api_token: None,
        check_updates: false,
        auto_offer_frame: false,
        last_update_check: None,
        last_self_update_check: None,
        latest_self_version: None,
    }
}

/// Lay out `<plugins>/<name>/<version>/{plugin.toml,plugin.wasm}`.
fn install_version(config: &Config, name: &str, version: &str) {
    let dir = config.get_plugin_version_dir(name, version);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!("version = \"{version}\"\n"),
    )
    .unwrap();
    fs::write(dir.join("plugin.wasm"), format!("release {version}")).unwrap();
}

/// Activation root: `.active-version` plus a root `plugin.wasm`.
fn activate_root(config: &Config, name: &str, version: &str, wasm: &str) {
    let root = config.get_plugin_dir(name);
    fs::write(root.join(".active-version"), version).unwrap();
    fs::write(root.join("plugin.wasm"), wasm).unwrap();
}

fn write_manifest(config: &Config, frame_version: &str, plugins: &[(&str, &str)]) {
    let dir = config.get_frame_versions_dir().join(frame_version);
    fs::create_dir_all(&dir).unwrap();
    let map: std::collections::BTreeMap<_, _> = plugins.iter().cloned().collect();
    fs::write(
        dir.join("plugins.json"),
        serde_json::to_string(&map).unwrap(),
    )
    .unwrap();
}

#[test]
fn current_pin_is_left_alone() {
    let tmp = TempDir::new().unwrap();
    let config = test_config(tmp.path());
    install_version(&config, "frame.server", "3.1.2");
    activate_root(&config, "frame.server", "3.1.2", "rebuilt locally");
    write_manifest(&config, "3.0.63", &[("frame.server", "3.1.2")]);

    let missing = reactivate_frame_plugins(&config, "3.0.63").unwrap();

    assert!(missing.is_empty());
    let root_wasm =
        fs::read_to_string(config.get_plugin_dir("frame.server").join("plugin.wasm")).unwrap();
    assert_eq!(
        root_wasm, "rebuilt locally",
        "a current pin must not be re-copied"
    );
}

#[test]
fn drifted_pin_is_reactivated_and_graveyards_pruned() {
    let tmp = TempDir::new().unwrap();
    let config = test_config(tmp.path());
    install_version(&config, "frame.ui", "2.12.24");
    install_version(&config, "frame.ui", "2.12.25");
    activate_root(&config, "frame.ui", "2.12.24", "release 2.12.24");
    write_manifest(&config, "3.0.63", &[("frame.ui", "2.12.25")]);

    let plugins_dir = config.get_plugins_dir();
    let graveyard = plugins_dir.join("frame.ui.locked-1798149247746414000-88896");
    fs::create_dir_all(&graveyard).unwrap();
    fs::write(graveyard.join("plugin.wasm"), "old").unwrap();

    let missing = reactivate_frame_plugins(&config, "3.0.63").unwrap();

    assert!(missing.is_empty());
    let root = config.get_plugin_dir("frame.ui");
    assert_eq!(
        fs::read_to_string(root.join(".active-version")).unwrap(),
        "2.12.25"
    );
    assert_eq!(
        fs::read_to_string(root.join("plugin.wasm")).unwrap(),
        "release 2.12.25"
    );
    assert!(
        !graveyard.exists(),
        "graveyards left by eviction must be pruned"
    );
}
