//! Atomic Mantle hot-ship helper for Kiln services and Cockpit WASM (`kiln-hot-ship`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    expand_tilde, is_effective_root, is_executable_file, now_utc_ms, sha256_hex, shell_join,
    which_on_path,
};

pub const MANTLE_STORE_DIR: &str = "/var/lib/kiln-mantle/store";
pub const MANTLE_BUNDLES_DIR: &str = "/var/lib/kiln-mantle/bundles";
pub const RUST_CACHE_SOCK: &str = "/run/mantle-rust-cache/daemon.sock";
pub const DEFAULT_CAS_ENDPOINT: &str = "http://100.110.43.11:7780";
pub const DEFAULT_HOST: &str = "britton-desktop";
pub const DEFAULT_KILN_DIR: &str = "/home/brittonr/git/OnixResearch/kiln";
pub const DEFAULT_COCKPIT_DIR: &str = "/home/brittonr/git/OnixResearch/kiln-cockpit-gui";
pub const HOT_SHIP_SCHEMA: &str = "kiln.hot-ship.v1";

/// Static specification of a hot-shippable component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSpec {
    pub name: &'static str,
    pub service: &'static str,
    pub active_link: PathBuf,
    pub restart_unit: Option<&'static str>,
    pub slo_url: &'static str,
}

/// Per-component structured result inside the hot-ship JSON verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentShipResult {
    pub component: String,
    pub service: String,
    pub store_path: String,
    pub blake3: String,
    pub active_link: String,
    pub restart_unit: Option<String>,
    pub cas_status: String,
    pub dry_run: bool,
    pub build_s: f64,
    pub stage_s: f64,
    pub ship_s: f64,
    pub total_s: f64,
    pub receipt: Value,
}

/// Top-level JSON verdict emitted by `kiln-hot-ship --json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotShipVerdict {
    pub schema: String,
    pub verdict: String,
    pub components: Vec<ComponentShipResult>,
    pub audit: Option<Value>,
    pub build_s: f64,
    pub stage_s: f64,
    pub ship_s: f64,
    pub audit_s: f64,
    pub total_s: f64,
}

/// Parsed CLI options for `kiln-hot-ship`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotShipArgs {
    pub targets: Vec<String>,
    pub optimize: bool,
    pub no_audit: bool,
    pub no_cas: bool,
    pub kiln_dir: PathBuf,
    pub cockpit_dir: PathBuf,
    pub json: bool,
    pub dry_run: bool,
}

/// Subprocess execution abstraction for deterministic pure-Rust unit tests.
pub trait HotShipRunner {
    fn run_capture(
        &mut self,
        cmd: &[String],
        cwd: &Path,
        env_map: Option<&BTreeMap<String, String>>,
    ) -> Result<String, String>;

    fn run_status(
        &mut self,
        cmd: &[String],
        cwd: &Path,
        env_map: Option<&BTreeMap<String, String>>,
    ) -> Result<(), String>;
}

/// Default live subprocess runner for `kiln-hot-ship`.
#[derive(Debug, Default)]
pub struct DefaultHotShipRunner;

impl HotShipRunner for DefaultHotShipRunner {
    fn run_capture(
        &mut self,
        cmd: &[String],
        cwd: &Path,
        env_map: Option<&BTreeMap<String, String>>,
    ) -> Result<String, String> {
        run_cmd(cmd, cwd, env_map, true)
    }

    fn run_status(
        &mut self,
        cmd: &[String],
        cwd: &Path,
        env_map: Option<&BTreeMap<String, String>>,
    ) -> Result<(), String> {
        let _ = run_cmd(cmd, cwd, env_map, false)?;
        Ok(())
    }
}

/// Look up a `ComponentSpec` by canonical component name or service name.
#[must_use]
pub fn component_spec(name: &str) -> Option<ComponentSpec> {
    let bundles = Path::new(MANTLE_BUNDLES_DIR);
    match normalize_component_name(name)? {
        "web-service" => Some(ComponentSpec {
            name: "web-service",
            service: "kiln-web-service",
            active_link: bundles.join("kiln-web-service").join("current"),
            restart_unit: Some("kiln-web-service.service"),
            slo_url: "https://kiln.blr.dev/api/cockpit/pulse",
        }),
        "fleet" => Some(ComponentSpec {
            name: "fleet",
            service: "kiln-fleet",
            active_link: bundles.join("kiln-fleet").join("current"),
            restart_unit: Some("kiln-fleet.service"),
            slo_url: "http://127.0.0.1:8095/v1/health",
        }),
        "cockpit-wasm" => Some(ComponentSpec {
            name: "cockpit-wasm",
            service: "kiln-cockpit-wasm",
            active_link: bundles.join("kiln-cockpit-wasm").join("current"),
            restart_unit: None,
            slo_url: "https://kiln.blr.dev/",
        }),
        _ => None,
    }
}

/// Normalize component aliases (`kiln-web-service` -> `web-service`, etc.).
#[must_use]
pub fn normalize_component_name(raw: &str) -> Option<&'static str> {
    match raw {
        "web-service" | "kiln-web-service" => Some("web-service"),
        "fleet" | "kiln-fleet" => Some("fleet"),
        "cockpit-wasm" | "kiln-cockpit-wasm" => Some("cockpit-wasm"),
        _ => None,
    }
}

fn cache_root() -> PathBuf {
    expand_tilde("~/.cache/kiln-hot-ship")
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn build_cargo_env(component: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env_map: BTreeMap<String, String> = env::vars().collect();
    let target_bucket = if matches!(component, "cli" | "web-service" | "fleet") {
        "kiln"
    } else {
        component
    };
    let target_dir = cache_root().join(target_bucket);
    fs::create_dir_all(&target_dir).map_err(|e| {
        format!(
            "failed to create cache target dir {}: {e}",
            target_dir.display()
        )
    })?;
    env_map.insert(
        String::from("CARGO_TARGET_DIR"),
        target_dir.to_string_lossy().into_owned(),
    );
    env_map.insert(String::from("CARGO_INCREMENTAL"), String::from("1"));
    if let Some(wrapper) = which_on_path("mantle-rustc-wrapper")
        && Path::new(RUST_CACHE_SOCK).exists()
    {
        env_map.insert(
            String::from("RUSTC_WRAPPER"),
            wrapper.to_string_lossy().into_owned(),
        );
        env_map.insert(
            String::from("MANTLE_RUST_CACHE_SOCK"),
            String::from(RUST_CACHE_SOCK),
        );
    }
    Ok(env_map)
}

fn run_cmd(
    cmd: &[String],
    cwd: &Path,
    env_map: Option<&BTreeMap<String, String>>,
    capture: bool,
) -> Result<String, String> {
    let Some(program) = cmd.first() else {
        return Err(String::from("empty command"));
    };
    let mut command = Command::new(program);
    if let Some(args) = cmd.get(1..) {
        command.args(args);
    }
    command.current_dir(cwd);
    if let Some(vars) = env_map {
        command.env_clear().envs(vars);
    }

    if capture {
        let out = command
            .output()
            .map_err(|e| format!("failed to run {}: {e}", shell_join(cmd)))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            let code = out.status.code().unwrap_or(1);
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            return Err(if detail.is_empty() {
                format!("command failed (rc={code}): {}", shell_join(cmd))
            } else {
                format!("command failed (rc={code}): {}\n{detail}", shell_join(cmd))
            });
        }
        Ok(stdout)
    } else {
        let status = command
            .status()
            .map_err(|e| format!("failed to run {}: {e}", shell_join(cmd)))?;
        if !status.success() {
            let code = status.code().unwrap_or(1);
            return Err(format!("command failed (rc={code}): {}", shell_join(cmd)));
        }
        Ok(String::new())
    }
}

/// Run a toolchain command directly if already inside a full dev shell, else via `nix develop --command`.
fn run_in_dev_env(
    tool_args: &[String],
    repo_dir: &Path,
    env_map: &BTreeMap<String, String>,
    dev_shell: Option<&str>,
    runner: &mut dyn HotShipRunner,
) -> Result<(), String> {
    let has_dev_toolchain = dev_shell.is_none()
        && which_on_path("cargo").is_some()
        && which_on_path("pkg-config").is_some()
        && env_map
            .get("PKG_CONFIG_PATH")
            .is_some_and(|v| !v.is_empty());

    if has_dev_toolchain {
        runner.run_status(tool_args, repo_dir, Some(env_map))
    } else {
        let mut cmd = vec![
            String::from("nix"),
            String::from("develop"),
            String::from("--option"),
            String::from("builders"),
            String::new(),
        ];
        if let Some(ds) = dev_shell {
            cmd.push(ds.to_owned());
        }
        cmd.push(String::from("--command"));
        cmd.extend(tool_args.iter().cloned());
        runner.run_status(&cmd, repo_dir, Some(env_map))
    }
}

/// Locate a `kiln` binary that supports `kiln ship --digest`.
pub fn find_kiln_bin(kiln_dir: &Path, runner: &mut dyn HotShipRunner) -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(found) = which_on_path("kiln") {
        candidates.push(found);
    }
    let root = cache_root();
    candidates.extend([
        root.join("kiln").join("release").join("kiln"),
        root.join("cli").join("release").join("kiln"),
        root.join("web-service").join("release").join("kiln"),
        kiln_dir.join("target").join("release").join("kiln"),
        kiln_dir.join("target").join("debug").join("kiln"),
    ]);

    for candidate in candidates {
        if is_executable_file(&candidate)
            && let Ok(out) = Command::new(&candidate).args(["ship", "--help"]).output()
            && out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains("--digest")
        {
            return Ok(candidate);
        }
    }

    let cli_env = build_cargo_env("cli")?;
    let build_args = vec![
        String::from("cargo"),
        String::from("build"),
        String::from("--release"),
        String::from("-p"),
        String::from("onix-kiln-cli"),
        String::from("--bin"),
        String::from("kiln"),
    ];
    run_in_dev_env(&build_args, kiln_dir, &cli_env, None, runner)?;
    let target_dir = cli_env
        .get("CARGO_TARGET_DIR")
        .ok_or_else(|| String::from("CARGO_TARGET_DIR missing"))?;
    let built = PathBuf::from(target_dir).join("release").join("kiln");
    if !built.is_file() {
        return Err(format!("built kiln binary not found at {}", built.display()));
    }
    Ok(built)
}

/// Portable readability verification across all files in a staged directory.
pub fn ensure_staged_readable(root: &Path) -> Result<(), String> {
    let meta = fs::metadata(root)
        .map_err(|e| format!("failed to stat {}: {e}", root.display()))?;
    if meta.is_dir() {
        let entries = fs::read_dir(root)
            .map_err(|e| format!("failed to read dir {}: {e}", root.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
            let path = entry.path();
            let sym_meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("failed to lstat {}: {e}", path.display()))?;
            if sym_meta.file_type().is_symlink() {
                continue;
            }
            if sym_meta.is_dir() {
                ensure_staged_readable(&path)?;
            } else {
                let _ = fs::File::open(&path)
                    .map_err(|e| format!("staged file unreadable {}: {e}", path.display()))?;
            }
        }
    }
    Ok(())
}

fn compute_bundle_digest(
    kiln_bin: &Path,
    bundle_path: &Path,
    runner: &mut dyn HotShipRunner,
) -> Result<String, String> {
    let cwd = bundle_path.parent().unwrap_or_else(|| Path::new("/"));
    let cmd = vec![
        kiln_bin.to_string_lossy().into_owned(),
        String::from("ship"),
        String::from("--digest"),
        bundle_path.to_string_lossy().into_owned(),
    ];
    let stdout = runner.run_capture(&cmd, cwd, None)?;
    let digest = stdout.trim().to_owned();
    if digest.len() != 64 {
        return Err(format!(
            "unexpected digest from kiln ship --digest: {digest:?}"
        ));
    }
    Ok(digest)
}

fn publish_to_cas(digest: &str, service: &str, store_path: &Path) -> String {
    let payload = json!({
        "schema": "kiln.mantle-hot-ship-cas.v1",
        "service": service,
        "blake3": digest,
        "store_path": store_path.to_string_lossy(),
    })
    .to_string();
    let url = format!("{DEFAULT_CAS_ENDPOINT}/v1/objects/{digest}");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .build();
    match agent
        .put(&url)
        .set("Content-Type", "application/json")
        .send_string(&payload)
    {
        Ok(resp) => format!("published ({})", resp.status()),
        Err(ureq::Error::Status(code, _)) => format!("skipped (unreachable: HTTP {code})"),
        Err(ureq::Error::Transport(err)) => format!("skipped (unreachable: {err})"),
    }
}

/// Fail-closed pre-swap gate proving JS/WASM import parity, `?v=` pinning, and `.gz` sidecar parity.
pub fn verify_wasm_bundle_integrity(staging_dir: &Path, asset_ver: &str) -> Result<(), String> {
    let index_path = staging_dir.join("index.html");
    let js_path = staging_dir.join("kiln_cockpit_gui.js");
    let wasm_path = staging_dir.join("kiln_cockpit_gui_bg.wasm");

    let index_html = fs::read_to_string(&index_path).map_err(|e| {
        format!(
            "PRE-SWAP GATE FAILED: cannot read {}: {e}",
            index_path.display()
        )
    })?;
    let expected_js_ref = format!("\"./kiln_cockpit_gui.js?v={asset_ver}\"");
    let expected_wasm_ref = format!("\"./kiln_cockpit_gui_bg.wasm?v={asset_ver}\"");
    if !index_html.contains(&expected_js_ref) || !index_html.contains(&expected_wasm_ref) {
        return Err(format!(
            "PRE-SWAP GATE FAILED: index.html missing stamped version {asset_ver}"
        ));
    }
    if index_html.contains("\"./kiln_cockpit_gui.js\"")
        || index_html.contains("\"./kiln_cockpit_gui_bg.wasm\"")
    {
        return Err(String::from(
            "PRE-SWAP GATE FAILED: unversioned ./kiln_cockpit_gui.{js,wasm} URL remains in index.html",
        ));
    }

    for asset in [&js_path, &wasm_path] {
        let raw = fs::read(asset).map_err(|e| {
            format!("PRE-SWAP GATE FAILED: cannot read {}: {e}", asset.display())
        })?;
        let gz_path = PathBuf::from(format!("{}.gz", asset.display()));
        if gz_path.is_file() {
            let out = Command::new("gzip")
                .args(["-dc"])
                .arg(&gz_path)
                .output()
                .map_err(|e| format!("PRE-SWAP GATE FAILED: failed to run gzip -dc: {e}"))?;
            if !out.status.success() || out.stdout != raw {
                let fname = asset
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("asset");
                return Err(format!(
                    "PRE-SWAP GATE FAILED: gzip sidecar mismatch for {fname}"
                ));
            }
        }
    }

    let Some(node_bin) = which_on_path("node") else {
        return Err(String::from(
            "PRE-SWAP GATE FAILED: node binary required for WASM/JS import parity check",
        ));
    };
    let check_js = "\
const fs = require('fs');\
const wasm = fs.readFileSync(process.argv[1]);\
const js = fs.readFileSync(process.argv[2], 'utf8');\
const mod = new WebAssembly.Module(wasm);\
const missing = [];\
for (const imp of WebAssembly.Module.imports(mod)) {\
  if (!js.includes(imp.name)) missing.push(imp.module + ':' + imp.name);\
}\
if (missing.length > 0) {\
  console.error('MISSING_WASM_IMPORTS=' + missing.slice(0, 10).join(', '));\
  process.exit(2);\
}";
    let cmd = vec![
        node_bin.to_string_lossy().into_owned(),
        String::from("-e"),
        String::from(check_js),
        wasm_path.to_string_lossy().into_owned(),
        js_path.to_string_lossy().into_owned(),
    ];
    let _ = run_cmd(&cmd, staging_dir, None, true)?;
    Ok(())
}

fn stage_binary_component(
    spec: &ComponentSpec,
    kiln_dir: &Path,
    kiln_bin: &Path,
    binary_name: &str,
    dry_run: bool,
    runner: &mut dyn HotShipRunner,
) -> Result<(PathBuf, String, f64, f64), String> {
    let t0 = Instant::now();
    let env_map = build_cargo_env(spec.name)?;
    let build_args = vec![
        String::from("cargo"),
        String::from("build"),
        String::from("--release"),
        String::from("-p"),
        spec.service.to_owned(),
        String::from("--bin"),
        binary_name.to_owned(),
    ];
    if !dry_run {
        run_in_dev_env(&build_args, kiln_dir, &env_map, None, runner)?;
    }
    let build_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    if dry_run {
        let fake_digest = "0".repeat(64);
        let store_path = Path::new(MANTLE_STORE_DIR).join(format!("{fake_digest}-{}", spec.service));
        return Ok((store_path, fake_digest, build_s, 0.0));
    }

    let target_dir = env_map
        .get("CARGO_TARGET_DIR")
        .ok_or_else(|| String::from("CARGO_TARGET_DIR missing"))?;
    let built_bin = PathBuf::from(target_dir).join("release").join(binary_name);
    if !built_bin.is_file() {
        return Err(format!(
            "expected compiled binary at {}",
            built_bin.display()
        ));
    }

    let store_dir = Path::new(MANTLE_STORE_DIR);
    fs::create_dir_all(store_dir)
        .map_err(|e| format!("failed to create {}: {e}", store_dir.display()))?;
    let staging_dir = store_dir.join(format!(
        ".staging-{}-{}-{}",
        spec.service,
        std::process::id(),
        now_utc_ms()
    ));

    let res = (|| -> Result<(PathBuf, String), String> {
        let bin_dir = staging_dir.join("bin");
        fs::create_dir_all(&bin_dir)
            .map_err(|e| format!("failed to create {}: {e}", bin_dir.display()))?;
        let dest_bin = bin_dir.join(binary_name);
        fs::copy(&built_bin, &dest_bin).map_err(|e| {
            format!(
                "failed to copy {} -> {}: {e}",
                built_bin.display(),
                dest_bin.display()
            )
        })?;
        let src_meta = fs::metadata(&built_bin)
            .map_err(|e| format!("failed to stat {}: {e}", built_bin.display()))?;
        fs::set_permissions(&dest_bin, src_meta.permissions())
            .map_err(|e| format!("failed to preserve permissions: {e}"))?;
        ensure_staged_readable(&staging_dir)?;

        let digest = compute_bundle_digest(kiln_bin, &staging_dir, runner)?;
        let final_store_path = store_dir.join(format!("{digest}-{}", spec.service));
        if final_store_path.exists() {
            fs::remove_dir_all(&staging_dir)
                .map_err(|e| format!("failed to remove duplicate staging dir: {e}"))?;
        } else {
            fs::rename(&staging_dir, &final_store_path)
                .map_err(|e| format!("failed to rename staging dir: {e}"))?;
        }
        Ok((final_store_path, digest))
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    let (final_store_path, digest) = res?;
    let stage_s = t1.elapsed().as_secs_f64();
    Ok((final_store_path, digest, build_s, stage_s))
}

fn stage_cockpit_wasm(
    spec: &ComponentSpec,
    cockpit_dir: &Path,
    kiln_bin: &Path,
    optimize: bool,
    dry_run: bool,
    runner: &mut dyn HotShipRunner,
) -> Result<(PathBuf, String, f64, f64), String> {
    let t0 = Instant::now();
    let env_map = build_cargo_env(spec.name)?;
    let build_args = vec![
        String::from("cargo"),
        String::from("build"),
        String::from("--profile"),
        String::from("wasm-release"),
        String::from("--target"),
        String::from("wasm32-unknown-unknown"),
        String::from("--lib"),
    ];
    if !dry_run {
        run_in_dev_env(&build_args, cockpit_dir, &env_map, Some(".#web"), runner)?;
    }
    let build_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    if dry_run {
        let fake_digest = "0".repeat(64);
        let store_path = Path::new(MANTLE_STORE_DIR).join(format!("{fake_digest}-{}", spec.service));
        return Ok((store_path, fake_digest, build_s, 0.0));
    }

    let target_dir = env_map
        .get("CARGO_TARGET_DIR")
        .ok_or_else(|| String::from("CARGO_TARGET_DIR missing"))?;
    let wasm_path = PathBuf::from(target_dir)
        .join("wasm32-unknown-unknown")
        .join("wasm-release")
        .join("kiln_cockpit_gui.wasm");
    if !wasm_path.is_file() {
        return Err(format!(
            "expected compiled wasm artifact at {}",
            wasm_path.display()
        ));
    }

    let store_dir = Path::new(MANTLE_STORE_DIR);
    fs::create_dir_all(store_dir)
        .map_err(|e| format!("failed to create {}: {e}", store_dir.display()))?;
    let staging_dir = store_dir.join(format!(
        ".staging-{}-{}-{}",
        spec.service,
        std::process::id(),
        now_utc_ms()
    ));

    let res = (|| -> Result<(PathBuf, String), String> {
        fs::create_dir_all(&staging_dir)
            .map_err(|e| format!("failed to create staging dir: {e}"))?;
        let bindgen_args = vec![
            String::from("wasm-bindgen"),
            String::from("--target"),
            String::from("web"),
            String::from("--out-dir"),
            staging_dir.to_string_lossy().into_owned(),
            String::from("--no-typescript"),
            wasm_path.to_string_lossy().into_owned(),
        ];
        run_in_dev_env(&bindgen_args, cockpit_dir, &env_map, Some(".#web"), runner)?;

        let bg_wasm = staging_dir.join("kiln_cockpit_gui_bg.wasm");
        if optimize {
            let opt_wasm = staging_dir.join("kiln_cockpit_gui_bg.opt.wasm");
            let opt_args = vec![
                String::from("wasm-opt"),
                String::from("-Oz"),
                String::from("--enable-bulk-memory"),
                String::from("--enable-mutable-globals"),
                String::from("--enable-nontrapping-float-to-int"),
                String::from("--enable-sign-ext"),
                String::from("--enable-reference-types"),
                String::from("--enable-multivalue"),
                String::from("--strip-debug"),
                String::from("--strip-producers"),
                String::from("-o"),
                opt_wasm.to_string_lossy().into_owned(),
                bg_wasm.to_string_lossy().into_owned(),
            ];
            run_in_dev_env(&opt_args, cockpit_dir, &env_map, Some(".#web"), runner)?;
            fs::rename(&opt_wasm, &bg_wasm)
                .map_err(|e| format!("failed to move optimized wasm into place: {e}"))?;
        }

        let js_glue = staging_dir.join("kiln_cockpit_gui.js");
        let index_src = cockpit_dir.join("web").join("index.html");
        if !index_src.is_file() {
            return Err(format!(
                "expected cockpit index.html at {}",
                index_src.display()
            ));
        }

        let js_bytes =
            fs::read(&js_glue).map_err(|e| format!("failed to read {}: {e}", js_glue.display()))?;
        let wasm_bytes =
            fs::read(&bg_wasm).map_err(|e| format!("failed to read {}: {e}", bg_wasm.display()))?;
        let mut combined = Vec::with_capacity(js_bytes.len().saturating_add(wasm_bytes.len()));
        combined.extend_from_slice(&js_bytes);
        combined.extend_from_slice(&wasm_bytes);
        let pair_hex = sha256_hex(&combined);
        let asset_ver = pair_hex.get(..16).unwrap_or(&pair_hex);

        let index_raw = fs::read_to_string(&index_src)
            .map_err(|e| format!("failed to read {}: {e}", index_src.display()))?;
        let index_html = index_raw
            .replace(
                "\"./kiln_cockpit_gui.js\"",
                &format!("\"./kiln_cockpit_gui.js?v={asset_ver}\""),
            )
            .replace(
                "\"./kiln_cockpit_gui_bg.wasm\"",
                &format!("\"./kiln_cockpit_gui_bg.wasm?v={asset_ver}\""),
            );
        fs::write(staging_dir.join("index.html"), index_html)
            .map_err(|e| format!("failed to write staged index.html: {e}"))?;

        for asset in [&bg_wasm, &js_glue] {
            let asset_str = asset.to_string_lossy().into_owned();
            if optimize {
                if let Some(brotli) = which_on_path("brotli") {
                    let cmd = vec![
                        brotli.to_string_lossy().into_owned(),
                        String::from("--best"),
                        String::from("--keep"),
                        String::from("--force"),
                        asset_str.clone(),
                    ];
                    runner.run_status(&cmd, &staging_dir, None)?;
                }
                let cmd = vec![
                    String::from("gzip"),
                    String::from("--best"),
                    String::from("--keep"),
                    String::from("--force"),
                    asset_str,
                ];
                runner.run_status(&cmd, &staging_dir, None)?;
            } else {
                let cmd = vec![
                    String::from("gzip"),
                    String::from("-1"),
                    String::from("--keep"),
                    String::from("--force"),
                    asset_str,
                ];
                runner.run_status(&cmd, &staging_dir, None)?;
            }
        }

        verify_wasm_bundle_integrity(&staging_dir, asset_ver)?;
        ensure_staged_readable(&staging_dir)?;

        let digest = compute_bundle_digest(kiln_bin, &staging_dir, runner)?;
        let final_store_path = store_dir.join(format!("{digest}-{}", spec.service));
        if final_store_path.exists() {
            fs::remove_dir_all(&staging_dir)
                .map_err(|e| format!("failed to remove duplicate staging dir: {e}"))?;
        } else {
            fs::rename(&staging_dir, &final_store_path)
                .map_err(|e| format!("failed to rename staging dir: {e}"))?;
        }
        Ok((final_store_path, digest))
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    let (final_store_path, digest) = res?;
    let stage_s = t1.elapsed().as_secs_f64();
    Ok((final_store_path, digest, build_s, stage_s))
}

struct ShipComponentCtx<'a> {
    kiln_dir: &'a Path,
    cockpit_dir: &'a Path,
    kiln_bin: &'a Path,
    optimize: bool,
    enable_cas: bool,
    dry_run: bool,
}

fn ship_component(
    component: &str,
    ctx: &ShipComponentCtx<'_>,
    runner: &mut dyn HotShipRunner,
) -> Result<ComponentShipResult, String> {
    let spec = component_spec(component)
        .ok_or_else(|| format!("unsupported component: {component}"))?;
    let t_total = Instant::now();

    let (store_path, digest, build_s, stage_s) = match spec.name {
        "web-service" => stage_binary_component(
            &spec,
            ctx.kiln_dir,
            ctx.kiln_bin,
            "kiln-web-service",
            ctx.dry_run,
            runner,
        )?,
        "fleet" => stage_binary_component(
            &spec,
            ctx.kiln_dir,
            ctx.kiln_bin,
            "kiln-fleet",
            ctx.dry_run,
            runner,
        )?,
        "cockpit-wasm" => stage_cockpit_wasm(
            &spec,
            ctx.cockpit_dir,
            ctx.kiln_bin,
            ctx.optimize,
            ctx.dry_run,
            runner,
        )?,
        other => return Err(format!("unsupported component: {other}")),
    };

    let cas_status = if ctx.enable_cas && !ctx.dry_run {
        publish_to_cas(&digest, spec.service, &store_path)
    } else {
        String::from("disabled")
    };

    let t_ship = Instant::now();
    let mut ship_cmd = vec![
        ctx.kiln_bin.to_string_lossy().into_owned(),
        String::from("ship"),
        spec.service.to_owned(),
        String::from("--store-path"),
        store_path.to_string_lossy().into_owned(),
        String::from("--binary-blake3"),
        digest.clone(),
        String::from("--host"),
        String::from(DEFAULT_HOST),
        String::from("--active-link"),
        spec.active_link.to_string_lossy().into_owned(),
        String::from("--slo-url"),
        spec.slo_url.to_owned(),
        String::from("--json"),
    ];
    if let Some(unit) = spec.restart_unit {
        ship_cmd.push(String::from("--restart-unit"));
        ship_cmd.push(unit.to_owned());
    }
    if ctx.dry_run {
        ship_cmd.push(String::from("--dry-run"));
    } else {
        if let Some(parent) = spec.active_link.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        ship_cmd.push(String::from("--execute"));
    }

    let stdout = runner.run_capture(&ship_cmd, ctx.kiln_dir, None)?;
    let ship_s = t_ship.elapsed().as_secs_f64();
    let total_s = t_total.elapsed().as_secs_f64();
    let ship_payload: Value = serde_json::from_str(&stdout)
        .map_err(|e| format!("invalid JSON from kiln ship: {e}"))?;

    Ok(ComponentShipResult {
        component: spec.name.to_owned(),
        service: spec.service.to_owned(),
        store_path: store_path.to_string_lossy().into_owned(),
        blake3: digest,
        active_link: spec.active_link.to_string_lossy().into_owned(),
        restart_unit: spec.restart_unit.map(ToOwned::to_owned),
        cas_status,
        dry_run: ctx.dry_run,
        build_s: round3(build_s),
        stage_s: round3(stage_s),
        ship_s: round3(ship_s),
        total_s: round3(total_s),
        receipt: ship_payload,
    })
}

const HELP_TEXT: &str = "\
usage: kiln-hot-ship <web-service|fleet|cockpit-wasm|all> [OPTIONS]

Atomic Mantle hot-ship helper for Kiln services and Cockpit WASM.

Options:
  --opt                Enable full wasm-opt -Oz + brotli --best for cockpit-wasm
  --no-audit           Skip post-ship cockpit-visual-audit run
  --no-cas             Skip best-effort local Mantle CAS (:7780) publish
  --kiln-dir PATH      Path to OnixResearch/kiln checkout
  --cockpit-dir PATH   Path to OnixResearch/kiln-cockpit-gui checkout
  --json               Emit structured JSON verdict output
  --dry-run            Plan and validate without building or mutating live symlinks
";

#[derive(Debug)]
enum ParseResult {
    Help(String),
    Args(HotShipArgs),
}

fn parse_args(argv: &[String]) -> Result<ParseResult, String> {
    let mut raw_targets: Vec<String> = Vec::new();
    let mut optimize = false;
    let mut no_audit = false;
    let mut no_cas = false;
    let mut kiln_dir = PathBuf::from(DEFAULT_KILN_DIR);
    let mut cockpit_dir = PathBuf::from(DEFAULT_COCKPIT_DIR);
    let mut json = false;
    let mut dry_run = false;

    let mut idx = 0usize;
    while let Some(raw) = argv.get(idx) {
        let arg = raw.as_str();
        match arg {
            "-h" | "--help" => return Ok(ParseResult::Help(String::from(HELP_TEXT))),
            "--opt" => {
                optimize = true;
                idx = idx.saturating_add(1);
            }
            "--no-audit" => {
                no_audit = true;
                idx = idx.saturating_add(1);
            }
            "--no-cas" => {
                no_cas = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                json = true;
                idx = idx.saturating_add(1);
            }
            "--dry-run" => {
                dry_run = true;
                idx = idx.saturating_add(1);
            }
            "--kiln-dir" => {
                let Some(val) = argv.get(idx.saturating_add(1)) else {
                    return Err(String::from("--kiln-dir requires a path"));
                };
                kiln_dir = PathBuf::from(val);
                idx = idx.saturating_add(2);
            }
            "--cockpit-dir" => {
                let Some(val) = argv.get(idx.saturating_add(1)) else {
                    return Err(String::from("--cockpit-dir requires a path"));
                };
                cockpit_dir = PathBuf::from(val);
                idx = idx.saturating_add(2);
            }
            other => {
                if let Some(val) = other.strip_prefix("--kiln-dir=") {
                    kiln_dir = PathBuf::from(val);
                    idx = idx.saturating_add(1);
                } else if let Some(val) = other.strip_prefix("--cockpit-dir=") {
                    cockpit_dir = PathBuf::from(val);
                    idx = idx.saturating_add(1);
                } else if other.starts_with('-') {
                    return Err(format!("unrecognized argument: {other}"));
                } else {
                    raw_targets.push(other.to_owned());
                    idx = idx.saturating_add(1);
                }
            }
        }
    }

    if raw_targets.is_empty() {
        return Err(String::from(
            "missing target component (expected web-service, fleet, cockpit-wasm, or all)",
        ));
    }

    let mut targets = Vec::new();
    for t in raw_targets {
        if t == "all" {
            for canon in ["web-service", "fleet", "cockpit-wasm"] {
                if !targets.iter().any(|x| x == canon) {
                    targets.push(canon.to_owned());
                }
            }
        } else if let Some(canon) = normalize_component_name(&t) {
            if !targets.iter().any(|x| x == canon) {
                targets.push(canon.to_owned());
            }
        } else {
            return Err(format!(
                "invalid component {t:?} (expected web-service, fleet, cockpit-wasm, or all)"
            ));
        }
    }

    Ok(ParseResult::Args(HotShipArgs {
        targets,
        optimize,
        no_audit,
        no_cas,
        kiln_dir,
        cockpit_dir,
        json,
        dry_run,
    }))
}

fn rollback_via_kiln(
    kiln_bin: &Path,
    kiln_dir: &Path,
    previous_targets: &BTreeMap<String, PathBuf>,
    runner: &mut dyn HotShipRunner,
) {
    for (target, prev) in previous_targets {
        let Some(spec) = component_spec(target) else {
            continue;
        };
        if let Ok(digest) = compute_bundle_digest(kiln_bin, prev, runner) {
            let mut ship_cmd = vec![
                kiln_bin.to_string_lossy().into_owned(),
                String::from("ship"),
                spec.service.to_owned(),
                String::from("--store-path"),
                prev.to_string_lossy().into_owned(),
                String::from("--binary-blake3"),
                digest,
                String::from("--host"),
                String::from(DEFAULT_HOST),
                String::from("--active-link"),
                spec.active_link.to_string_lossy().into_owned(),
                String::from("--slo-url"),
                spec.slo_url.to_owned(),
                String::from("--execute"),
                String::from("--json"),
            ];
            if let Some(unit) = spec.restart_unit {
                ship_cmd.push(String::from("--restart-unit"));
                ship_cmd.push(unit.to_owned());
            }
            let _ = runner.run_capture(&ship_cmd, kiln_dir, None);
        } else if let Some(unit) = spec.restart_unit {
            let mut cmd = if is_effective_root() {
                let mut c = Command::new("systemctl");
                c.args(["restart", unit]);
                c
            } else {
                let mut c = Command::new("sudo");
                c.args(["-n", "systemctl", "restart", unit]);
                c
            };
            let _ = cmd.status();
        }
    }
}

/// Testable entrypoint with injectable `kiln` binary override, runner, and IO writers.
pub fn run_with_runner(
    argv: &[String],
    kiln_bin_override: Option<&Path>,
    runner: &mut dyn HotShipRunner,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match run_inner(argv, kiln_bin_override, runner, out) {
        Ok(()) => 0,
        Err(msg) => {
            let _ = writeln!(err, "FAIL: {msg}");
            let _ = err.flush();
            1
        }
    }
}

fn run_inner(
    argv: &[String],
    kiln_bin_override: Option<&Path>,
    runner: &mut dyn HotShipRunner,
    out: &mut dyn Write,
) -> Result<(), String> {
    let args = match parse_args(argv)? {
        ParseResult::Help(text) => {
            let _ = write!(out, "{text}");
            return Ok(());
        }
        ParseResult::Args(a) => a,
    };

    let t_start = Instant::now();
    let kiln_bin = match kiln_bin_override {
        Some(p) => p.to_path_buf(),
        None => find_kiln_bin(&args.kiln_dir, runner)?,
    };

    let mut previous_targets: BTreeMap<String, PathBuf> = BTreeMap::new();
    if !args.dry_run {
        for target in &args.targets {
            if let Some(spec) = component_spec(target)
                && let Ok(meta) = fs::symlink_metadata(&spec.active_link)
                && meta.file_type().is_symlink()
                && let Ok(dest) = fs::read_link(&spec.active_link)
            {
                previous_targets.insert(target.clone(), dest);
            }
        }
    }

    let ship_ctx = ShipComponentCtx {
        kiln_dir: &args.kiln_dir,
        cockpit_dir: &args.cockpit_dir,
        kiln_bin: &kiln_bin,
        optimize: args.optimize,
        enable_cas: !args.no_cas,
        dry_run: args.dry_run,
    };
    let mut results = Vec::new();
    for target in &args.targets {
        results.push(ship_component(target, &ship_ctx, runner)?);
    }

    let mut audit_result: Option<Value> = None;
    let mut audit_s = 0.0f64;
    let wants_audit = !args.no_audit
        && !args.dry_run
        && args
            .targets
            .iter()
            .any(|t| t == "cockpit-wasm" || t == "web-service");

    if wants_audit {
        let audit_script = args.kiln_dir.join("tools").join("cockpit-visual-audit");
        if is_executable_file(&audit_script) {
            let t_audit = Instant::now();
            let proc = Command::new(&audit_script)
                .arg("--json")
                .current_dir(&args.kiln_dir)
                .output()
                .map_err(|e| format!("failed to execute cockpit-visual-audit: {e}"))?;
            audit_s = round3(t_audit.elapsed().as_secs_f64());
            let stdout = String::from_utf8_lossy(&proc.stdout);
            let stderr = String::from_utf8_lossy(&proc.stderr);
            if !stdout.trim().is_empty() {
                audit_result = serde_json::from_str(&stdout).ok();
            }
            let audit_passed = proc.status.success()
                && audit_result
                    .as_ref()
                    .and_then(|v| v.get("verdict"))
                    .and_then(Value::as_str)
                    == Some("PASS");
            if !audit_passed {
                rollback_via_kiln(&kiln_bin, &args.kiln_dir, &previous_targets, runner);
                let detail = if !stderr.trim().is_empty() {
                    stderr.trim()
                } else if !stdout.trim().is_empty() {
                    stdout.trim()
                } else {
                    "visual audit failed"
                };
                let rolled_keys: Vec<&String> = previous_targets.keys().collect();
                return Err(format!(
                    "POST-SWAP VISUAL AUDIT FAILED (rolled back {rolled_keys:?}):\n{detail}"
                ));
            }
        }
    }

    let build_s_sum: f64 = round3(results.iter().map(|r| r.build_s).sum());
    let stage_s_sum: f64 = round3(results.iter().map(|r| r.stage_s).sum());
    let ship_s_sum: f64 = round3(results.iter().map(|r| r.ship_s).sum());
    let total_s = round3(t_start.elapsed().as_secs_f64());

    let summary = HotShipVerdict {
        schema: String::from(HOT_SHIP_SCHEMA),
        verdict: String::from("PASS"),
        components: results,
        audit: audit_result,
        build_s: build_s_sum,
        stage_s: stage_s_sum,
        ship_s: ship_s_sum,
        audit_s,
        total_s,
    };

    if args.json {
        let text = serde_json::to_string_pretty(&summary)
            .map_err(|e| format!("failed to serialize summary JSON: {e}"))?;
        let _ = writeln!(out, "{text}");
    } else {
        for r in &summary.components {
            let short_hash = r.blake3.get(..16).unwrap_or(&r.blake3);
            let _ = writeln!(
                out,
                "HOT-SHIP OK  {:<20} blake3={short_hash}.. build={:.2}s stage={:.2}s ship={:.2}s total={:.2}s cas={}",
                r.service, r.build_s, r.stage_s, r.ship_s, r.total_s, r.cas_status
            );
        }
        if let Some(ref audit) = summary.audit {
            let verdict = audit
                .get("verdict")
                .and_then(Value::as_str)
                .unwrap_or("UNKNOWN");
            let pages = audit
                .get("captured_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let console_errs = audit
                .get("console_errors")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let http_errs = audit
                .get("http_errors")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let _ = writeln!(
                out,
                "VISUAL-AUDIT {verdict}  pages={pages} console_errors={console_errs} http_errors={http_errs} elapsed={:.2}s",
                summary.audit_s
            );
        }
        let _ = writeln!(
            out,
            "TOTAL: build_s={:.2}s stage_s={:.2}s ship_s={:.2}s total_s={:.2}s",
            summary.build_s, summary.stage_s, summary.ship_s, summary.total_s
        );
    }
    let _ = out.flush();
    Ok(())
}

/// Process entrypoint for the `kiln-hot-ship` binary.
#[must_use]
pub fn main_entry() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut runner = DefaultHotShipRunner;
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let code = run_with_runner(&args, None, &mut runner, &mut stdout, &mut stderr);
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TMP: AtomicUsize = AtomicUsize::new(1);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Result<Self, String> {
            let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let p = env::temp_dir().join(format!("kiln-hotship-{tag}-{}-{id}", std::process::id()));
            fs::create_dir_all(&p).map_err(|e| format!("mkdir temp: {e}"))?;
            Ok(Self(p))
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct FakeHotShipRunner {
        captured_cmds: Vec<Vec<String>>,
    }

    impl HotShipRunner for FakeHotShipRunner {
        fn run_capture(
            &mut self,
            cmd: &[String],
            _cwd: &Path,
            _env_map: Option<&BTreeMap<String, String>>,
        ) -> Result<String, String> {
            self.captured_cmds.push(cmd.to_vec());
            let service = cmd.get(2).map(String::as_str).unwrap_or("unknown");
            Ok(json!({
                "ok": true,
                "dry_run": true,
                "service": service,
            })
            .to_string())
        }

        fn run_status(
            &mut self,
            cmd: &[String],
            _cwd: &Path,
            _env_map: Option<&BTreeMap<String, String>>,
        ) -> Result<(), String> {
            self.captured_cmds.push(cmd.to_vec());
            Ok(())
        }
    }

    #[test]
    fn parse_args_supports_all_targets_and_service_aliases() -> Result<(), String> {
        let parsed = parse_args(&[
            String::from("all"),
            String::from("--no-audit"),
            String::from("--json"),
            String::from("--dry-run"),
        ])?;
        let ParseResult::Args(args) = parsed else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(args.targets, vec!["web-service", "fleet", "cockpit-wasm"]);
        assert!(args.no_audit);
        assert!(args.json);
        assert!(args.dry_run);

        let parsed2 = parse_args(&[
            String::from("kiln-web-service"),
            String::from("kiln-fleet"),
        ])?;
        let ParseResult::Args(args2) = parsed2 else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(args2.targets, vec!["web-service", "fleet"]);

        assert!(parse_args(&[String::from("bogus")]).is_err());
        Ok(())
    }

    #[test]
    fn dry_run_json_verdict_emits_schema_and_all_components() -> Result<(), String> {
        let td = TempDir::new("dryrun")?;
        let fake_kiln = td.0.join("fake-kiln");
        let mut runner = FakeHotShipRunner {
            captured_cmds: Vec::new(),
        };

        let mut out = Vec::new();
        let mut err = Vec::new();
        let rc = run_with_runner(
            &[
                String::from("all"),
                String::from("--dry-run"),
                String::from("--no-audit"),
                String::from("--json"),
                String::from("--kiln-dir"),
                td.0.to_string_lossy().into_owned(),
            ],
            Some(&fake_kiln),
            &mut runner,
            &mut out,
            &mut err,
        );
        assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));
        let verdict: HotShipVerdict =
            serde_json::from_slice(&out).map_err(|e| format!("parse json verdict: {e}"))?;
        assert_eq!(verdict.schema, HOT_SHIP_SCHEMA);
        assert_eq!(verdict.verdict, "PASS");
        assert_eq!(verdict.components.len(), 3);
        assert!(verdict.components.iter().all(|c| c.dry_run));
        assert_eq!(runner.captured_cmds.len(), 3);
        Ok(())
    }

    #[test]
    fn wasm_bundle_gate_rejects_unversioned_and_mismatched_assets() -> Result<(), String> {
        let td = TempDir::new("wasm-gate")?;
        fs::write(td.0.join("kiln_cockpit_gui.js"), "export function init() {}\n")
            .map_err(|e| format!("write js: {e}"))?;
        fs::write(
            td.0.join("kiln_cockpit_gui_bg.wasm"),
            b"\x00asm\x01\x00\x00\x00",
        )
        .map_err(|e| format!("write wasm: {e}"))?;

        fs::write(
            td.0.join("index.html"),
            "<script src=\"./kiln_cockpit_gui.js\"></script>",
        )
        .map_err(|e| format!("write index: {e}"))?;
        let res = verify_wasm_bundle_integrity(&td.0, "0123456789abcdef");
        assert!(res.is_err());

        fs::write(
            td.0.join("index.html"),
            "\"./kiln_cockpit_gui.js?v=0123456789abcdef\" \"./kiln_cockpit_gui_bg.wasm?v=0123456789abcdef\" \"./kiln_cockpit_gui.js\"",
        )
        .map_err(|e| format!("write index2: {e}"))?;
        let res2 = verify_wasm_bundle_integrity(&td.0, "0123456789abcdef");
        assert!(res2.is_err());
        Ok(())
    }
}
