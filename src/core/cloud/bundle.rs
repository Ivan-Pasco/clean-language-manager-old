//! Builds an app and packs it as a Cloud bundle, format 1
//! (`clean-cloud/system-documents/BUNDLE_FORMAT.md`).
//!
//! ```text
//! bundle.toml
//! dist/server.wasm, dist/build-manifest.json   cln compile --plugins
//! dist/frontend.wasm                           when the manifest lists it
//! public/**                                    the project's public/ folder
//! runtime/frame-ui-loader.js                   when the app uses frame.ui
//! ```
//!
//! The compiler writes into a temporary folder, so nothing lands in the
//! project. The manager never reads `.cln` source: which plugins the app
//! uses, and whether it needs a database, come from the compiled module's
//! imports and the compiler's build manifest.

use super::wasm_imports::imported_names;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The program every bundle starts from (BUNDLE_FORMAT.md §2).
pub const ENTRY: &str = "main.cln";

/// Limits Cloud announces in `GET /v1/toolchain` (BUNDLE_FORMAT.md §5).
#[derive(Debug, Clone)]
pub struct Limits {
    pub compressed_bytes: u64,
    pub unpacked_bytes: u64,
    pub files: u64,
    pub file_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            compressed_bytes: 50 * 1024 * 1024,
            unpacked_bytes: 200 * 1024 * 1024,
            files: 5000,
            file_bytes: 100 * 1024 * 1024,
        }
    }
}

impl Limits {
    pub fn from_json(v: &Value) -> Limits {
        let d = Limits::default();
        let get = |k: &str, fallback: u64| v.get(k).and_then(Value::as_u64).unwrap_or(fallback);
        Limits {
            compressed_bytes: get("compressed_bytes", d.compressed_bytes),
            unpacked_bytes: get("unpacked_bytes", d.unpacked_bytes),
            files: get("files", d.files),
            file_bytes: get("file_bytes", d.file_bytes),
        }
    }
}

pub struct Inputs<'a> {
    pub project_dir: &'a Path,
    pub app_name: &'a str,
    pub compiler: &'a Path,
    pub plugins_dir: &'a Path,
    pub server_version: &'a str,
    pub limits: Limits,
    /// Ask the compiler for JSON diagnostics (for `--json`).
    pub json_diagnostics: bool,
}

#[derive(Debug)]
pub struct Built {
    pub path: PathBuf,
    pub bytes: u64,
    pub wasm_bytes: u64,
    pub needs_database: bool,
    pub compiler_version: String,
    pub server_version: String,
    pub plugins: BTreeMap<String, String>,
    pub files: usize,
    work: PathBuf,
}

impl Drop for Built {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

#[derive(Debug)]
pub enum BuildError {
    /// No `main.cln` in the folder.
    NoEntry,
    /// The compiler isn't installed.
    NoCompiler(PathBuf),
    /// The compiler found errors. `output` is what it printed;
    /// `diagnostics` its JSON diagnostics when asked for.
    Compile {
        output: String,
        diagnostics: Value,
    },
    /// The bundle is over one of Cloud's limits.
    TooLarge(String),
    Other(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::NoEntry => write!(f, "There's no {ENTRY} in this folder."),
            BuildError::NoCompiler(p) => write!(
                f,
                "The Clean compiler isn't installed at {}. Install it: cleen install latest",
                p.display()
            ),
            BuildError::Compile { .. } => write!(f, "The app has errors, so it can't be built."),
            BuildError::TooLarge(m) | BuildError::Other(m) => write!(f, "{m}"),
        }
    }
}

fn other(e: impl std::fmt::Display) -> BuildError {
    BuildError::Other(e.to_string())
}

fn temp_dir() -> Result<PathBuf, BuildError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("cleen-deploy-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(other)?;
    Ok(dir)
}

/// `[app] name`: `[a-z0-9-]`, 1–40 characters, starting with a letter.
pub fn bundle_app_name(project: &str) -> String {
    let mut name: String = project
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    name = name
        .trim_start_matches(|c: char| !c.is_ascii_lowercase())
        .to_string();
    name.truncate(40);
    let name = name.trim_end_matches('-').to_string();
    if name.is_empty() {
        "app".to_string()
    } else {
        name
    }
}

fn sha256_file(path: &Path) -> Result<String, BuildError> {
    let bytes = std::fs::read(path).map_err(other)?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

/// Regular files under `dir`, as `/`-separated paths relative to it. Links
/// and other special files are left out (a bundle may not hold them).
fn list_files(dir: &Path) -> Result<Vec<String>, BuildError> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).map_err(other)? {
            let entry = entry.map_err(other)?;
            let kind = entry.file_type().map_err(other)?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".DS_Store" {
                continue;
            }
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                let rel = entry
                    .path()
                    .strip_prefix(dir)
                    .map_err(other)?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(rel);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The bridge function names each installed plugin declares, by plugin.
fn plugin_bridges(plugins_dir: &Path) -> BTreeMap<String, (String, BTreeSet<String>)> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.contains(".locked-") {
            continue;
        }
        let dir = entry.path();
        let active = std::fs::read_to_string(dir.join(".active-version"))
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let manifest = active
            .as_ref()
            .map(|v| dir.join(v).join("plugin.toml"))
            .filter(|p| p.exists())
            .unwrap_or_else(|| dir.join("plugin.toml"));
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        let Ok(toml) = text.parse::<toml::Value>() else {
            continue;
        };
        let version = active.unwrap_or_else(|| {
            toml.get("plugin")
                .and_then(|p| p.get("version"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        });
        let functions: BTreeSet<String> = toml
            .get("bridge")
            .and_then(|b| b.get("functions"))
            .and_then(|f| f.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|f| f.get("name").and_then(|n| n.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if !version.is_empty() {
            out.insert(name, (version, functions));
        }
    }
    out
}

/// Plugins the app uses: each plugin that alone declares a function the
/// app imports, and each plugin the build manifest names.
fn plugins_used(
    imports: &BTreeSet<String>,
    manifest: &Value,
    installed: &BTreeMap<String, (String, BTreeSet<String>)>,
) -> BTreeMap<String, String> {
    let mut declared_by: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, functions) in installed.values() {
        for f in functions {
            *declared_by.entry(f.as_str()).or_default() += 1;
        }
    }
    let mut used = BTreeSet::new();
    for (name, (_, functions)) in installed {
        if functions
            .iter()
            .any(|f| imports.contains(f) && declared_by.get(f.as_str()) == Some(&1))
        {
            used.insert(name.clone());
        }
    }
    let mut named = Vec::new();
    for artifact in manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(p) = artifact.get("source_plugin").and_then(Value::as_str) {
            named.push(p.to_string());
        }
    }
    for callback in manifest
        .get("callbacks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for key in ["plugin_target", "declared_by_plugin"] {
            if let Some(p) = callback.get(key).and_then(Value::as_str) {
                named.push(p.to_string());
            }
        }
    }
    if let Some(state) = manifest.get("build_state").and_then(Value::as_object) {
        for key in state.keys() {
            let head = key.split(':').next().unwrap_or(key);
            named.push(head.trim_end_matches(".loaded").to_string());
        }
    }
    for p in named {
        if installed.contains_key(&p) {
            used.insert(p);
        }
    }
    used.into_iter()
        .filter_map(|p| installed.get(&p).map(|(v, _)| (p, v.clone())))
        .collect()
}

/// A database is needed when the module imports one of the host's
/// database functions (`_db_*`, HOST_BRIDGE.md).
pub fn needs_database(imports: &BTreeSet<String>) -> bool {
    imports.iter().any(|name| name.starts_with("_db_"))
}

fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// Run the compiler. Its output goes to `work/dist`.
fn compile(inputs: &Inputs<'_>, dist: &Path) -> Result<(), BuildError> {
    if !inputs.compiler.exists() {
        return Err(BuildError::NoCompiler(inputs.compiler.to_path_buf()));
    }
    let mut cmd = Command::new(inputs.compiler);
    cmd.arg("compile").arg("--plugins");
    if inputs.json_diagnostics {
        cmd.arg("--json");
    }
    cmd.arg("-o")
        .arg(dist.join("server.wasm"))
        .arg(ENTRY)
        .current_dir(inputs.project_dir);
    let out = cmd.output().map_err(other)?;
    if out.status.success() && dist.join("server.wasm").exists() {
        return Ok(());
    }
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let diagnostics = if inputs.json_diagnostics {
        serde_json::from_str(stdout.trim()).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let mut output = String::new();
    if !inputs.json_diagnostics {
        output.push_str(&stdout);
    }
    output.push_str(&stderr);
    Err(BuildError::Compile {
        output: output.trim_end().to_string(),
        diagnostics,
    })
}

/// Build the app in `inputs.project_dir` and pack it.
pub fn build(inputs: Inputs<'_>) -> Result<Built, BuildError> {
    if !inputs.project_dir.join(ENTRY).is_file() {
        return Err(BuildError::NoEntry);
    }
    let work = temp_dir()?;
    let result = build_in(&inputs, &work);
    match result {
        Ok(mut built) => {
            built.work = work;
            Ok(built)
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&work);
            Err(e)
        }
    }
}

fn build_in(inputs: &Inputs<'_>, work: &Path) -> Result<Built, BuildError> {
    // 1. Compile.
    let out = work.join("out");
    let dist_out = out.join("dist");
    std::fs::create_dir_all(&dist_out).map_err(other)?;
    compile(inputs, &dist_out)?;

    let manifest_text = std::fs::read_to_string(dist_out.join("build-manifest.json"))
        .map_err(|_| other("The compiler wrote no build-manifest.json."))?;
    let manifest: Value = serde_json::from_str(&manifest_text).map_err(other)?;
    let compiler_version = manifest
        .get("compiler_version")
        .and_then(Value::as_str)
        .ok_or_else(|| other("The build manifest has no compiler_version."))?
        .to_string();

    // 2. Lay out the bundle (§2).
    let root = work.join("bundle");
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).map_err(other)?;
    std::fs::copy(dist_out.join("server.wasm"), dist.join("server.wasm")).map_err(other)?;
    std::fs::write(dist.join("build-manifest.json"), &manifest_text).map_err(other)?;
    let lists_frontend = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|a| a.get("path_relative").and_then(Value::as_str) == Some("frontend.wasm"));
    if lists_frontend && dist_out.join("frontend.wasm").exists() {
        std::fs::copy(dist_out.join("frontend.wasm"), dist.join("frontend.wasm")).map_err(other)?;
    }

    let public = inputs.project_dir.join("public");
    if public.is_dir() {
        for rel in list_files(&public)? {
            let to = root.join("public").join(&rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(other)?;
            }
            std::fs::copy(public.join(&rel), &to).map_err(other)?;
        }
    }

    let wasm = std::fs::read(dist.join("server.wasm")).map_err(other)?;
    let mut imports: BTreeSet<String> = imported_names(&wasm)
        .map_err(|e| other(format!("Couldn't read the compiled app: {e}")))?
        .into_iter()
        .collect();
    if dist.join("frontend.wasm").exists() {
        if let Ok(names) =
            imported_names(&std::fs::read(dist.join("frontend.wasm")).map_err(other)?)
        {
            imports.extend(names);
        }
    }
    let server_imports: BTreeSet<String> = imported_names(&wasm)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let needs_database = needs_database(&server_imports);
    let plugins = plugins_used(&imports, &manifest, &plugin_bridges(inputs.plugins_dir));

    if plugins.contains_key("frame.ui") {
        let loader = inputs
            .plugins_dir
            .join("frame.ui")
            .join("runtime")
            .join("loader.js");
        if loader.is_file() {
            std::fs::create_dir_all(root.join("runtime")).map_err(other)?;
            std::fs::copy(&loader, root.join("runtime").join("frame-ui-loader.js"))
                .map_err(other)?;
        }
    }

    // 3. Check the limits before packing (§5).
    let files = list_files(&root)?;
    let limits = &inputs.limits;
    if files.len() as u64 > limits.files {
        return Err(BuildError::TooLarge(format!(
            "The app has {} files; Clean Cloud takes up to {}.",
            files.len(),
            limits.files
        )));
    }
    let mut unpacked = 0u64;
    for rel in &files {
        if rel.len() > 255 {
            return Err(other(format!(
                "The path {rel} is longer than 255 characters."
            )));
        }
        let size = std::fs::metadata(root.join(rel)).map_err(other)?.len();
        if size > limits.file_bytes {
            return Err(BuildError::TooLarge(format!(
                "{rel} is {}; Clean Cloud takes files up to {}.",
                human_bytes(size),
                human_bytes(limits.file_bytes)
            )));
        }
        unpacked += size;
    }
    if unpacked > limits.unpacked_bytes {
        return Err(BuildError::TooLarge(format!(
            "The app is {} unpacked; Clean Cloud takes up to {}.",
            human_bytes(unpacked),
            human_bytes(limits.unpacked_bytes)
        )));
    }

    // 4. bundle.toml (§3), written last because it hashes everything else.
    let mut toml = vec![
        "format = 1".to_string(),
        String::new(),
        "[app]".to_string(),
        format!("name = {}", toml_string(&bundle_app_name(inputs.app_name))),
        format!("needs_database = {needs_database}"),
        String::new(),
        "[toolchain]".to_string(),
        format!("compiler = {}", toml_string(&compiler_version)),
        format!("server = {}", toml_string(inputs.server_version)),
        String::new(),
        "[toolchain.plugins]".to_string(),
    ];
    for (name, version) in &plugins {
        toml.push(format!("{} = {}", toml_string(name), toml_string(version)));
    }
    toml.push(String::new());
    toml.push("[files]".to_string());
    for rel in &files {
        toml.push(format!(
            "{} = \"sha256:{}\"",
            toml_string(rel),
            sha256_file(&root.join(rel))?
        ));
    }
    toml.push(String::new());
    std::fs::write(root.join("bundle.toml"), toml.join("\n")).map_err(other)?;

    // 5. Pack: entries at the archive root (§1), regular files only.
    let path = work.join(format!("{}.tar.gz", bundle_app_name(inputs.app_name)));
    {
        let file = std::fs::File::create(&path).map_err(other)?;
        let mut tar = tar::Builder::new(GzEncoder::new(file, Compression::default()));
        let mut entries = vec!["bundle.toml".to_string()];
        entries.extend(files.iter().cloned());
        for rel in &entries {
            let data = std::fs::read(root.join(rel)).map_err(other)?;
            let mut header = tar::Header::new_ustar();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mtime(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            );
            tar.append_data(&mut header, rel, data.as_slice())
                .map_err(other)?;
        }
        tar.into_inner().map_err(other)?.finish().map_err(other)?;
    }
    let bytes = std::fs::metadata(&path).map_err(other)?.len();
    if bytes > limits.compressed_bytes {
        return Err(BuildError::TooLarge(format!(
            "The bundle is {}; Clean Cloud takes up to {}.",
            human_bytes(bytes),
            human_bytes(limits.compressed_bytes)
        )));
    }

    Ok(Built {
        path,
        bytes,
        wasm_bytes: wasm.len() as u64,
        needs_database,
        compiler_version,
        server_version: inputs.server_version.to_string(),
        plugins,
        files: files.len(),
        work: PathBuf::new(),
    })
}

/// `1.4 MB`, `120 KB`, `512 bytes`.
pub fn human_bytes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{} KB", (n as f64 / 1_000.0).round() as u64)
    } else {
        format!("{n} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn app_names_follow_the_bundle_rules() {
        assert_eq!(bundle_app_name("booking"), "booking");
        assert_eq!(bundle_app_name("3d-shop"), "d-shop");
        assert_eq!(bundle_app_name("My App!"), "my-app");
        assert_eq!(bundle_app_name("123"), "app");
        assert_eq!(bundle_app_name(&"a".repeat(50)).len(), 40);
    }

    #[test]
    fn database_comes_from_the_hosts_db_functions() {
        let with: BTreeSet<String> = ["_http_route", "_db_query"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let without: BTreeSet<String> = ["_http_route", "_time_now"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert!(needs_database(&with));
        assert!(!needs_database(&without));
    }

    #[test]
    fn plugins_come_from_imports_and_the_manifest() {
        let set = |names: &[&str]| {
            names
                .iter()
                .map(|s| s.to_string())
                .collect::<BTreeSet<String>>()
        };
        let mut installed = BTreeMap::new();
        installed.insert(
            "frame.server".to_string(),
            ("2.9.7".to_string(), set(&["_http_route", "_time_now"])),
        );
        installed.insert(
            "frame.data".to_string(),
            ("4.0.1".to_string(), set(&["_db_query", "_time_now"])),
        );
        installed.insert(
            "frame.ui".to_string(),
            ("3.3.5".to_string(), set(&["_ui_render_page"])),
        );
        installed.insert(
            "frame.auth".to_string(),
            ("1.0.0".to_string(), set(&["_auth_login"])),
        );

        // _time_now is declared by two plugins, so it proves neither.
        let used = plugins_used(&set(&["_http_route", "_time_now"]), &json!({}), &installed);
        assert_eq!(used.keys().collect::<Vec<_>>(), vec!["frame.server"]);

        let manifest = json!({
            "artifacts": [{"source_plugin": "frame.ui"}],
            "build_state": {"frame.data:fields:Room": "x"}
        });
        let used = plugins_used(&set(&["_http_route"]), &manifest, &installed);
        assert_eq!(
            used,
            BTreeMap::from([
                ("frame.data".to_string(), "4.0.1".to_string()),
                ("frame.server".to_string(), "2.9.7".to_string()),
                ("frame.ui".to_string(), "3.3.5".to_string()),
            ])
        );
    }

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(human_bytes(1_400_000), "1.4 MB");
        assert_eq!(human_bytes(122_501), "123 KB");
        assert_eq!(human_bytes(12), "12 bytes");
    }
}
