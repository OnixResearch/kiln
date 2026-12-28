//! Atomic Mantle hot-ship helper for headless Kiln services (`kiln-hot-ship`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use kiln_types::ContentId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{expand_tilde, is_executable_file, now_utc_ms, shell_join, which_on_path};

pub const MANTLE_STORE_DIR: &str = "/var/lib/kiln-mantle/store";
pub const MANTLE_BUNDLES_DIR: &str = "/var/lib/kiln-mantle/bundles";
pub const RUST_CACHE_SOCK: &str = "/run/mantle-rust-cache/daemon.sock";
pub const DEFAULT_CAS_ENDPOINT: &str = "http://100.110.43.11:7780";
pub const DEFAULT_HOST: &str = "britton-desktop";
pub const DEFAULT_KILN_DIR: &str = "~/git/OnixResearch/kiln";
pub const HOT_SHIP_SCHEMA: &str = "kiln.hot-ship.v1";

/// Resolve the default Kiln checkout directory from `KILN_REPO_DIR`,
/// `ONIX_RESEARCH_DIR`, or `$HOME/git/OnixResearch/kiln`.
#[must_use]
pub fn resolve_default_kiln_dir() -> PathBuf {
    if let Some(dir) = env::var_os("KILN_REPO_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(research) = env::var_os("ONIX_RESEARCH_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(research).join("kiln");
    }
    expand_tilde(DEFAULT_KILN_DIR)
}

/// Anonymous headless liveness probe for the web service. `/healthz` is served
/// before API admission and returns `{"status":"ok"}`; `/api/mantle/status`
/// requires an authenticated principal and would 401 from the probe.
pub const WEB_SERVICE_SLO_URL: &str = "https://kiln.blr.dev/healthz";
/// Local Fleet coordinator health endpoint used as the fallback Fleet SLO probe.
pub const FLEET_SLO_URL: &str = "http://127.0.0.1:8095/v1/health";

/// Resolve the Fleet coordinator SLO health URL respecting `KILN_URL`,
/// `KILN_FLEET_SERVER`, `KILN_FLEET_URL`, and fabric `hosts.toml` discovery
/// before falling back to [`FLEET_SLO_URL`].
#[must_use]
pub fn resolve_fleet_slo_url() -> String {
    let base = super::common::resolve_kiln_coordinator_url(None);
    super::common::normalize_kiln_endpoint_url(&base, "/v1/health")
}

/// Injectable variant of [`resolve_fleet_slo_url`] for deterministic tests.
#[must_use]
pub fn resolve_fleet_slo_url_with<F, R>(get_env: F, read_file: R) -> String
where
    F: Fn(&str) -> Option<String>,
    R: Fn(&Path) -> Option<String>,
{
    let base = super::common::resolve_kiln_coordinator_url_with(None, get_env, read_file);
    super::common::normalize_kiln_endpoint_url(&base, "/v1/health")
}

/// Static specification of a hot-shippable component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSpec {
    pub name: &'static str,
    pub service: &'static str,
    pub active_link: PathBuf,
    pub restart_unit: Option<&'static str>,
    pub slo_url: String,
}

/// Per-component structured result inside the hot-ship JSON verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentShipResult {
    pub component: String,
    pub service: String,
    pub store_path: String,
    pub blake3: ContentId,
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
    pub build_s: f64,
    pub stage_s: f64,
    pub ship_s: f64,
    pub total_s: f64,
}

/// Parsed CLI options for `kiln-hot-ship`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotShipArgs {
    pub targets: Vec<String>,
    pub no_cas: bool,
    pub kiln_dir: PathBuf,
    pub json: bool,
    pub dry_run: bool,
    /// Stage verified pre-built release binaries from this directory instead of building.
    pub prebuilt_dir: Option<PathBuf>,
    /// Allow the fallback cargo build to touch the network (default: `--offline`).
    pub online: bool,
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
            slo_url: WEB_SERVICE_SLO_URL.to_owned(),
        }),
        "fleet" => Some(ComponentSpec {
            name: "fleet",
            service: "kiln-fleet",
            active_link: bundles.join("kiln-fleet").join("current"),
            restart_unit: Some("kiln-fleet.service"),
            slo_url: resolve_fleet_slo_url(),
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
    runner: &mut dyn HotShipRunner,
) -> Result<(), String> {
    let has_dev_toolchain = which_on_path("cargo").is_some()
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
            String::from("--command"),
        ];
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
    run_in_dev_env(&build_args, kiln_dir, &cli_env, runner)?;
    let target_dir = cli_env
        .get("CARGO_TARGET_DIR")
        .ok_or_else(|| String::from("CARGO_TARGET_DIR missing"))?;
    let built = PathBuf::from(target_dir).join("release").join("kiln");
    if !built.is_file() {
        return Err(format!(
            "built kiln binary not found at {}",
            built.display()
        ));
    }
    Ok(built)
}

/// Portable readability verification across all files in a staged directory.
pub fn ensure_staged_readable(root: &Path) -> Result<(), String> {
    let meta = fs::metadata(root).map_err(|e| format!("failed to stat {}: {e}", root.display()))?;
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
) -> Result<ContentId, String> {
    let cwd = bundle_path.parent().unwrap_or_else(|| Path::new("/"));
    let cmd = vec![
        kiln_bin.to_string_lossy().into_owned(),
        String::from("ship"),
        String::from("--digest"),
        bundle_path.to_string_lossy().into_owned(),
    ];
    let stdout = runner.run_capture(&cmd, cwd, None)?;
    let digest = stdout.trim().to_owned();
    ContentId::from_blake3_hex(digest.clone())
        .map_err(|_| format!("unexpected digest from kiln ship --digest: {digest:?}"))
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

/// Where a hot-shipped binary comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinarySource<'a> {
    /// Pre-built release binaries living directly in this directory.
    Prebuilt(&'a Path),
    /// Build with cargo inside the kiln checkout.
    Build { online: bool },
}

/// Cargo invocation for the fallback build. Always `--locked` so hot-ship never
/// drifts `Cargo.lock`; `--offline` unless the operator opted in with `--online`.
fn cargo_build_args(service: &str, binary_name: &str, online: bool) -> Vec<String> {
    let mut args = vec![
        String::from("cargo"),
        String::from("build"),
        String::from("--release"),
        String::from("--locked"),
    ];
    if !online {
        args.push(String::from("--offline"));
    }
    args.extend([
        String::from("-p"),
        service.to_owned(),
        String::from("--bin"),
        binary_name.to_owned(),
    ]);
    args
}

/// Resolve a pre-built binary, failing closed if it is missing, not a regular
/// file, or empty.
fn resolve_prebuilt_binary(dir: &Path, binary_name: &str) -> Result<PathBuf, String> {
    let path = dir.join(binary_name);
    if !is_executable_file(&path) {
        return Err(format!(
            "prebuilt binary {} is missing or not a regular file",
            path.display()
        ));
    }
    let len = fs::metadata(&path)
        .map_err(|e| format!("failed to stat prebuilt binary {}: {e}", path.display()))?
        .len();
    if len == 0 {
        return Err(format!("prebuilt binary {} is empty", path.display()));
    }
    Ok(path)
}

/// Verify every requested component has a usable pre-built binary before any
/// component is staged or shipped.
fn preflight_prebuilt(dir: &Path, targets: &[String]) -> Result<(), String> {
    for target in targets {
        let spec =
            component_spec(target).ok_or_else(|| format!("unsupported component: {target}"))?;
        let _ = resolve_prebuilt_binary(dir, spec.service)?;
    }
    Ok(())
}

fn stage_binary_component(
    spec: &ComponentSpec,
    ctx: &ShipComponentCtx<'_>,
    binary_name: &str,
    runner: &mut dyn HotShipRunner,
) -> Result<(PathBuf, ContentId, f64, f64), String> {
    let kiln_dir = ctx.kiln_dir;
    let kiln_bin = ctx.kiln_bin;
    let dry_run = ctx.dry_run;
    let t0 = Instant::now();
    let built_bin = match ctx.source {
        BinarySource::Prebuilt(dir) => resolve_prebuilt_binary(dir, binary_name)?,
        BinarySource::Build { online } => {
            let env_map = build_cargo_env(spec.name)?;
            if !dry_run {
                let build_args = cargo_build_args(spec.service, binary_name, online);
                run_in_dev_env(&build_args, kiln_dir, &env_map, runner)?;
            }
            let target_dir = env_map
                .get("CARGO_TARGET_DIR")
                .ok_or_else(|| String::from("CARGO_TARGET_DIR missing"))?;
            PathBuf::from(target_dir).join("release").join(binary_name)
        }
    };
    let build_s = t0.elapsed().as_secs_f64();

    let t1 = Instant::now();
    if dry_run {
        let fake_digest = ContentId::from_blake3_hex("0".repeat(64))
            .map_err(|err| format!("invalid dry-run digest: {}", err.message))?;
        let store_path =
            Path::new(MANTLE_STORE_DIR).join(format!("{}-{}", fake_digest.as_str(), spec.service));
        return Ok((store_path, fake_digest, build_s, 0.0));
    }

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

    let res = (|| -> Result<(PathBuf, ContentId), String> {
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
        let final_store_path = store_dir.join(format!("{}-{}", digest.as_str(), spec.service));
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
    kiln_bin: &'a Path,
    enable_cas: bool,
    dry_run: bool,
    source: BinarySource<'a>,
}

fn ship_component(
    component: &str,
    ctx: &ShipComponentCtx<'_>,
    runner: &mut dyn HotShipRunner,
) -> Result<ComponentShipResult, String> {
    let spec =
        component_spec(component).ok_or_else(|| format!("unsupported component: {component}"))?;
    let t_total = Instant::now();

    let (store_path, digest, build_s, stage_s) =
        stage_binary_component(&spec, ctx, spec.service, runner)?;

    let cas_status = if ctx.enable_cas && !ctx.dry_run {
        publish_to_cas(digest.as_str(), spec.service, &store_path)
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
        digest.as_str().to_owned(),
        String::from("--host"),
        String::from(DEFAULT_HOST),
        String::from("--active-link"),
        spec.active_link.to_string_lossy().into_owned(),
        String::from("--slo-url"),
        spec.slo_url.clone(),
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
    let ship_payload: Value =
        serde_json::from_str(&stdout).map_err(|e| format!("invalid JSON from kiln ship: {e}"))?;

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
usage: kiln-hot-ship <web-service|fleet|all> [OPTIONS]

Atomic Mantle hot-ship helper for headless Kiln services.

Options:
  --no-cas             Skip best-effort local Mantle CAS (:7780) publish
  --kiln-dir PATH      Path to OnixResearch/kiln checkout
  --prebuilt-dir PATH  Stage pre-built release binaries from PATH (e.g. a cargo
                       target `release` dir) instead of building; fails closed if
                       any requested binary is missing or empty
  --online             Let the fallback cargo build use the network (default:
                       `cargo build --release --locked --offline`)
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
    let mut no_cas = false;
    let mut kiln_dir = resolve_default_kiln_dir();
    let mut json = false;
    let mut dry_run = false;
    let mut prebuilt_dir: Option<PathBuf> = None;
    let mut online = false;

    let mut idx = 0usize;
    while let Some(raw) = argv.get(idx) {
        let arg = raw.as_str();
        match arg {
            "-h" | "--help" => return Ok(ParseResult::Help(String::from(HELP_TEXT))),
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
            "--online" => {
                online = true;
                idx = idx.saturating_add(1);
            }
            "--kiln-dir" => {
                let Some(val) = argv.get(idx.saturating_add(1)) else {
                    return Err(String::from("--kiln-dir requires a path"));
                };
                kiln_dir = PathBuf::from(val);
                idx = idx.saturating_add(2);
            }
            "--prebuilt-dir" => {
                let Some(val) = argv.get(idx.saturating_add(1)) else {
                    return Err(String::from("--prebuilt-dir requires a path"));
                };
                prebuilt_dir = Some(expand_tilde(val));
                idx = idx.saturating_add(2);
            }
            other => {
                if let Some(val) = other.strip_prefix("--kiln-dir=") {
                    kiln_dir = PathBuf::from(val);
                    idx = idx.saturating_add(1);
                } else if let Some(val) = other.strip_prefix("--prebuilt-dir=") {
                    prebuilt_dir = Some(expand_tilde(val));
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
            "missing target component (expected web-service, fleet, or all)",
        ));
    }

    let mut targets = Vec::new();
    for t in raw_targets {
        if t == "all" {
            for canon in ["web-service", "fleet"] {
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
                "invalid component {t:?} (expected web-service, fleet, or all)"
            ));
        }
    }

    if prebuilt_dir.is_some() && online {
        return Err(String::from(
            "--online has no effect with --prebuilt-dir (nothing is built)",
        ));
    }

    Ok(ParseResult::Args(HotShipArgs {
        targets,
        no_cas,
        kiln_dir,
        json,
        dry_run,
        prebuilt_dir,
        online,
    }))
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
    if let Some(dir) = &args.prebuilt_dir {
        preflight_prebuilt(dir, &args.targets)?;
    }
    let kiln_bin = match kiln_bin_override {
        Some(p) => p.to_path_buf(),
        None => find_kiln_bin(&args.kiln_dir, runner)?,
    };

    let ship_ctx = ShipComponentCtx {
        kiln_dir: &args.kiln_dir,
        kiln_bin: &kiln_bin,
        enable_cas: !args.no_cas,
        dry_run: args.dry_run,
        source: match &args.prebuilt_dir {
            Some(dir) => BinarySource::Prebuilt(dir),
            None => BinarySource::Build {
                online: args.online,
            },
        },
    };
    let mut results = Vec::new();
    for target in &args.targets {
        results.push(ship_component(target, &ship_ctx, runner)?);
    }

    let build_s_sum: f64 = round3(results.iter().map(|r| r.build_s).sum());
    let stage_s_sum: f64 = round3(results.iter().map(|r| r.stage_s).sum());
    let ship_s_sum: f64 = round3(results.iter().map(|r| r.ship_s).sum());
    let total_s = round3(t_start.elapsed().as_secs_f64());

    let summary = HotShipVerdict {
        schema: String::from(HOT_SHIP_SCHEMA),
        verdict: String::from("PASS"),
        components: results,
        build_s: build_s_sum,
        stage_s: stage_s_sum,
        ship_s: ship_s_sum,
        total_s,
    };

    if args.json {
        let text = serde_json::to_string_pretty(&summary)
            .map_err(|e| format!("failed to serialize summary JSON: {e}"))?;
        let _ = writeln!(out, "{text}");
    } else {
        for r in &summary.components {
            let short_hash = r.blake3.as_str().get(..16).unwrap_or(r.blake3.as_str());
            let _ = writeln!(
                out,
                "HOT-SHIP OK  {:<20} blake3={short_hash}.. build={:.2}s stage={:.2}s ship={:.2}s total={:.2}s cas={}",
                r.service, r.build_s, r.stage_s, r.ship_s, r.total_s, r.cas_status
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
            String::from("--no-cas"),
            String::from("--json"),
            String::from("--dry-run"),
        ])?;
        let ParseResult::Args(args) = parsed else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(args.targets, vec!["web-service", "fleet"]);
        assert!(args.no_cas);
        assert!(args.json);
        assert!(args.dry_run);

        let parsed2 = parse_args(&[String::from("kiln-web-service"), String::from("kiln-fleet")])?;
        let ParseResult::Args(args2) = parsed2 else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(args2.targets, vec!["web-service", "fleet"]);

        assert!(parse_args(&[String::from("bogus")]).is_err());
        assert!(parse_args(&[String::from("cockpit-wasm")]).is_err());
        assert!(parse_args(&[String::from("all"), String::from("--no-audit")]).is_err());
        assert!(
            parse_args(&[
                String::from("all"),
                String::from("--cockpit-dir"),
                String::from("/tmp/none"),
            ])
            .is_err()
        );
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
        assert_eq!(verdict.components.len(), 2);
        assert!(verdict.components.iter().all(|c| c.dry_run));
        assert_eq!(runner.captured_cmds.len(), 2);
        Ok(())
    }

    fn write_prebuilt(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
        fs::write(dir.join(name), bytes).map_err(|e| format!("write prebuilt {name}: {e}"))
    }

    fn hot_ship_argv(td: &TempDir, prebuilt: &Path, target: &str) -> Vec<String> {
        vec![
            target.to_owned(),
            String::from("--dry-run"),
            String::from("--json"),
            String::from("--kiln-dir"),
            td.0.to_string_lossy().into_owned(),
            String::from("--prebuilt-dir"),
            prebuilt.to_string_lossy().into_owned(),
        ]
    }

    #[test]
    fn parse_args_reads_prebuilt_dir_and_online_flags() -> Result<(), String> {
        let ParseResult::Args(args) = parse_args(&[
            String::from("web-service"),
            String::from("--prebuilt-dir"),
            String::from("/opt/rel"),
        ])?
        else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(args.prebuilt_dir, Some(PathBuf::from("/opt/rel")));
        assert!(!args.online);

        let ParseResult::Args(eq_form) = parse_args(&[
            String::from("fleet"),
            String::from("--prebuilt-dir=/opt/rel2"),
        ])?
        else {
            return Err(String::from("expected Args"));
        };
        assert_eq!(eq_form.prebuilt_dir, Some(PathBuf::from("/opt/rel2")));

        let ParseResult::Args(online) =
            parse_args(&[String::from("fleet"), String::from("--online")])?
        else {
            return Err(String::from("expected Args"));
        };
        assert!(online.online);
        assert!(online.prebuilt_dir.is_none());

        assert!(parse_args(&[String::from("fleet"), String::from("--prebuilt-dir")]).is_err());
        assert!(
            parse_args(&[
                String::from("fleet"),
                String::from("--prebuilt-dir=/opt/rel"),
                String::from("--online"),
            ])
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn cargo_build_args_are_locked_and_offline_unless_online() {
        let offline = cargo_build_args("kiln-web-service", "kiln-web-service", false);
        assert_eq!(
            offline,
            vec![
                "cargo",
                "build",
                "--release",
                "--locked",
                "--offline",
                "-p",
                "kiln-web-service",
                "--bin",
                "kiln-web-service",
            ]
        );
        let online = cargo_build_args("kiln-fleet", "kiln-fleet", true);
        assert!(online.iter().any(|a| a == "--locked"));
        assert!(!online.iter().any(|a| a == "--offline"));
    }

    #[test]
    fn prebuilt_dir_dry_run_plans_without_building_and_uses_headless_probe() -> Result<(), String> {
        let td = TempDir::new("prebuilt-ok")?;
        let rel = td.0.join("release");
        fs::create_dir_all(&rel).map_err(|e| format!("mkdir release: {e}"))?;
        write_prebuilt(&rel, "kiln-web-service", b"web-bin")?;
        write_prebuilt(&rel, "kiln-fleet", b"fleet-bin")?;
        let fake_kiln = td.0.join("fake-kiln");
        let mut runner = FakeHotShipRunner {
            captured_cmds: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();

        let rc = run_with_runner(
            &hot_ship_argv(&td, &rel, "all"),
            Some(&fake_kiln),
            &mut runner,
            &mut out,
            &mut err,
        );
        assert_eq!(rc, 0, "stderr: {}", String::from_utf8_lossy(&err));

        // Only `kiln ship` invocations: no cargo/nix build was issued.
        assert_eq!(runner.captured_cmds.len(), 2);
        assert!(
            runner
                .captured_cmds
                .iter()
                .all(|cmd| cmd.get(1).map(String::as_str) == Some("ship"))
        );
        let web_ship = runner
            .captured_cmds
            .iter()
            .find(|cmd| cmd.get(2).map(String::as_str) == Some("kiln-web-service"))
            .ok_or_else(|| String::from("missing web-service ship command"))?;
        let slo_idx = web_ship
            .iter()
            .position(|a| a == "--slo-url")
            .ok_or_else(|| String::from("missing --slo-url"))?;
        assert_eq!(
            web_ship.get(slo_idx.saturating_add(1)).map(String::as_str),
            Some("https://kiln.blr.dev/healthz")
        );
        Ok(())
    }

    #[test]
    fn prebuilt_dir_fails_closed_before_shipping_anything() -> Result<(), String> {
        let td = TempDir::new("prebuilt-missing")?;
        let rel = td.0.join("release");
        fs::create_dir_all(&rel).map_err(|e| format!("mkdir release: {e}"))?;
        write_prebuilt(&rel, "kiln-web-service", b"web-bin")?;
        let fake_kiln = td.0.join("fake-kiln");
        let mut runner = FakeHotShipRunner {
            captured_cmds: Vec::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();

        let rc = run_with_runner(
            &hot_ship_argv(&td, &rel, "all"),
            Some(&fake_kiln),
            &mut runner,
            &mut out,
            &mut err,
        );
        assert_eq!(rc, 1);
        let stderr = String::from_utf8_lossy(&err);
        assert!(stderr.contains("kiln-fleet"), "stderr: {stderr}");
        assert!(
            runner.captured_cmds.is_empty(),
            "web-service must not ship when fleet binary is missing"
        );
        assert!(out.is_empty());
        Ok(())
    }

    #[test]
    fn prebuilt_binary_rejects_empty_and_non_file_entries() -> Result<(), String> {
        let td = TempDir::new("prebuilt-bad")?;
        write_prebuilt(&td.0, "kiln-fleet", b"")?;
        fs::create_dir_all(td.0.join("kiln-web-service")).map_err(|e| format!("mkdir: {e}"))?;
        assert!(resolve_prebuilt_binary(&td.0, "kiln-fleet").is_err());
        assert!(resolve_prebuilt_binary(&td.0, "kiln-web-service").is_err());
        assert!(resolve_prebuilt_binary(&td.0, "absent").is_err());
        write_prebuilt(&td.0, "kiln-fleet", b"x")?;
        assert_eq!(
            resolve_prebuilt_binary(&td.0, "kiln-fleet")?,
            td.0.join("kiln-fleet")
        );
        Ok(())
    }

    #[test]
    fn web_service_slo_probe_targets_headless_healthz() -> Result<(), String> {
        let web = component_spec("web-service").ok_or_else(|| String::from("web spec"))?;
        assert_eq!(web.slo_url, "https://kiln.blr.dev/healthz");
        assert!(!web.slo_url.contains("cockpit"));
        let fleet = component_spec("fleet").ok_or_else(|| String::from("fleet spec"))?;
        assert_eq!(fleet.slo_url, resolve_fleet_slo_url());
        assert!(fleet.slo_url.ends_with("/v1/health"));
        assert_eq!(
            resolve_fleet_slo_url_with(
                |key| {
                    if key == "KILN_URL" {
                        Some("http://100.110.43.11:8095/".to_owned())
                    } else {
                        None
                    }
                },
                |_| None,
            ),
            "http://100.110.43.11:8095/v1/health"
        );
        assert_eq!(
            resolve_fleet_slo_url_with(|_| None, |_| None),
            FLEET_SLO_URL
        );
        Ok(())
    }
}
