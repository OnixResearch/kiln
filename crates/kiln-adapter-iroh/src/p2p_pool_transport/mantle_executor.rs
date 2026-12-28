use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use onix_fleet_wire_core::hex::blake3_hash_hex;
use serde::Deserialize;

use super::bao::{BaoBuildDispatchManifest, BaoCasEntry, compute_bao_cas_entry};
use super::daemon_config::read_system_entropy_32;
use super::nix_executor::{
    ExecutedNarBuild, NarBuildExecutor, NixStoreBuildExecutor, encode_canonical_nar,
    run_command_bounded_io,
};
use super::protocol::P2pPoolError;
use super::{
    DEFAULT_BUILD_SUBPROCESS_TIMEOUT, DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
    MAX_BUILD_CONTROL_STDOUT_BYTES, MAX_BUILD_STDERR_BYTES,
};

static MANTLE_EXEC_WORK_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkDirGuard(PathBuf);

impl Drop for TempWorkDirGuard {
    fn drop(&mut self) {
        make_tree_writable(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_tree_writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_tree_writable(&entry.path());
            }
        }
    }
}

#[derive(Deserialize)]
struct MantleBuildReportJson {
    schema: String,
    #[serde(default)]
    outcomes: Vec<MantleBuildOutcomeJson>,
    #[serde(default)]
    failed: Vec<MantleBuildFailureJson>,
}

#[derive(Deserialize)]
struct MantleBuildOutcomeJson {
    #[serde(default)]
    outputs: Vec<MantleBuildOutputJson>,
}

#[derive(Deserialize)]
struct MantleBuildOutputJson {
    path: String,
    #[serde(default)]
    artifact_attestation: Option<MantleArtifactAttestationJson>,
}

#[derive(Deserialize)]
struct MantleArtifactAttestationJson {
    #[serde(default)]
    logical_path: Option<String>,
}

#[derive(Deserialize)]
struct MantleBuildFailureJson {
    #[serde(default)]
    message: Option<String>,
}

/// Zero-Nix build executor invoking `mantle --state-dir <work>/state --store <work>/store build --json`
/// and exporting the realized output as canonical deterministic `nix-archive-1` NAR bytes.
#[derive(Clone, Debug)]
pub struct MantleBuildExecutor {
    mantle_bin: PathBuf,
    max_export_bytes: usize,
    build_timeout: Duration,
    allowed_recipe_roots: Vec<PathBuf>,
}

impl Default for MantleBuildExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MantleBuildExecutor {
    pub fn new() -> Self {
        Self {
            mantle_bin: PathBuf::from("mantle"),
            max_export_bytes: DEFAULT_MAX_P2P_POOL_FRAME_BYTES,
            build_timeout: DEFAULT_BUILD_SUBPROCESS_TIMEOUT,
            allowed_recipe_roots: Vec::new(),
        }
    }

    pub fn with_binary(mut self, mantle_bin: impl Into<PathBuf>) -> Self {
        self.mantle_bin = mantle_bin.into();
        self
    }

    pub fn with_max_export_bytes(mut self, max_export_bytes: usize) -> Self {
        self.max_export_bytes = max_export_bytes;
        self
    }

    pub fn with_build_timeout(mut self, build_timeout: Duration) -> Self {
        self.build_timeout = build_timeout.max(Duration::from_millis(50));
        self
    }

    /// Admit a host directory root from which local `.ncl` recipe paths may be read when
    /// `nar_input_bytes` is empty. When no roots are configured, arbitrary host `.ncl` paths
    /// are rejected fail-closed.
    pub fn with_allowed_recipe_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.allowed_recipe_roots.push(root.into());
        self
    }
}

impl NarBuildExecutor for MantleBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        let bin = self.mantle_bin.clone();
        let max_export_bytes = self.max_export_bytes;
        let build_timeout = self.build_timeout;
        let allowed_recipe_roots = self.allowed_recipe_roots.clone();
        let drv_hash = drv_hash.to_owned();
        let drv_path = drv_path.to_owned();
        let nar_input_bytes = nar_input_bytes.to_vec();
        Box::pin(async move {
            if drv_hash.is_empty() || drv_path.is_empty() {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_hash and drv_path must be non-empty".to_owned(),
                ));
            }
            if drv_path.starts_with('-') || drv_path.contains('\0') {
                return Err(P2pPoolError::InvalidRequest(
                    "drv_path must not start with '-' or contain NUL".to_owned(),
                ));
            }
            tokio::task::spawn_blocking(move || {
                run_mantle_build_isolated(
                    &bin,
                    &drv_path,
                    &nar_input_bytes,
                    max_export_bytes,
                    build_timeout,
                    &allowed_recipe_roots,
                )
            })
            .await
            .map_err(|err| {
                P2pPoolError::ExecutorFailed(format!("mantle build task join error: {err}"))
            })?
        })
    }
}

fn resolve_admitted_mantle_ncl_path(
    drv_path: &str,
    allowed_recipe_roots: &[PathBuf],
) -> Result<PathBuf, P2pPoolError> {
    if allowed_recipe_roots.is_empty() {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle executor rejects local host .ncl path '{drv_path}' without admitted recipe roots; supply inline nar_input_bytes"
        )));
    }
    let candidate_raw = drv_path.strip_prefix("mantle:").unwrap_or(drv_path);
    if candidate_raw.is_empty()
        || candidate_raw.starts_with('-')
        || candidate_raw.contains('\0')
        || !candidate_raw.ends_with(".ncl")
    {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle executor requires non-empty nar_input_bytes or a confined .ncl drv_path (got '{drv_path}')"
        )));
    }
    let candidate = Path::new(candidate_raw);
    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(P2pPoolError::InvalidRequest(format!(
                "mantle .ncl path must not contain parent traversal '..': {drv_path}"
            )));
        }
    }
    let symlink_meta = fs::symlink_metadata(candidate).map_err(|_| {
        P2pPoolError::InvalidRequest(format!(
            "mantle derivation file does not exist: {}",
            candidate.display()
        ))
    })?;
    if symlink_meta.file_type().is_symlink() || !symlink_meta.is_file() {
        return Err(P2pPoolError::InvalidRequest(format!(
            "mantle derivation path must be a regular non-symlink .ncl file: {}",
            candidate.display()
        )));
    }
    let canonical_candidate = fs::canonicalize(candidate).map_err(|err| {
        P2pPoolError::InvalidRequest(format!(
            "cannot canonicalize mantle derivation path {}: {err}",
            candidate.display()
        ))
    })?;
    if canonical_candidate.extension().and_then(|e| e.to_str()) != Some("ncl") {
        return Err(P2pPoolError::InvalidRequest(format!(
            "canonical mantle derivation path must end with .ncl: {}",
            canonical_candidate.display()
        )));
    }
    for root in allowed_recipe_roots {
        if let Ok(canonical_root) = fs::canonicalize(root)
            && canonical_candidate.starts_with(&canonical_root)
        {
            return Ok(canonical_candidate);
        }
    }
    Err(P2pPoolError::InvalidRequest(format!(
        "mantle derivation path '{}' escapes admitted recipe roots",
        candidate.display()
    )))
}

pub(super) fn derive_mantle_work_dir_suffix(
    entropy: Result<[u8; 32], P2pPoolError>,
) -> Result<String, P2pPoolError> {
    let bytes = entropy?;
    Ok(blake3_hash_hex(&bytes).chars().take(12).collect())
}

fn run_mantle_build_isolated(
    bin: &Path,
    drv_path: &str,
    nar_input_bytes: &[u8],
    max_export_bytes: usize,
    build_timeout: Duration,
    allowed_recipe_roots: &[PathBuf],
) -> Result<ExecutedNarBuild, P2pPoolError> {
    let seq = MANTLE_EXEC_WORK_SEQ.fetch_add(1, Ordering::Relaxed);
    let suffix = derive_mantle_work_dir_suffix(read_system_entropy_32())?;
    let work_dir = std::env::temp_dir().join(format!(
        "kiln-mantle-p2p-{}-{seq}-{suffix}",
        std::process::id()
    ));
    let state_dir = work_dir.join("state");
    let store_dir = work_dir.join("store");
    fs::create_dir_all(&state_dir).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!(
            "create mantle state dir {}: {err}",
            state_dir.display()
        ))
    })?;
    let _work_guard = TempWorkDirGuard(work_dir.clone());
    fs::create_dir_all(&store_dir).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!(
            "create mantle store dir {}: {err}",
            store_dir.display()
        ))
    })?;

    let ncl_file = if !nar_input_bytes.is_empty() {
        let input_path = work_dir.join("input.ncl");
        fs::write(&input_path, nar_input_bytes).map_err(|err| {
            P2pPoolError::ExecutorFailed(format!(
                "write mantle input.ncl {}: {err}",
                input_path.display()
            ))
        })?;
        input_path
    } else {
        resolve_admitted_mantle_ncl_path(drv_path, allowed_recipe_roots)?
    };

    let mut cmd = Command::new(bin);
    cmd.arg("--state-dir")
        .arg(&state_dir)
        .arg("--store")
        .arg(&store_dir)
        .arg("build")
        .arg("--json")
        .arg(&ncl_file);
    let output = run_command_bounded_io(
        &mut cmd,
        &format!("mantle build ({})", bin.display()),
        None,
        MAX_BUILD_CONTROL_STDOUT_BYTES,
        MAX_BUILD_STDERR_BYTES,
        build_timeout,
    )?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let failed_msg = serde_json::from_slice::<MantleBuildReportJson>(&output.stdout)
            .ok()
            .and_then(|r| r.failed.into_iter().find_map(|f| f.message));
        let detail = match (failed_msg, stderr.trim()) {
            (Some(msg), "") => msg,
            (Some(msg), err_txt) => format!("{msg}; stderr: {err_txt}"),
            (None, err_txt) if !err_txt.is_empty() => err_txt.to_owned(),
            (None, _) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        };
        return Err(P2pPoolError::ExecutorFailed(format!(
            "mantle build failed ({}): {detail}",
            output.status
        )));
    }

    let report: MantleBuildReportJson = serde_json::from_slice(&output.stdout).map_err(|err| {
        P2pPoolError::ExecutorFailed(format!("parse mantle build --json report: {err}"))
    })?;
    if report.schema != "crunch-build-report-v1" {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "unexpected mantle build report schema '{}'; expected 'crunch-build-report-v1'",
            report.schema
        )));
    }
    let first_output = report
        .outcomes
        .first()
        .and_then(|outcome| outcome.outputs.first())
        .ok_or_else(|| {
            P2pPoolError::ExecutorFailed(
                "mantle build report contained no realized output in outcomes[0].outputs[0]"
                    .to_owned(),
            )
        })?;
    if first_output.path.trim().is_empty() {
        return Err(P2pPoolError::ExecutorFailed(
            "mantle build report returned empty physical output path".to_owned(),
        ));
    }
    let physical_path = PathBuf::from(&first_output.path);
    if !physical_path.exists() {
        return Err(P2pPoolError::ExecutorFailed(format!(
            "realized mantle output path does not exist on disk: {}",
            physical_path.display()
        )));
    }
    let logical_path = first_output
        .artifact_attestation
        .as_ref()
        .and_then(|att| att.logical_path.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&first_output.path)
        .to_owned();

    let nar_bytes = encode_canonical_nar(&physical_path, max_export_bytes)?;
    Ok(ExecutedNarBuild {
        output_path: logical_path,
        nar_bytes,
    })
}

pub(super) fn starts_with_nix_nar_magic(bytes: &[u8]) -> bool {
    // Raw `nix-archive-1` NAR header: u64 LE length 13 + "nix-archive-1"
    const RAW_NAR_PREFIX: &[u8] = b"\x0d\x00\x00\x00\x00\x00\x00\x00nix-archive-1";
    // `nix-store --export` stream header: u64 LE 1 + raw NAR header
    const EXPORT_NAR_PREFIX: &[u8] =
        b"\x01\x00\x00\x00\x00\x00\x00\x00\x0d\x00\x00\x00\x00\x00\x00\x00nix-archive-1";
    bytes.starts_with(EXPORT_NAR_PREFIX) || bytes.starts_with(RAW_NAR_PREFIX)
}

fn is_mantle_derivation(drv_path: &str, nar_input_bytes: &[u8]) -> bool {
    !starts_with_nix_nar_magic(nar_input_bytes)
        && (drv_path.ends_with(".ncl") || drv_path.starts_with("mantle:"))
}

/// Hybrid auto-routing executor for `--executor auto`.
///
/// Routes `.ncl` / `mantle:` derivations directly to [`MantleBuildExecutor`] (zero `nix-store`
/// dependency on zero-Nix OnixOS hosts) and legacy Nix `.drv` builds to [`NixStoreBuildExecutor`].
#[derive(Clone, Debug, Default)]
pub struct HybridBuildExecutor {
    mantle: MantleBuildExecutor,
    nix_store: NixStoreBuildExecutor,
}

impl HybridBuildExecutor {
    pub fn new(mantle: MantleBuildExecutor, nix_store: NixStoreBuildExecutor) -> Self {
        Self { mantle, nix_store }
    }

    pub fn mantle(&self) -> &MantleBuildExecutor {
        &self.mantle
    }

    pub fn nix_store(&self) -> &NixStoreBuildExecutor {
        &self.nix_store
    }
}

impl NarBuildExecutor for HybridBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        if is_mantle_derivation(drv_path, nar_input_bytes) {
            self.mantle
                .execute_build(drv_hash, drv_path, nar_input_bytes)
        } else {
            self.nix_store
                .execute_build(drv_hash, drv_path, nar_input_bytes)
        }
    }
}

/// Deterministic in-memory NAR build executor for reproducible unit and loopback E2E tests.
///
/// Honest builders using the same `divergence_salt` (default empty) produce bit-for-bit identical
/// synthetic NAR bytes for the same `(drv_hash, drv_path, nar_input_bytes)`. A rogue builder can
/// supply a non-empty `divergence_salt` or per-derivation `overrides` to trigger equivocation.
#[derive(Debug)]
pub struct DeterministicMemoryBuildExecutor {
    divergence_salt: Vec<u8>,
    overrides: BTreeMap<String, Vec<u8>>,
    invocations: AtomicU64,
}

impl Default for DeterministicMemoryBuildExecutor {
    fn default() -> Self {
        Self::honest()
    }
}

impl DeterministicMemoryBuildExecutor {
    pub fn honest() -> Self {
        Self {
            divergence_salt: Vec::new(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_divergence_salt(salt: impl Into<Vec<u8>>) -> Self {
        Self {
            divergence_salt: salt.into(),
            overrides: BTreeMap::new(),
            invocations: AtomicU64::new(0),
        }
    }

    pub fn with_override(mut self, drv_hash: impl Into<String>, nar_bytes: Vec<u8>) -> Self {
        self.overrides.insert(drv_hash.into(), nar_bytes);
        self
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl NarBuildExecutor for DeterministicMemoryBuildExecutor {
    fn execute_build<'a>(
        &'a self,
        drv_hash: &'a str,
        drv_path: &'a str,
        nar_input_bytes: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedNarBuild, P2pPoolError>> + Send + 'a>> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let nar_bytes = if let Some(overridden) = self.overrides.get(drv_hash) {
            overridden.clone()
        } else {
            let mut payload = Vec::with_capacity(
                64 + drv_hash.len()
                    + drv_path.len()
                    + nar_input_bytes.len()
                    + self.divergence_salt.len(),
            );
            payload.extend_from_slice(b"nix-archive-1:kiln-p2p-pool-v1:");
            payload.extend_from_slice(&(drv_hash.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_hash.as_bytes());
            payload.extend_from_slice(&(drv_path.len() as u64).to_le_bytes());
            payload.extend_from_slice(drv_path.as_bytes());
            payload.extend_from_slice(&(nar_input_bytes.len() as u64).to_le_bytes());
            payload.extend_from_slice(nar_input_bytes);
            if !self.divergence_salt.is_empty() {
                payload.extend_from_slice(b":salt:");
                payload.extend_from_slice(&self.divergence_salt);
            }
            payload
        };
        let digest = blake3_hash_hex(&nar_bytes);
        let short_hash: String = digest.chars().take(32).collect();
        let output_path = format!("/nix/store/{short_hash}-kiln-p2p-out");
        Box::pin(async move {
            Ok(ExecutedNarBuild {
                output_path,
                nar_bytes,
            })
        })
    }
}

/// Realized Bao CAS output artifacts produced by a [`BaoManifestBuildExecutor`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutedBaoManifestBuild {
    pub output_entries: Vec<BaoCasEntry>,
    pub inline_output_blobs: BTreeMap<String, Vec<u8>>,
}

/// Pluggable executor for remote Bao CAS manifest builds over Iroh P2P QUIC (zero SSH `nix copy`).
pub trait BaoManifestBuildExecutor: Send + Sync + fmt::Debug {
    fn execute_bao_manifest<'a>(
        &'a self,
        manifest: &'a BaoBuildDispatchManifest,
        inline_input_blobs: &'a BTreeMap<String, Vec<u8>>,
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedBaoManifestBuild, P2pPoolError>> + Send + 'a>>;
}

/// Deterministic in-memory Bao CAS manifest executor for reproducible unit and loopback Iroh tests.
#[derive(Debug, Default)]
pub struct DeterministicBaoManifestExecutor {
    tamper_output_digest: bool,
    invocations: AtomicU64,
}

impl DeterministicBaoManifestExecutor {
    #[must_use]
    pub fn honest() -> Self {
        Self {
            tamper_output_digest: false,
            invocations: AtomicU64::new(0),
        }
    }

    /// Construct a deliberately faulty executor that emits a corrupted output blob digest to prove
    /// fail-closed client verification over live Iroh QUIC.
    #[must_use]
    pub fn with_tampered_output_digest() -> Self {
        Self {
            tamper_output_digest: true,
            invocations: AtomicU64::new(0),
        }
    }

    pub fn invocation_count(&self) -> u64 {
        self.invocations.load(Ordering::SeqCst)
    }
}

impl BaoManifestBuildExecutor for DeterministicBaoManifestExecutor {
    fn execute_bao_manifest<'a>(
        &'a self,
        manifest: &'a BaoBuildDispatchManifest,
        inline_input_blobs: &'a BTreeMap<String, Vec<u8>>,
    ) -> Pin<Box<dyn Future<Output = Result<ExecutedBaoManifestBuild, P2pPoolError>> + Send + 'a>>
    {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        let mut artifact_bytes = Vec::new();
        artifact_bytes.extend_from_slice(b"bao-liquid-out-v1:");
        artifact_bytes.extend_from_slice(manifest.unit_kind.as_str().as_bytes());
        artifact_bytes.push(b':');
        artifact_bytes.extend_from_slice(manifest.target_triple.as_bytes());
        artifact_bytes.push(b':');
        artifact_bytes.extend_from_slice(manifest.manifest_digest.as_bytes());
        for entry in &manifest.input_entries {
            artifact_bytes.push(b'|');
            artifact_bytes.extend_from_slice(entry.logical_path.as_bytes());
            artifact_bytes.push(b'=');
            artifact_bytes.extend_from_slice(entry.blake3_digest.as_bytes());
            if let Some(inline) = inline_input_blobs.get(&entry.blake3_digest) {
                artifact_bytes.push(b':');
                artifact_bytes.extend_from_slice(inline);
            }
        }
        let logical_path = format!(
            "out/{}/{}/artifact.bin",
            manifest.unit_kind.as_str(),
            manifest.target_triple
        );
        let tamper = self.tamper_output_digest;
        Box::pin(async move {
            let mut entry = compute_bao_cas_entry(logical_path, &artifact_bytes)?;
            let mut blobs = BTreeMap::new();
            if tamper {
                let mut corrupted = artifact_bytes;
                corrupted.push(0xFF);
                blobs.insert(entry.blake3_digest.clone(), corrupted);
                // Keep entry digest pointing at the untampered digest so client catches mismatch.
                entry.byte_len = entry.byte_len.saturating_add(0);
            } else {
                blobs.insert(entry.blake3_digest.clone(), artifact_bytes);
            }
            Ok(ExecutedBaoManifestBuild {
                output_entries: vec![entry],
                inline_output_blobs: blobs,
            })
        })
    }
}
