//! Autonomous commutativity prover port and bounded `mantle-drvcs` subprocess adapter.
//!
//! Connects [`super::driver::MergeTrainDriver`] to the standalone `mantle-drvcs`
//! prover (`mantle-drvcs prove <DIR> <DRV_A_JSON> <DRV_B_JSON>`) through a strict
//! hexagonal port ([`CommutativityProverPort`]) that fails closed on missing local
//! derivation files, timeouts, non-zero exits, oversized output, malformed JSON,
//! or cryptographic proof/request mismatches.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// Default `mantle-drvcs` executable name resolved safely against absolute `PATH` entries.
pub const DEFAULT_DRVCS_BINARY: &str = "mantle-drvcs";
/// Domain separation prefix matching `mantle_drvcs_core::COMMUTATIVITY_PROOF_DOMAIN`.
pub const DRVCS_COMMUTATIVITY_PROOF_DOMAIN: &[u8] = b"mantle-drvcs-commutativity-proof-v1\0";
/// Default subprocess timeout for one commutativity probe (10 seconds).
pub const DEFAULT_PROVER_TIMEOUT_MS: u64 = 10_000;
/// Minimum allowed subprocess timeout for one commutativity probe (100 ms).
pub const MIN_PROVER_TIMEOUT_MS: u64 = 100;
/// Maximum allowed subprocess timeout for one commutativity probe (60 seconds).
pub const MAX_PROVER_TIMEOUT_MS: u64 = 60_000;
/// Default bounded stdout/stderr capture ceiling (64 KiB).
pub const DEFAULT_PROVER_MAX_OUTPUT_BYTES: u64 = 65_536;
/// Minimum configurable stdout/stderr capture ceiling (1 KiB).
pub const MIN_PROVER_OUTPUT_BYTES: u64 = 1_024;
/// Maximum configurable stdout/stderr capture ceiling (256 KiB).
pub const MAX_PROVER_OUTPUT_BYTES: u64 = 256 * 1024;
/// Maximum accepted byte length for CLI tokens passed to the prover subprocess.
const MAX_PROVER_TOKEN_BYTES: usize = 128;
/// Maximum retained UTF-8 byte length for diagnostic reason strings.
const MAX_PROVER_REASON_BYTES: usize = 512;

/// Typed request to prove pairwise commutativity of two queued PR derivations
/// against a shared base revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommutativityProbeRequest {
    /// Optional local repository root directory. When `None`,
    /// [`SubprocessDrvcsProverPort`] falls back to its configured default root.
    pub repo_root: Option<PathBuf>,
    /// Target base revision / SHA on which both derivations are evaluated.
    pub base_ref: String,
    /// First queued pull request number.
    pub left_pr: u64,
    /// Second queued pull request number.
    pub right_pr: u64,
    /// Queue entry identifier for `left_pr` (e.g. `"pr-101"`).
    pub left_entry_id: String,
    /// Queue entry identifier for `right_pr` (e.g. `"pr-102"`).
    pub right_entry_id: String,
    /// Cryptographic derivation reference attached to `left_pr`.
    pub left: kiln_review_core::merge_train::TransformDerivationRef,
    /// Cryptographic derivation reference attached to `right_pr`.
    pub right: kiln_review_core::merge_train::TransformDerivationRef,
}

impl CommutativityProbeRequest {
    /// Canonical unordered pull-request pair `(min(left_pr, right_pr), max(left_pr, right_pr))`.
    #[must_use]
    pub const fn canonical_pair(&self) -> (u64, u64) {
        if self.left_pr <= self.right_pr {
            (self.left_pr, self.right_pr)
        } else {
            (self.right_pr, self.left_pr)
        }
    }
}

/// Typed outcome returned by [`CommutativityProverPort::prove`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommutativityProbeOutcome {
    /// Both application orders converged to the identical canonical tree digest.
    Commutes(kiln_review_core::merge_train::CommutativityProof),
    /// The two derivations do not commute or conflict under replay.
    NonCommuting { reason: String },
    /// Commutativity could not be established; callers must fail closed to serial ordering.
    Inconclusive { reason: String },
}

/// Fail-closed operational or validation error from [`CommutativityProverPort`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommutativityProverError {
    /// Request fields failed strict validation before invoking the prover.
    InvalidRequest(String),
    /// Configured prover binary path was empty, non-UTF-8, contained control chars, or used `..`.
    InvalidBinaryPath(String),
    /// Prover binary could not be located or spawned.
    SpawnFailed(String),
    /// Prover subprocess exceeded its bounded timeout.
    TimedOut { timeout_ms: u64 },
    /// Prover subprocess exceeded its bounded stdout/stderr output ceiling.
    OutputTooLarge { max_bytes: u64 },
    /// Prover subprocess exited with a non-zero exit code or signal.
    NonZeroExit {
        exit_code: Option<i32>,
        stderr: String,
    },
    /// Prover stdout was not valid UTF-8 or violated the strict wire JSON schema.
    InvalidOutput(String),
    /// Parsed proof did not match the requested PR pair, base ref, derivation digests, or proof hash.
    ProofMismatch(String),
}

impl std::fmt::Display for CommutativityProverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRequest(msg) => write!(f, "commutativity_prover_invalid_request: {msg}"),
            Self::InvalidBinaryPath(msg) => {
                write!(f, "commutativity_prover_invalid_binary: {msg}")
            }
            Self::SpawnFailed(msg) => write!(f, "commutativity_prover_spawn_failed: {msg}"),
            Self::TimedOut { timeout_ms } => {
                write!(f, "commutativity_prover_timed_out after {timeout_ms}ms")
            }
            Self::OutputTooLarge { max_bytes } => {
                write!(
                    f,
                    "commutativity_prover_output_too_large (limit {max_bytes} bytes)"
                )
            }
            Self::NonZeroExit { exit_code, stderr } => {
                let code = exit_code.map_or_else(|| "signal".to_owned(), |value| value.to_string());
                if stderr.is_empty() {
                    write!(f, "commutativity_prover_nonzero_exit ({code})")
                } else {
                    write!(f, "commutativity_prover_nonzero_exit ({code}): {stderr}")
                }
            }
            Self::InvalidOutput(msg) => write!(f, "commutativity_prover_invalid_output: {msg}"),
            Self::ProofMismatch(msg) => write!(f, "commutativity_prover_proof_mismatch: {msg}"),
        }
    }
}

impl std::error::Error for CommutativityProverError {}

/// Hexagonal port for proving whether two queued PR transform derivations commute.
pub trait CommutativityProverPort: Send + Sync + std::fmt::Debug {
    /// Probe whether `request.left` and `request.right` commute on `request.base_ref`.
    ///
    /// # Errors
    /// Returns [`CommutativityProverError`] on validation, execution, timeout,
    /// output-bound, or schema/binding failure. Callers MUST fail closed to
    /// serialized batch ordering whenever an error is returned.
    fn prove(
        &self,
        request: &CommutativityProbeRequest,
    ) -> Result<CommutativityProbeOutcome, CommutativityProverError>;
}

/// Output mode for [`SubprocessDrvcsProverPort`] invocations of `mantle-drvcs prove`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DrvcsProveMode {
    /// Direct `mantle-drvcs prove <DIR> <DRV_A_JSON> <DRV_B_JSON>` (default).
    /// Exits 0 on all verdicts (`commutative`, `non_commutative`, `conflict`) and
    /// emits full `mantle_drvcs_core::CommutativityProof` including
    /// `derivation_a_blake3`, `derivation_b_blake3`, and verifiable `proof_blake3`.
    #[default]
    CoreProofJson,
    /// `mantle-drvcs prove <DIR> <DRV_A_JSON> <DRV_B_JSON> --kiln-json --actor <ACTOR> --base-sha <BASE_SHA> --pr-a <PR_A> --pr-b <PR_B>`.
    /// Emits wire-exact `KilnRecordProofRequest` JSON.
    KilnJson { actor: String },
}

/// Production [`CommutativityProverPort`] invoking `mantle-drvcs prove`
/// through `bounded-exec` with cleared environment, no shell, bounded timeout,
/// and bounded stdout/stderr capture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubprocessDrvcsProverPort {
    binary: PathBuf,
    repo_root: Option<PathBuf>,
    derivations_dir: Option<PathBuf>,
    mode: DrvcsProveMode,
    timeout_ms: u64,
    max_output_bytes: u64,
    #[cfg(test)]
    test_prefix_args: Vec<std::ffi::OsString>,
}

impl Default for SubprocessDrvcsProverPort {
    fn default() -> Self {
        Self::default_binary()
    }
}

impl SubprocessDrvcsProverPort {
    /// Construct a prover port targeting an explicit `mantle-drvcs` binary path.
    #[must_use]
    pub fn new(binary: PathBuf) -> Self {
        Self {
            binary,
            repo_root: None,
            derivations_dir: None,
            mode: DrvcsProveMode::CoreProofJson,
            timeout_ms: DEFAULT_PROVER_TIMEOUT_MS,
            max_output_bytes: DEFAULT_PROVER_MAX_OUTPUT_BYTES,
            #[cfg(test)]
            test_prefix_args: Vec::new(),
        }
    }

    /// Construct a prover port resolving [`DEFAULT_DRVCS_BINARY`] safely via absolute `PATH` entries.
    #[must_use]
    pub fn default_binary() -> Self {
        Self::new(PathBuf::from(DEFAULT_DRVCS_BINARY))
    }

    /// Configure the default workspace `<DIR>` passed to `mantle-drvcs prove`
    /// when [`CommutativityProbeRequest::repo_root`] is `None`.
    #[must_use]
    pub fn with_repo_root(mut self, repo_root: PathBuf) -> Self {
        self.repo_root = Some(repo_root);
        self
    }

    /// Configure the directory storing materialized `<derivation_blake3>.json`
    /// (or `<64-hex>.json`) derivation payloads passed as `<DRV_A_JSON>` / `<DRV_B_JSON>`.
    #[must_use]
    pub fn with_derivations_dir(mut self, derivations_dir: PathBuf) -> Self {
        self.derivations_dir = Some(derivations_dir);
        self
    }

    /// Configure the CLI output mode (defaults to [`DrvcsProveMode::CoreProofJson`]).
    #[must_use]
    pub fn with_prove_mode(mut self, mode: DrvcsProveMode) -> Self {
        self.mode = mode;
        self
    }

    /// Override the bounded subprocess timeout (clamped to `100ms..=60_000ms`).
    #[must_use]
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms.clamp(MIN_PROVER_TIMEOUT_MS, MAX_PROVER_TIMEOUT_MS);
        self
    }

    /// Override the bounded stdout/stderr ceiling (clamped to `1 KiB..=256 KiB`).
    #[must_use]
    pub fn with_max_output_bytes(mut self, max_output_bytes: u64) -> Self {
        self.max_output_bytes =
            max_output_bytes.clamp(MIN_PROVER_OUTPUT_BYTES, MAX_PROVER_OUTPUT_BYTES);
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_test_prefix_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        self.test_prefix_args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Configured binary path.
    #[must_use]
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// Configured derivations directory, if any.
    #[must_use]
    pub fn derivations_dir(&self) -> Option<&Path> {
        self.derivations_dir.as_deref()
    }

    /// Effective timeout in milliseconds.
    #[must_use]
    pub const fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    /// Effective stdout/stderr ceiling in bytes.
    #[must_use]
    pub const fn max_output_bytes(&self) -> u64 {
        self.max_output_bytes
    }
}

impl CommutativityProverPort for SubprocessDrvcsProverPort {
    fn prove(
        &self,
        request: &CommutativityProbeRequest,
    ) -> Result<CommutativityProbeOutcome, CommutativityProverError> {
        validate_probe_request(request)?;
        if let DrvcsProveMode::KilnJson { ref actor } = self.mode {
            validate_prover_token("actor", actor)?;
        }
        if request.left.parent_tree_blake3 != request.right.parent_tree_blake3 {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: sanitize_reason(&format!(
                    "parent_tree_blake3 mismatch between PR #{} ({}) and PR #{} ({})",
                    request.left_pr,
                    request.left.parent_tree_blake3,
                    request.right_pr,
                    request.right.parent_tree_blake3
                )),
            });
        }

        let program = resolve_safe_binary(&self.binary)?;

        let Some(workspace_dir) = request.repo_root.as_deref().or(self.repo_root.as_deref()) else {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: "repo_root is not configured for local mantle-drvcs replay".to_owned(),
            });
        };
        crate::base::validate_clean_root_path(
            workspace_dir,
            "commutativity_prover_invalid_repo_root",
            "repo_root",
            "must not contain '..' path traversal",
        )
        .map_err(CommutativityProverError::InvalidRequest)?;
        if !crate::base::is_non_symlink_dir(workspace_dir) {
            return Err(CommutativityProverError::InvalidRequest(format!(
                "repo_root {} must be an existing non-symlink directory",
                workspace_dir.display()
            )));
        }

        let Some(derivations_dir) = self.derivations_dir.as_deref() else {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: "derivations_dir is not configured for local mantle-drvcs replay"
                    .to_owned(),
            });
        };
        crate::base::validate_clean_root_path(
            derivations_dir,
            "commutativity_prover_invalid_derivations_dir",
            "derivations_dir",
            "must not contain '..' path traversal",
        )
        .map_err(CommutativityProverError::InvalidRequest)?;
        if !crate::base::is_non_symlink_dir(derivations_dir) {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: sanitize_reason(&format!(
                    "derivations_dir {} is absent or not a non-symlink directory",
                    derivations_dir.display()
                )),
            });
        }

        let Some(drv_a_path) =
            resolve_derivation_json_file(derivations_dir, &request.left.derivation_blake3)?
        else {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: sanitize_reason(&format!(
                    "local derivation JSON for PR #{} ({}) is not materialized",
                    request.left_pr, request.left.derivation_blake3
                )),
            });
        };
        let Some(drv_b_path) =
            resolve_derivation_json_file(derivations_dir, &request.right.derivation_blake3)?
        else {
            return Ok(CommutativityProbeOutcome::Inconclusive {
                reason: sanitize_reason(&format!(
                    "local derivation JSON for PR #{} ({}) is not materialized",
                    request.right_pr, request.right.derivation_blake3
                )),
            });
        };

        let mut args = Vec::new();
        #[cfg(test)]
        args.extend(self.test_prefix_args.iter().cloned());
        args.extend(build_drvcs_prove_argv(
            workspace_dir,
            &drv_a_path,
            &drv_b_path,
            request,
            &self.mode,
        ));

        let max_output_bytes = usize::try_from(self.max_output_bytes).map_err(|_| {
            CommutativityProverError::InvalidRequest(
                "max_output_bytes exceeds host address space".to_owned(),
            )
        })?;
        let policy = bounded_exec::OutcomePolicy::new(vec![0], true, true).map_err(|_| {
            CommutativityProverError::InvalidRequest("execution policy is invalid".to_owned())
        })?;

        let mut environment = Vec::new();
        if let Some(path_env) = crate::runtime::env_var_os("PATH") {
            environment.push((std::ffi::OsString::from("PATH"), path_env));
        }

        let run_request = bounded_exec::RunRequest {
            command: bounded_exec::CommandSpec {
                program,
                args,
                current_dir: workspace_dir.to_path_buf(),
                environment_mode: bounded_exec::EnvironmentMode::Clear,
                environment,
                input: bounded_exec::Input::Null,
            },
            limits: bounded_exec::ExecutionLimits {
                timeout_ms: self.timeout_ms,
                stdin_max_bytes: crate::exec::STDIN_MAX_BYTES,
                stdout_max_bytes: max_output_bytes,
                stderr_max_bytes: max_output_bytes,
                poll_interval_ms: crate::exec::POLL_INTERVAL_MS,
                teardown_timeout_ms: crate::exec::TEARDOWN_TIMEOUT_MS,
            },
            termination_scope: bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy: policy,
        };

        let output = bounded_exec::run(run_request).map_err(|error| {
            CommutativityProverError::SpawnFailed(format!(
                "failed to execute {}: {error}",
                self.binary.display()
            ))
        })?;

        match (output.completion, output.disposition) {
            (bounded_exec::Completion::TimedOut, _) | (_, bounded_exec::Disposition::TimedOut) => {
                Err(CommutativityProverError::TimedOut {
                    timeout_ms: self.timeout_ms,
                })
            }
            (bounded_exec::Completion::Cancelled, _)
            | (_, bounded_exec::Disposition::Cancelled) => Err(
                CommutativityProverError::SpawnFailed("prover subprocess was cancelled".to_owned()),
            ),
            (_, bounded_exec::Disposition::OutputLimitExceeded(_)) => {
                Err(CommutativityProverError::OutputTooLarge {
                    max_bytes: self.max_output_bytes,
                })
            }
            (bounded_exec::Completion::Exited, bounded_exec::Disposition::ExitFailed) => {
                Err(CommutativityProverError::NonZeroExit {
                    exit_code: output.exit_code,
                    stderr: crate::exec::detail(&output.stderr.bytes),
                })
            }
            (bounded_exec::Completion::Exited, bounded_exec::Disposition::Succeeded) => {
                parse_drvcs_kiln_json_output(&output.stdout.bytes, request)
            }
        }
    }
}

/// Build the exact argv for the real `mantle-drvcs prove` CLI:
/// `mantle-drvcs prove <DIR> <DRV_A_JSON> <DRV_B_JSON> [--kiln-json --actor <ACTOR> --base-sha <BASE_SHA> --pr-a <PR_A> --pr-b <PR_B>]`.
fn build_drvcs_prove_argv(
    workspace_dir: &Path,
    drv_a_json: &Path,
    drv_b_json: &Path,
    request: &CommutativityProbeRequest,
    mode: &DrvcsProveMode,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "prove".into(),
        workspace_dir.as_os_str().to_os_string(),
        drv_a_json.as_os_str().to_os_string(),
        drv_b_json.as_os_str().to_os_string(),
    ];
    if let DrvcsProveMode::KilnJson { actor } = mode {
        args.push("--kiln-json".into());
        args.push("--actor".into());
        args.push(actor.clone().into());
        args.push("--base-sha".into());
        args.push(request.base_ref.clone().into());
        args.push("--pr-a".into());
        args.push(request.left_pr.to_string().into());
        args.push("--pr-b".into());
        args.push(request.right_pr.to_string().into());
    }
    args
}

/// Resolve a materialized derivation JSON file inside `derivations_dir` for a
/// validated `blake3:<64 lowercase hex>` digest without any path traversal or symlinks.
fn resolve_derivation_json_file(
    derivations_dir: &Path,
    derivation_blake3: &str,
) -> Result<Option<PathBuf>, CommutativityProverError> {
    let hex = extract_validated_blake3_hex(derivation_blake3)?;
    // Prefer canonical `<64-hex>.json`, with fallback to `blake3:<64-hex>.json`.
    let candidates = [
        derivations_dir.join(format!("{hex}.json")),
        derivations_dir.join(format!("blake3:{hex}.json")),
    ];
    for candidate in candidates {
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CommutativityProverError::InvalidRequest(format!(
                        "derivation JSON {} must not be a symlink",
                        candidate.display()
                    )));
                }
                if meta.file_type().is_file() {
                    return Ok(Some(candidate));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(CommutativityProverError::InvalidRequest(format!(
                    "cannot inspect derivation JSON {}: {error}",
                    candidate.display()
                )));
            }
        }
    }
    Ok(None)
}

fn extract_validated_blake3_hex(digest: &str) -> Result<&str, CommutativityProverError> {
    let Some(hex) = digest.strip_prefix("blake3:") else {
        return Err(CommutativityProverError::InvalidRequest(format!(
            "derivation digest '{digest}' must start with 'blake3:'"
        )));
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(CommutativityProverError::InvalidRequest(format!(
            "derivation digest '{digest}' must contain 64 lowercase hex characters"
        )));
    }
    Ok(hex)
}

fn validate_probe_request(
    request: &CommutativityProbeRequest,
) -> Result<(), CommutativityProverError> {
    if request.left_pr == 0 || request.right_pr == 0 {
        return Err(CommutativityProverError::InvalidRequest(
            "left_pr and right_pr must both be greater than zero".to_owned(),
        ));
    }
    if request.left_pr == request.right_pr {
        return Err(CommutativityProverError::InvalidRequest(
            "left_pr and right_pr must be distinct pull requests".to_owned(),
        ));
    }
    validate_prover_token("base_ref", &request.base_ref)?;
    validate_prover_token("left_entry_id", &request.left_entry_id)?;
    validate_prover_token("right_entry_id", &request.right_entry_id)?;
    request.left.validate().map_err(|error| {
        CommutativityProverError::InvalidRequest(format!("invalid left derivation: {error}"))
    })?;
    request.right.validate().map_err(|error| {
        CommutativityProverError::InvalidRequest(format!("invalid right derivation: {error}"))
    })?;
    validate_prover_token("left.derivation_blake3", &request.left.derivation_blake3)?;
    validate_prover_token("left.parent_tree_blake3", &request.left.parent_tree_blake3)?;
    validate_prover_token("right.derivation_blake3", &request.right.derivation_blake3)?;
    validate_prover_token(
        "right.parent_tree_blake3",
        &request.right.parent_tree_blake3,
    )?;
    Ok(())
}

fn validate_prover_token(field: &str, value: &str) -> Result<(), CommutativityProverError> {
    crate::base::require_safe_cli_token(value, MAX_PROVER_TOKEN_BYTES, || {
        format!("{field} is empty, too long, starts with '-', or contains whitespace/control chars")
    })
    .map_err(CommutativityProverError::InvalidRequest)
}

fn resolve_safe_binary(binary: &Path) -> Result<PathBuf, CommutativityProverError> {
    if binary.as_os_str().is_empty() {
        return Err(CommutativityProverError::InvalidBinaryPath(
            "prover binary path must not be empty".to_owned(),
        ));
    }
    let text = binary.to_str().ok_or_else(|| {
        CommutativityProverError::InvalidBinaryPath("prover binary path must be UTF-8".to_owned())
    })?;
    if text.contains('\0') || text.chars().any(char::is_control) {
        return Err(CommutativityProverError::InvalidBinaryPath(
            "prover binary path must not contain NUL or control characters".to_owned(),
        ));
    }
    let mut component_count: usize = 0;
    let mut is_single_normal = false;
    for component in binary.components() {
        component_count = component_count.saturating_add(1);
        match component {
            Component::ParentDir => {
                return Err(CommutativityProverError::InvalidBinaryPath(
                    "prover binary path must not contain '..' traversal".to_owned(),
                ));
            }
            Component::Normal(_) => {
                is_single_normal = component_count == 1;
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {
                is_single_normal = false;
            }
        }
    }

    if is_single_normal && component_count == 1 {
        let Some(path_var) = crate::runtime::env_var_os("PATH") else {
            return Err(CommutativityProverError::SpawnFailed(format!(
                "PATH is unset while resolving '{text}'"
            )));
        };
        for dir in std::env::split_paths(&path_var) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join(binary);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        return Err(CommutativityProverError::SpawnFailed(format!(
            "prover executable '{text}' not found on absolute PATH entries"
        )));
    }

    if binary.is_dir() {
        return Err(CommutativityProverError::InvalidBinaryPath(format!(
            "prover binary path {} is a directory",
            binary.display()
        )));
    }
    if !binary.is_file() {
        return Err(CommutativityProverError::SpawnFailed(format!(
            "prover executable {} does not exist",
            binary.display()
        )));
    }
    Ok(binary.to_path_buf())
}

/// Wire-exact JSON payload matching `mantle_drvcs::KilnRecordProofRequest` (from
/// `mantle-drvcs prove --kiln-json`) and `kiln_review_core::merge_train::CommutativityProof`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KilnWireProof {
    #[serde(default)]
    actor: Option<String>,
    pr_a: u64,
    pr_b: u64,
    base_sha: String,
    base_tree_blake3: String,
    ab_tree_blake3: String,
    ba_tree_blake3: String,
    proof_blake3: String,
    #[serde(default)]
    disjoint_paths: bool,
}

/// Wire-exact verdict matching `mantle_drvcs_core::CommutativityVerdict`.
/// Field order and serde tags are kept identical to `mantle-drvcs-core` so
/// canonical `proof_blake3` verification hashes byte-identically.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case", deny_unknown_fields)]
enum DrvcsCoreWireVerdict {
    Commutative {
        merged_tree_blake3: String,
        disjoint_paths: bool,
    },
    NonCommutative {
        ab_tree_blake3: String,
        ba_tree_blake3: String,
        diverging_paths: Vec<String>,
    },
    Conflict {
        order_ab_error: Option<String>,
        order_ba_error: Option<String>,
    },
}

/// Wire-exact proof payload matching `mantle_drvcs_core::CommutativityProof`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DrvcsCoreWireProof {
    base_tree_blake3: String,
    derivation_a_blake3: String,
    derivation_b_blake3: String,
    ab_tree_blake3: Option<String>,
    ba_tree_blake3: Option<String>,
    verdict: DrvcsCoreWireVerdict,
    proof_blake3: String,
}

#[derive(serde::Serialize)]
struct DrvcsProofDigestPayload<'a> {
    base_tree_blake3: &'a str,
    derivation_a_blake3: &'a str,
    derivation_b_blake3: &'a str,
    ab_tree_blake3: &'a Option<String>,
    ba_tree_blake3: &'a Option<String>,
    verdict: &'a DrvcsCoreWireVerdict,
}

fn compute_drvcs_core_proof_digest(
    wire: &DrvcsCoreWireProof,
) -> Result<String, CommutativityProverError> {
    let payload = DrvcsProofDigestPayload {
        base_tree_blake3: &wire.base_tree_blake3,
        derivation_a_blake3: &wire.derivation_a_blake3,
        derivation_b_blake3: &wire.derivation_b_blake3,
        ab_tree_blake3: &wire.ab_tree_blake3,
        ba_tree_blake3: &wire.ba_tree_blake3,
        verdict: &wire.verdict,
    };
    let encoded = serde_json::to_vec(&payload).map_err(|error| {
        CommutativityProverError::InvalidOutput(format!(
            "cannot re-encode drvcs proof payload for digest verification: {error}"
        ))
    })?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(DRVCS_COMMUTATIVITY_PROOF_DOMAIN);
    hasher.update(&encoded);
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum WireStatusKind {
    NonCommuting,
    Inconclusive,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusWireEnvelope {
    status: WireStatusKind,
    reason: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(untagged)]
enum DrvcsWirePayload {
    KilnProof(KilnWireProof),
    DrvcsCoreProof(DrvcsCoreWireProof),
    Status(StatusWireEnvelope),
}

/// Strictly parse stdout JSON emitted by `mantle-drvcs prove` (either direct
/// `mantle_drvcs_core::CommutativityProof` JSON or `--kiln-json`
/// `KilnRecordProofRequest` JSON) and bind the witness to `request`.
///
/// # Errors
/// Returns [`CommutativityProverError::InvalidOutput`] for non-UTF-8 or schema
/// violations, or [`CommutativityProverError::ProofMismatch`] when the proof
/// does not match `request`'s PR pair, base ref, base tree, derivations, or
/// domain-separated `proof_blake3` digest.
pub fn parse_drvcs_kiln_json_output(
    stdout: &[u8],
    request: &CommutativityProbeRequest,
) -> Result<CommutativityProbeOutcome, CommutativityProverError> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| {
            CommutativityProverError::InvalidOutput("stdout is not valid UTF-8".to_owned())
        })?
        .trim();
    if text.is_empty() {
        return Err(CommutativityProverError::InvalidOutput(
            "prover produced empty stdout".to_owned(),
        ));
    }
    let payload: DrvcsWirePayload = serde_json::from_str(text).map_err(|error| {
        CommutativityProverError::InvalidOutput(format!(
            "prover stdout does not match mantle-drvcs JSON schema: {error}"
        ))
    })?;

    match payload {
        DrvcsWirePayload::KilnProof(wire) => parse_kiln_wire_proof(wire, request),
        DrvcsWirePayload::DrvcsCoreProof(wire) => parse_drvcs_core_wire_proof(wire, request),
        DrvcsWirePayload::Status(envelope) => {
            let reason = sanitize_reason(&envelope.reason);
            if reason.is_empty() {
                return Err(CommutativityProverError::InvalidOutput(
                    "status envelope requires a non-empty reason".to_owned(),
                ));
            }
            match envelope.status {
                WireStatusKind::NonCommuting => {
                    Ok(CommutativityProbeOutcome::NonCommuting { reason })
                }
                WireStatusKind::Inconclusive => {
                    Ok(CommutativityProbeOutcome::Inconclusive { reason })
                }
            }
        }
    }
}

fn parse_kiln_wire_proof(
    wire: KilnWireProof,
    request: &CommutativityProbeRequest,
) -> Result<CommutativityProbeOutcome, CommutativityProverError> {
    if let Some(ref actor) = wire.actor
        && (actor.trim().is_empty() || actor.chars().any(char::is_control))
    {
        return Err(CommutativityProverError::InvalidOutput(
            "proof actor field must be non-empty without control characters".to_owned(),
        ));
    }
    let proof = kiln_review_core::merge_train::CommutativityProof {
        pr_a: wire.pr_a,
        pr_b: wire.pr_b,
        base_sha: wire.base_sha,
        base_tree_blake3: wire.base_tree_blake3,
        ab_tree_blake3: wire.ab_tree_blake3,
        ba_tree_blake3: wire.ba_tree_blake3,
        proof_blake3: wire.proof_blake3,
        disjoint_paths: wire.disjoint_paths,
    };
    proof.validate().map_err(|error| {
        CommutativityProverError::InvalidOutput(format!("invalid commutativity proof: {error}"))
    })?;
    verify_proof_matches_request(&proof, request)?;
    if proof.ab_tree_blake3 == proof.ba_tree_blake3 {
        Ok(CommutativityProbeOutcome::Commutes(proof))
    } else {
        Ok(CommutativityProbeOutcome::NonCommuting {
            reason: sanitize_reason(&format!(
                "application orders diverged: ab={} ba={}",
                proof.ab_tree_blake3, proof.ba_tree_blake3
            )),
        })
    }
}

fn parse_drvcs_core_wire_proof(
    wire: DrvcsCoreWireProof,
    request: &CommutativityProbeRequest,
) -> Result<CommutativityProbeOutcome, CommutativityProverError> {
    if wire.base_tree_blake3 != request.left.parent_tree_blake3
        || wire.base_tree_blake3 != request.right.parent_tree_blake3
    {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof base_tree_blake3 ({}) does not match request parent_tree_blake3 ({})",
            wire.base_tree_blake3, request.left.parent_tree_blake3
        )));
    }
    if wire.derivation_a_blake3 != request.left.derivation_blake3
        || wire.derivation_b_blake3 != request.right.derivation_blake3
    {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof derivation digests ({}, {}) do not match requested ({}, {})",
            wire.derivation_a_blake3,
            wire.derivation_b_blake3,
            request.left.derivation_blake3,
            request.right.derivation_blake3
        )));
    }

    let expected_proof_digest = compute_drvcs_core_proof_digest(&wire)?;
    if wire.proof_blake3 != expected_proof_digest {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof_blake3 verification failed: observed {} != expected {expected_proof_digest}",
            wire.proof_blake3
        )));
    }

    match wire.verdict {
        DrvcsCoreWireVerdict::Commutative {
            merged_tree_blake3,
            disjoint_paths,
        } => {
            let (Some(ab), Some(ba)) = (wire.ab_tree_blake3, wire.ba_tree_blake3) else {
                return Err(CommutativityProverError::InvalidOutput(
                    "commutative verdict requires both ab_tree_blake3 and ba_tree_blake3"
                        .to_owned(),
                ));
            };
            if ab != merged_tree_blake3 || ba != merged_tree_blake3 {
                return Err(CommutativityProverError::InvalidOutput(
                    "commutative verdict disagrees with ab_tree_blake3/ba_tree_blake3".to_owned(),
                ));
            }
            let proof = kiln_review_core::merge_train::CommutativityProof {
                pr_a: request.left_pr,
                pr_b: request.right_pr,
                base_sha: request.base_ref.clone(),
                base_tree_blake3: wire.base_tree_blake3,
                ab_tree_blake3: ab,
                ba_tree_blake3: ba,
                proof_blake3: wire.proof_blake3,
                disjoint_paths,
            };
            proof.validate().map_err(|error| {
                CommutativityProverError::InvalidOutput(format!(
                    "invalid commutativity proof: {error}"
                ))
            })?;
            verify_proof_matches_request(&proof, request)?;
            Ok(CommutativityProbeOutcome::Commutes(proof))
        }
        DrvcsCoreWireVerdict::NonCommutative {
            ab_tree_blake3,
            ba_tree_blake3,
            diverging_paths,
        } => {
            let paths = if diverging_paths.is_empty() {
                "unspecified paths".to_owned()
            } else {
                diverging_paths
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Ok(CommutativityProbeOutcome::NonCommuting {
                reason: sanitize_reason(&format!(
                    "non-commutative on {paths} (ab={ab_tree_blake3}, ba={ba_tree_blake3})"
                )),
            })
        }
        DrvcsCoreWireVerdict::Conflict {
            order_ab_error,
            order_ba_error,
        } => Ok(CommutativityProbeOutcome::NonCommuting {
            reason: sanitize_reason(&format!(
                "replay conflict (ab={:?}, ba={:?})",
                order_ab_error.as_deref().unwrap_or("ok"),
                order_ba_error.as_deref().unwrap_or("ok")
            )),
        }),
    }
}

fn verify_proof_matches_request(
    proof: &kiln_review_core::merge_train::CommutativityProof,
    request: &CommutativityProbeRequest,
) -> Result<(), CommutativityProverError> {
    if !proof.matches_pair(request.left_pr, request.right_pr) {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof pair ({}, {}) does not match request ({}, {})",
            proof.pr_a, proof.pr_b, request.left_pr, request.right_pr
        )));
    }
    if proof.base_sha != request.base_ref {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof base_sha ({}) does not match request ({})",
            proof.base_sha, request.base_ref
        )));
    }
    if proof.base_tree_blake3 != request.left.parent_tree_blake3
        || proof.base_tree_blake3 != request.right.parent_tree_blake3
    {
        return Err(CommutativityProverError::ProofMismatch(format!(
            "proof base_tree_blake3 ({}) does not match derivation parent_tree_blake3 ({})",
            proof.base_tree_blake3, request.left.parent_tree_blake3
        )));
    }
    Ok(())
}

/// Sanitize a diagnostic reason string, replacing control characters with spaces
/// and bounding the result to at most [`MAX_PROVER_REASON_BYTES`] UTF-8 bytes.
fn sanitize_reason(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if out.len().saturating_add(mapped.len_utf8()) > MAX_PROVER_REASON_BYTES {
            break;
        }
        out.push(mapped);
    }
    out.trim().to_owned()
}

/// Deterministic in-memory test double for [`CommutativityProverPort`].
///
/// Maps canonical PR pairs `(min(pr_a, pr_b), max(pr_a, pr_b))` to scripted
/// results, falling back to a default response, while recording every received
/// [`CommutativityProbeRequest`] for assertions.
#[derive(Debug)]
pub struct FakeCommutativityProver {
    scripted: std::sync::Mutex<
        BTreeMap<(u64, u64), Result<CommutativityProbeOutcome, CommutativityProverError>>,
    >,
    default_response: Result<CommutativityProbeOutcome, CommutativityProverError>,
    recorded_requests: std::sync::Mutex<Vec<CommutativityProbeRequest>>,
}

impl FakeCommutativityProver {
    /// Construct a fake prover whose default outcome for unscripted pairs is `default_response`.
    #[must_use]
    pub fn new(
        default_response: Result<CommutativityProbeOutcome, CommutativityProverError>,
    ) -> Self {
        Self {
            scripted: std::sync::Mutex::new(BTreeMap::new()),
            default_response,
            recorded_requests: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Construct a fake prover that deterministically synthesizes valid commuting
    /// proofs for any scripted pair added via [`Self::with_commuting_pair`], and
    /// defaults to [`CommutativityProbeOutcome::Inconclusive`] for all other pairs.
    #[must_use]
    pub fn inconclusive_by_default() -> Self {
        Self::new(Ok(CommutativityProbeOutcome::Inconclusive {
            reason: "unscripted pair".to_owned(),
        }))
    }

    /// Script an explicit outcome or error for the unordered pair `{pr_a, pr_b}`.
    #[must_use]
    pub fn with_pair_result(
        self,
        pr_a: u64,
        pr_b: u64,
        result: Result<CommutativityProbeOutcome, CommutativityProverError>,
    ) -> Self {
        let pair = if pr_a <= pr_b {
            (pr_a, pr_b)
        } else {
            (pr_b, pr_a)
        };
        if let Ok(mut guard) = self.scripted.lock() {
            guard.insert(pair, result);
        }
        self
    }

    /// Script a valid deterministic [`kiln_review_core::merge_train::CommutativityProof`]
    /// for `{pr_a, pr_b}` on `base_sha` and `base_tree_blake3`.
    #[must_use]
    pub fn with_commuting_pair(
        self,
        pr_a: u64,
        pr_b: u64,
        base_sha: &str,
        base_tree_blake3: &str,
        disjoint_paths: bool,
    ) -> Self {
        let (lo, hi) = if pr_a <= pr_b {
            (pr_a, pr_b)
        } else {
            (pr_b, pr_a)
        };
        let merged = format!(
            "blake3:{}",
            blake3::hash(format!("merged:{base_sha}:{lo}:{hi}").as_bytes()).to_hex()
        );
        let proof_hash = format!(
            "blake3:{}",
            blake3::hash(format!("proof:{base_sha}:{lo}:{hi}:{merged}").as_bytes()).to_hex()
        );
        let proof = kiln_review_core::merge_train::CommutativityProof {
            pr_a: lo,
            pr_b: hi,
            base_sha: base_sha.to_owned(),
            base_tree_blake3: base_tree_blake3.to_owned(),
            ab_tree_blake3: merged.clone(),
            ba_tree_blake3: merged,
            proof_blake3: proof_hash,
            disjoint_paths,
        };
        self.with_pair_result(lo, hi, Ok(CommutativityProbeOutcome::Commutes(proof)))
    }

    /// Snapshot all probe requests received so far in invocation order.
    #[must_use]
    pub fn recorded_requests(&self) -> Vec<CommutativityProbeRequest> {
        self.recorded_requests
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Total number of probe invocations observed.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.recorded_requests
            .lock()
            .map(|guard| guard.len())
            .unwrap_or(0)
    }
}

impl CommutativityProverPort for FakeCommutativityProver {
    fn prove(
        &self,
        request: &CommutativityProbeRequest,
    ) -> Result<CommutativityProbeOutcome, CommutativityProverError> {
        validate_probe_request(request)?;
        if let Ok(mut guard) = self.recorded_requests.lock() {
            guard.push(request.clone());
        }
        let pair = request.canonical_pair();
        if let Ok(guard) = self.scripted.lock()
            && let Some(result) = guard.get(&pair)
        {
            return result.clone();
        }
        self.default_response.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(ch: char) -> String {
        format!("blake3:{}", ch.to_string().repeat(64))
    }

    fn hex_only(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn sample_request(repo_root: Option<PathBuf>) -> CommutativityProbeRequest {
        CommutativityProbeRequest {
            repo_root,
            base_ref: "1111111111111111111111111111111111111111".to_owned(),
            left_pr: 101,
            right_pr: 102,
            left_entry_id: "pr-101".to_owned(),
            right_entry_id: "pr-102".to_owned(),
            left: kiln_review_core::merge_train::TransformDerivationRef {
                derivation_blake3: digest('a'),
                parent_tree_blake3: digest('0'),
                output_tree_blake3: digest('1'),
                op_kind: "rename_symbol".to_owned(),
                early_cutoff_hit: false,
            },
            right: kiln_review_core::merge_train::TransformDerivationRef {
                derivation_blake3: digest('b'),
                parent_tree_blake3: digest('0'),
                output_tree_blake3: digest('2'),
                op_kind: "rename_symbol".to_owned(),
                early_cutoff_hit: true,
            },
        }
    }

    fn make_signed_core_proof_json(
        base_tree: &str,
        drv_a: &str,
        drv_b: &str,
        ab_tree: Option<String>,
        ba_tree: Option<String>,
        verdict: DrvcsCoreWireVerdict,
    ) -> Result<String, String> {
        let mut wire = DrvcsCoreWireProof {
            base_tree_blake3: base_tree.to_owned(),
            derivation_a_blake3: drv_a.to_owned(),
            derivation_b_blake3: drv_b.to_owned(),
            ab_tree_blake3: ab_tree.clone(),
            ba_tree_blake3: ba_tree.clone(),
            verdict: verdict.clone(),
            proof_blake3: String::new(),
        };
        let proof_blake3 = compute_drvcs_core_proof_digest(&wire).map_err(|e| e.to_string())?;
        wire.proof_blake3 = proof_blake3.clone();
        let value = serde_json::json!({
            "base_tree_blake3": base_tree,
            "derivation_a_blake3": drv_a,
            "derivation_b_blake3": drv_b,
            "ab_tree_blake3": ab_tree,
            "ba_tree_blake3": ba_tree,
            "verdict": verdict,
            "proof_blake3": proof_blake3,
        });
        serde_json::to_string(&value).map_err(|e| e.to_string())
    }

    fn find_nu() -> Result<PathBuf, String> {
        let path_var = std::env::var_os("PATH").ok_or_else(|| "PATH not set".to_owned())?;
        for dir in std::env::split_paths(&path_var) {
            if !dir.is_absolute() {
                continue;
            }
            let candidate = dir.join("nu");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err("nu not found on absolute PATH entries".to_owned())
    }

    fn write_nu_script(path: &Path, body: &str) -> Result<(), String> {
        std::fs::write(path, body).map_err(|err| err.to_string())
    }

    fn seed_derivation_files(derivations_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
        std::fs::create_dir_all(derivations_dir).map_err(|err| err.to_string())?;
        let drv_a = derivations_dir.join(format!("{}.json", hex_only('a')));
        let drv_b = derivations_dir.join(format!("{}.json", hex_only('b')));
        std::fs::write(&drv_a, "{}\n").map_err(|err| err.to_string())?;
        std::fs::write(&drv_b, "{}\n").map_err(|err| err.to_string())?;
        Ok((drv_a, drv_b))
    }

    #[test]
    fn parse_kiln_json_accepts_kiln_record_proof_request_with_actor() -> Result<(), String> {
        let req = sample_request(None);
        let commuting_json = serde_json::json!({
            "actor": "mantle-drvcs",
            "pr_a": 101,
            "pr_b": 102,
            "base_sha": req.base_ref,
            "base_tree_blake3": digest('0'),
            "ab_tree_blake3": digest('c'),
            "ba_tree_blake3": digest('c'),
            "proof_blake3": digest('f'),
            "disjoint_paths": false
        });
        let outcome = parse_drvcs_kiln_json_output(commuting_json.to_string().as_bytes(), &req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::Commutes(ref proof)
                if proof.pr_a == 101 && proof.pr_b == 102 && proof.is_commutative()
        ));

        let non_commuting_json = serde_json::json!({
            "actor": "mantle-drvcs",
            "pr_a": 101,
            "pr_b": 102,
            "base_sha": req.base_ref,
            "base_tree_blake3": digest('0'),
            "ab_tree_blake3": digest('c'),
            "ba_tree_blake3": digest('d'),
            "proof_blake3": digest('f'),
            "disjoint_paths": false
        });
        let outcome = parse_drvcs_kiln_json_output(non_commuting_json.to_string().as_bytes(), &req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::NonCommuting { .. }
        ));
        Ok(())
    }

    #[test]
    fn parse_drvcs_core_json_verifies_domain_proof_digest_and_rejects_tampering()
    -> Result<(), String> {
        let req = sample_request(None);
        let core_commuting = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('b'),
            Some(digest('c')),
            Some(digest('c')),
            DrvcsCoreWireVerdict::Commutative {
                merged_tree_blake3: digest('c'),
                disjoint_paths: false,
            },
        )?;
        let outcome = parse_drvcs_kiln_json_output(core_commuting.as_bytes(), &req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::Commutes(ref proof)
                if proof.pr_a == 101 && proof.pr_b == 102 && proof.ab_tree_blake3 == digest('c')
        ));

        let core_non_commuting = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('b'),
            Some(digest('c')),
            Some(digest('d')),
            DrvcsCoreWireVerdict::NonCommutative {
                ab_tree_blake3: digest('c'),
                ba_tree_blake3: digest('d'),
                diverging_paths: vec!["crates/a/src/lib.rs".to_owned()],
            },
        )?;
        let outcome = parse_drvcs_kiln_json_output(core_non_commuting.as_bytes(), &req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::NonCommuting { ref reason }
                if reason.contains("crates/a/src/lib.rs")
        ));

        let core_conflict = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('b'),
            None,
            None,
            DrvcsCoreWireVerdict::Conflict {
                order_ab_error: Some("symbol missing".to_owned()),
                order_ba_error: None,
            },
        )?;
        let outcome = parse_drvcs_kiln_json_output(core_conflict.as_bytes(), &req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::NonCommuting { ref reason }
                if reason.contains("symbol missing")
        ));

        // Tampered proof_blake3 must be rejected with ProofMismatch.
        let tampered_proof = serde_json::json!({
            "base_tree_blake3": digest('0'),
            "derivation_a_blake3": digest('a'),
            "derivation_b_blake3": digest('b'),
            "ab_tree_blake3": digest('c'),
            "ba_tree_blake3": digest('c'),
            "verdict": {
                "verdict": "commutative",
                "merged_tree_blake3": digest('c'),
                "disjoint_paths": false
            },
            "proof_blake3": digest('e')
        });
        let err = parse_drvcs_kiln_json_output(tampered_proof.to_string().as_bytes(), &req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::ProofMismatch(_))
        ));

        // Wrong derivation digest order/value must be rejected with ProofMismatch.
        let wrong_drv = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('9'),
            Some(digest('c')),
            Some(digest('c')),
            DrvcsCoreWireVerdict::Commutative {
                merged_tree_blake3: digest('c'),
                disjoint_paths: false,
            },
        )?;
        let err = parse_drvcs_kiln_json_output(wrong_drv.as_bytes(), &req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::ProofMismatch(_))
        ));

        let unknown_field = serde_json::json!({
            "actor": "mantle-drvcs",
            "pr_a": 101,
            "pr_b": 102,
            "base_sha": req.base_ref,
            "base_tree_blake3": digest('0'),
            "ab_tree_blake3": digest('c'),
            "ba_tree_blake3": digest('c'),
            "proof_blake3": digest('f'),
            "disjoint_paths": false,
            "unexpected": true
        });
        let err = parse_drvcs_kiln_json_output(unknown_field.to_string().as_bytes(), &req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::InvalidOutput(_))
        ));
        Ok(())
    }

    #[test]
    fn sanitize_reason_bounds_by_utf8_bytes_not_char_count() {
        let multi_byte = "🔥".repeat(MAX_PROVER_REASON_BYTES);
        let sanitized = sanitize_reason(&multi_byte);
        assert!(
            sanitized.len() <= MAX_PROVER_REASON_BYTES,
            "expected UTF-8 byte len <= {}, got {}",
            MAX_PROVER_REASON_BYTES,
            sanitized.len()
        );
        assert!(!sanitized.is_empty());
    }

    #[test]
    fn subprocess_prover_rejects_unsafe_arguments_traversal_and_missing_derivations()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let nu = find_nu()?;
        let prover = SubprocessDrvcsProverPort::new(PathBuf::from("../mantle-drvcs"));
        let req = sample_request(Some(dir.path().to_path_buf()));
        assert!(matches!(
            prover.prove(&req),
            Err(CommutativityProverError::InvalidBinaryPath(_))
        ));

        let mut bad_req = sample_request(Some(dir.path().to_path_buf()));
        bad_req.base_ref = "--evil-flag".to_owned();
        let prover = SubprocessDrvcsProverPort::new(nu.clone());
        assert!(matches!(
            prover.prove(&bad_req),
            Err(CommutativityProverError::InvalidRequest(_))
        ));

        let mut nul_req = sample_request(Some(dir.path().to_path_buf()));
        nul_req.base_ref = "abc\0def".to_owned();
        assert!(matches!(
            prover.prove(&nul_req),
            Err(CommutativityProverError::InvalidRequest(_))
        ));

        // Missing local derivation JSON fails closed to Inconclusive without invoking subprocess.
        let empty_drvs = dir.path().join("empty-drvs");
        std::fs::create_dir_all(&empty_drvs).map_err(|err| err.to_string())?;
        let prover = SubprocessDrvcsProverPort::new(nu).with_derivations_dir(empty_drvs);
        assert!(matches!(
            prover.prove(&req),
            Ok(CommutativityProbeOutcome::Inconclusive { ref reason })
                if reason.contains("not materialized")
        ));
        Ok(())
    }

    #[test]
    fn subprocess_prover_end_to_end_matches_real_mantle_drvcs_cli_and_fails_closed()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let nu = find_nu()?;
        let repo_root = dir.path().join("repo");
        std::fs::create_dir_all(&repo_root).map_err(|err| err.to_string())?;
        let derivations_dir = dir.path().join("derivations");
        let (drv_a_path, drv_b_path) = seed_derivation_files(&derivations_dir)?;
        let req = sample_request(Some(repo_root.clone()));

        // 1. Direct `mantle-drvcs prove <DIR> <DRV_A_JSON> <DRV_B_JSON>` returning
        //    cryptographically signed `mantle_drvcs_core::CommutativityProof`.
        let argv_log = dir.path().join("argv-direct.json");
        let commuting_payload = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('b'),
            Some(digest('c')),
            Some(digest('c')),
            DrvcsCoreWireVerdict::Commutative {
                merged_tree_blake3: digest('c'),
                disjoint_paths: false,
            },
        )?;
        let payload_file = dir.path().join("commuting-out.json");
        std::fs::write(&payload_file, &commuting_payload).map_err(|err| err.to_string())?;
        let commuting_script = dir.path().join("drvcs-commuting.nu");
        write_nu_script(
            &commuting_script,
            &format!(
                r#"
def --wrapped main [...args] {{
    ($args | to json --raw) | save -f "{log}"
    open --raw "{out}" | print -n
}}
"#,
                log = argv_log.display(),
                out = payload_file.display(),
            ),
        )?;
        let prover = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_test_prefix_args([commuting_script]);
        let outcome = prover.prove(&req).map_err(|err| err.to_string())?;
        assert!(matches!(outcome, CommutativityProbeOutcome::Commutes(_)));

        let logged_argv: Vec<String> = serde_json::from_str(
            &std::fs::read_to_string(&argv_log).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        assert_eq!(
            logged_argv,
            vec![
                "prove".to_owned(),
                repo_root.display().to_string(),
                drv_a_path.display().to_string(),
                drv_b_path.display().to_string(),
            ]
        );

        // 2. `--kiln-json` mode passes exact `--actor`, `--base-sha`, `--pr-a`, `--pr-b` flags.
        let kiln_argv_log = dir.path().join("argv-kiln.json");
        let kiln_payload = serde_json::json!({
            "actor": "kiln-driver",
            "pr_a": 101,
            "pr_b": 102,
            "base_sha": req.base_ref,
            "base_tree_blake3": digest('0'),
            "ab_tree_blake3": digest('c'),
            "ba_tree_blake3": digest('c'),
            "proof_blake3": digest('f'),
            "disjoint_paths": false
        });
        let kiln_out_file = dir.path().join("kiln-out.json");
        std::fs::write(&kiln_out_file, kiln_payload.to_string()).map_err(|err| err.to_string())?;
        let kiln_script = dir.path().join("drvcs-kiln.nu");
        write_nu_script(
            &kiln_script,
            &format!(
                r#"
def --wrapped main [...args] {{
    ($args | to json --raw) | save -f "{log}"
    open --raw "{out}" | print -n
}}
"#,
                log = kiln_argv_log.display(),
                out = kiln_out_file.display(),
            ),
        )?;
        let kiln_prover = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_prove_mode(DrvcsProveMode::KilnJson {
                actor: "kiln-driver".to_owned(),
            })
            .with_test_prefix_args([kiln_script]);
        let outcome = kiln_prover.prove(&req).map_err(|err| err.to_string())?;
        assert!(matches!(outcome, CommutativityProbeOutcome::Commutes(_)));
        let logged_kiln_argv: Vec<String> = serde_json::from_str(
            &std::fs::read_to_string(&kiln_argv_log).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        assert_eq!(
            logged_kiln_argv,
            vec![
                "prove".to_owned(),
                repo_root.display().to_string(),
                drv_a_path.display().to_string(),
                drv_b_path.display().to_string(),
                "--kiln-json".to_owned(),
                "--actor".to_owned(),
                "kiln-driver".to_owned(),
                "--base-sha".to_owned(),
                req.base_ref.clone(),
                "--pr-a".to_owned(),
                "101".to_owned(),
                "--pr-b".to_owned(),
                "102".to_owned(),
            ]
        );

        // 3. Non-commuting JSON (signed core proof).
        let non_commuting_payload = make_signed_core_proof_json(
            &digest('0'),
            &digest('a'),
            &digest('b'),
            Some(digest('c')),
            Some(digest('d')),
            DrvcsCoreWireVerdict::NonCommutative {
                ab_tree_blake3: digest('c'),
                ba_tree_blake3: digest('d'),
                diverging_paths: vec!["src/lib.rs".to_owned()],
            },
        )?;
        let non_comm_file = dir.path().join("non-comm-out.json");
        std::fs::write(&non_comm_file, &non_commuting_payload).map_err(|err| err.to_string())?;
        let non_commuting_script = dir.path().join("drvcs-non-commuting.nu");
        write_nu_script(
            &non_commuting_script,
            &format!(
                "def --wrapped main [...args] {{ open --raw \"{}\" | print -n }}\n",
                non_comm_file.display()
            ),
        )?;
        let outcome = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_test_prefix_args([non_commuting_script])
            .prove(&req)
            .map_err(|err| err.to_string())?;
        assert!(matches!(
            outcome,
            CommutativityProbeOutcome::NonCommuting { .. }
        ));

        // 4. Malformed JSON fails closed.
        let malformed_script = dir.path().join("drvcs-malformed.nu");
        write_nu_script(
            &malformed_script,
            "def --wrapped main [...args] { print \"not valid json\" }\n",
        )?;
        let err = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_test_prefix_args([malformed_script])
            .prove(&req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::InvalidOutput(_))
        ));

        // 5. Oversized stdout fails closed.
        let oversized_script = dir.path().join("drvcs-oversized.nu");
        write_nu_script(
            &oversized_script,
            "def --wrapped main [...args] { print (\"x\" | fill -c 'a' -w 4096) }\n",
        )?;
        let err = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_max_output_bytes(MIN_PROVER_OUTPUT_BYTES)
            .with_test_prefix_args([oversized_script])
            .prove(&req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::OutputTooLarge { .. })
        ));

        // 6. Timeout fails closed.
        let slow_script = dir.path().join("drvcs-slow.nu");
        write_nu_script(
            &slow_script,
            "def --wrapped main [...args] { sleep 1sec; print \"{}\" }\n",
        )?;
        let err = SubprocessDrvcsProverPort::new(nu.clone())
            .with_derivations_dir(derivations_dir.clone())
            .with_timeout_ms(150)
            .with_test_prefix_args([slow_script])
            .prove(&req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::TimedOut { .. })
        ));

        // 7. Non-zero exit fails closed.
        let failing_script = dir.path().join("drvcs-exit1.nu");
        write_nu_script(
            &failing_script,
            "def --wrapped main [...args] { print --stderr \"boom\"; exit 1 }\n",
        )?;
        let err = SubprocessDrvcsProverPort::new(nu)
            .with_derivations_dir(derivations_dir.clone())
            .with_test_prefix_args([failing_script])
            .prove(&req);
        assert!(matches!(
            err,
            Err(CommutativityProverError::NonZeroExit {
                exit_code: Some(1),
                ..
            })
        ));

        // 8. Missing binary fails closed.
        let missing_bin = dir.path().join("does-not-exist-mantle-drvcs");
        let err = SubprocessDrvcsProverPort::new(missing_bin)
            .with_derivations_dir(derivations_dir)
            .prove(&req);
        assert!(matches!(err, Err(CommutativityProverError::SpawnFailed(_))));
        Ok(())
    }
}
