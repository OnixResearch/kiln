//! Active speculative bisecting merge-train driver connecting
//! [`kiln_ci_core::speculative_train`] and [`super::ledger::MergeTrainStore`]
//! over `jj` + `branchfs` workspaces.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Bounded poll iterations inside a single `step()` call to avoid infinite loops.
const MAX_SPECULATIVE_ADVANCES_PER_STEP: usize =
    kiln_ci_core::speculative_train::MAX_TRAIN_DEPTH * 4;
/// Default bounded subprocess timeout for `jj` / `branchfs` / gate commands (5 minutes).
const DEFAULT_SPECULATIVE_TIMEOUT_MS: u64 = 300_000;
/// Default bounded captured stdout/stderr bytes for speculative commands.
const DEFAULT_SPECULATIVE_MAX_OUTPUT_BYTES: u64 = 65_536;
/// Maximum tracked background gate threads inside [`SubprocessSpeculativePort`].
const MAX_IN_FLIGHT_SPECULATIVE_GATES: usize = kiln_ci_core::speculative_train::MAX_TRAIN_DEPTH + 4;
/// Maximum byte length accepted for a `jj` change ID or hex revision passed to subprocesses.
const MAX_SUBPROCESS_TOKEN_BYTES: usize = 128;
/// Schema identifier for durable per-stack speculative gate receipts on disk.
const STACK_GATE_RECEIPT_SCHEMA: &str = "kiln.speculative-gate-receipt.v1";
/// Maximum serialized byte size of a durable stack gate receipt file (256 KiB).
const MAX_GATE_RECEIPT_BYTES: u64 = 256 * 1024;
/// Maximum UTF-8 bytes of captured gate stdout/stderr retained inside a receipt.
const MAX_GATE_SUMMARY_BYTES: usize = 4_096;
/// Default maximum commutativity prover invocations performed in a single driver tick.
pub const DEFAULT_MAX_COMMUTATIVITY_PROBES_PER_TICK: usize = 8;
/// Hard ceiling for per-tick commutativity prover invocations.
pub const MAX_COMMUTATIVITY_PROBES_PER_TICK_CEILING: usize = 64;
/// Maximum cached negative `(base_sha, pair, drv_lo, drv_hi)` probe entries retained in memory.
const MAX_NEGATIVE_PROBE_CACHE: usize = 512;
/// Cooldown applied after a transient prover error so a failing head pair cannot starve later pairs.
const TRANSIENT_PROBE_ERROR_COOLDOWN_MS: u64 = 30_000;

/// Cache key identifying one unordered pair of derivations on a specific target base SHA.
type NegativeProbeCacheKey = (String, (u64, u64), String, String);
/// Process-wide sequence counter for unique temporary receipt filenames.
static RECEIPT_WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Result of polling a speculative CI gate launched for a `stack_identity`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpeculativeGateOutcome {
    /// Gate execution is still running.
    Pending,
    /// Speculative gate passed for this stack.
    Passed,
    /// Speculative gate failed at `gate_id`.
    Failed { gate_id: String },
}

/// Imperative port for materializing `branchfs` speculative stacks, running
/// speculative CI gates, landing confirmed `jj` prefixes, and aborting stale stacks.
pub trait SpeculativeTrainPort: Send + Sync + std::fmt::Debug {
    /// Materialize a `branchfs` workspace for the cumulative candidate stack.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation or workspace materialization fails.
    fn materialize_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        jj_changes: &[String],
        generation: u64,
    ) -> Result<(), String>;

    /// Trigger asynchronous or immediate speculative CI verification for `stack_identity`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if the gate cannot be started.
    fn launch_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        generation: u64,
    ) -> Result<(), String>;

    /// Poll the current execution state of the speculative gate for `stack_identity`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if gate status inspection fails.
    fn poll_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
    ) -> Result<SpeculativeGateOutcome, String>;

    /// Land the confirmed passing prefix `candidates` onto trunk in `jj` and
    /// return the resulting new trunk `base_revision`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if landing fails.
    fn land_jj_prefix(
        &self,
        stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        jj_changes: &[String],
    ) -> Result<kiln_types::ContentId, String>;

    /// Abort and tear down an invalidated `branchfs` speculative stack.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if teardown fails.
    fn abort_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        reason: kiln_ci_core::speculative_train::AbortReason,
    ) -> Result<(), String>;
}

/// Configured gate runner mode for [`SubprocessSpeculativePort`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GateMode {
    /// Primary typed gate execution via `lattice run --allow-local-effects <workflow_name> --output json`.
    LatticeWorkflow { workflow_name: String },
    /// Custom gate executable and fixed argument list.
    CustomArgv {
        binary: std::path::PathBuf,
        args: Vec<String>,
    },
}

/// Durable execution state stored in `<state_root>/<stack_identity>.json`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum StackGateState {
    /// Isolated workspace was materialized and sealed at `tested_rev`.
    Materialized { materialized_ms: u64 },
    /// Gate worker is executing in the isolated workspace.
    Running {
        pid: u32,
        worker_instance_id: String,
        started_ms: u64,
        tested_rev: String,
    },
    /// Gate passed on the exact sealed `tested_rev`.
    Passed {
        tested_rev: String,
        completed_ms: u64,
    },
    /// Gate failed or was interrupted before completion.
    Failed {
        tested_rev: String,
        reason: String,
        completed_ms: u64,
    },
}

/// Captured bounded output summary from a Lattice workflow or custom gate run.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRunReceipt {
    pub mode: String,
    pub gate_id: String,
    pub exit_code: Option<i32>,
    pub stdout_summary: String,
    pub stderr_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lattice_summary: Option<serde_json::Value>,
}

/// Durable per-stack receipt binding `(stack_identity, base_revision, tested_rev)`
/// and gate execution state across process restarts.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackGateReceipt {
    pub schema: String,
    pub stack_identity: kiln_types::ContentId,
    pub base_revision: kiln_types::ContentId,
    pub base_commit_id: String,
    pub candidates: Vec<kiln_types::CandidateId>,
    pub jj_changes: Vec<String>,
    pub generation: u64,
    pub tested_rev: String,
    pub workspace_dir: std::path::PathBuf,
    pub state: StackGateState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_output: Option<GateRunReceipt>,
}

/// Production [`SpeculativeTrainPort`] invoking `jj`, `branchfs`, and a typed
/// Lattice workflow or custom gate binary via `crate::exec::Child`
/// (`bounded-exec`, zero Python/POSIX).
#[derive(Debug)]
pub struct SubprocessSpeculativePort {
    jj_binary: std::path::PathBuf,
    branchfs_binary: std::path::PathBuf,
    lattice_binary: std::path::PathBuf,
    gate_mode: Option<GateMode>,
    repo_dir: std::path::PathBuf,
    state_root: std::path::PathBuf,
    target_bookmark: String,
    timeout_ms: u64,
    max_output_bytes: u64,
    max_in_flight_gates: usize,
    instance_id: String,
    active_workers: Arc<std::sync::Mutex<BTreeMap<kiln_types::ContentId, Arc<AtomicBool>>>>,
    receipt_io_lock: Arc<std::sync::Mutex<()>>,
}

impl SubprocessSpeculativePort {
    /// Construct a bounded subprocess speculative port for `repo_dir`.
    #[must_use]
    pub fn new(
        jj_binary: std::path::PathBuf,
        branchfs_binary: std::path::PathBuf,
        repo_dir: std::path::PathBuf,
        state_root: std::path::PathBuf,
    ) -> Self {
        Self {
            jj_binary,
            branchfs_binary,
            lattice_binary: std::path::PathBuf::from("lattice"),
            gate_mode: None,
            repo_dir,
            state_root,
            target_bookmark: kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned(),
            timeout_ms: DEFAULT_SPECULATIVE_TIMEOUT_MS,
            max_output_bytes: DEFAULT_SPECULATIVE_MAX_OUTPUT_BYTES,
            max_in_flight_gates: MAX_IN_FLIGHT_SPECULATIVE_GATES,
            instance_id: generate_port_instance_id(),
            active_workers: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            receipt_io_lock: Arc::new(std::sync::Mutex::new(())),
        }
    }

    /// Configure the primary typed gate execution mode.
    #[must_use]
    pub fn with_gate_mode(mut self, gate_mode: GateMode) -> Self {
        self.gate_mode = Some(gate_mode);
        self
    }

    /// Configure typed Lattice workflow execution (`lattice run --allow-local-effects <workflow>`).
    #[must_use]
    pub fn with_lattice_workflow(mut self, workflow_name: impl Into<String>) -> Self {
        self.gate_mode = Some(GateMode::LatticeWorkflow {
            workflow_name: workflow_name.into(),
        });
        self
    }

    /// Override the `lattice` executable path (defaults to `lattice`).
    #[must_use]
    pub fn with_lattice_binary(mut self, binary: std::path::PathBuf) -> Self {
        self.lattice_binary = binary;
        self
    }

    /// Configure a custom speculative CI gate binary and fixed arguments.
    #[must_use]
    pub fn with_gate_command(mut self, binary: std::path::PathBuf, args: Vec<String>) -> Self {
        self.gate_mode = Some(GateMode::CustomArgv { binary, args });
        self
    }

    /// Override the `jj` target bookmark (defaults to `dev`).
    #[must_use]
    pub fn with_target_bookmark(mut self, bookmark: impl Into<String>) -> Self {
        self.target_bookmark = bookmark.into();
        self
    }

    /// Override the bounded in-flight speculative gate worker limit (clamped to `1..=MAX_IN_FLIGHT_SPECULATIVE_GATES`).
    #[must_use]
    pub fn with_max_in_flight_gates(mut self, max_in_flight: usize) -> Self {
        self.max_in_flight_gates = max_in_flight.clamp(1, MAX_IN_FLIGHT_SPECULATIVE_GATES);
        self
    }

    /// Path to the durable per-stack receipt file `<state_root>/<stack_identity>.json`.
    #[must_use]
    pub fn receipt_path(&self, stack_identity: &kiln_types::ContentId) -> std::path::PathBuf {
        self.state_root
            .join(format!("{}.json", stack_identity.as_str()))
    }

    /// Load the durable [`StackGateReceipt`] for `stack_identity`, if present.
    ///
    /// # Errors
    /// Returns a diagnostic if the receipt path is a symlink, unreadable, or corrupt.
    pub fn load_gate_receipt(
        &self,
        stack_identity: &kiln_types::ContentId,
    ) -> Result<Option<StackGateReceipt>, String> {
        let _io_guard = self
            .receipt_io_lock
            .lock()
            .map_err(|_| "speculative receipt IO lock poisoned".to_owned())?;
        load_receipt_if_present(&self.receipt_path(stack_identity))
    }

    fn stack_path(
        &self,
        subdir: &str,
        suffix: &str,
        stack_identity: &kiln_types::ContentId,
    ) -> std::path::PathBuf {
        let short: String = stack_identity.as_str().chars().take(12).collect();
        self.state_root
            .join(subdir)
            .join(format!("mt-{short}{suffix}"))
    }

    fn query_jj_single_commit(
        &self,
        work_dir: &std::path::Path,
        revset: &str,
    ) -> Result<String, String> {
        let out = with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            work_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args(["log", "-r", revset, "--no-graph", "-T", "commit_id"])
        .run()?
        .require_success()?
        .stdout_text()?;
        if out.is_empty() || out.lines().count() != 1 {
            return Err(format!(
                "speculative_jj_ambiguous_revision: revset '{revset}' resolved to '{out}'"
            ));
        }
        Ok(out)
    }

    fn query_jj_parents_conflict(&self, work_dir: &std::path::Path) -> Result<bool, String> {
        let out = with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            work_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args(["log", "-r", "parents(@)", "--no-graph", "-T", "conflict"])
        .run()?
        .require_success()?
        .stdout_text()?;
        match out.as_str() {
            "false" => Ok(false),
            "true" => Ok(true),
            other => Err(format!(
                "speculative_jj_invalid_conflict_flag: unexpected conflict status '{other}'"
            )),
        }
    }

    fn best_effort_unmount(&self, socket: &std::path::Path) {
        if !socket.exists() {
            return;
        }
        if let Err(error) = with_runtime_path(crate::exec::Child::new(
            &self.branchfs_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .arg("unmount")
        .arg("--socket")
        .arg(socket)
        .run()
        .and_then(crate::exec::Finished::require_success)
        {
            crate::log::warn(
                "merge_train.branchfs_cleanup_unmount_failed",
                serde_json::json!({
                    "socket": socket.display().to_string(),
                    "error": error,
                }),
            );
        }
    }

    fn verify_live_base_bookmark(
        &self,
        work_dir: &std::path::Path,
        expected_base_revision: &kiln_types::ContentId,
        expected_base_commit: Option<&str>,
    ) -> Result<String, String> {
        let live_base_commit = self.query_jj_single_commit(work_dir, &self.target_bookmark)?;
        validate_safe_token("live_base_commit", &live_base_commit)?;
        let observed_base_id = content_id_from_ref(&live_base_commit)?;
        if observed_base_id != *expected_base_revision
            || expected_base_commit.is_some_and(|expected| expected != live_base_commit)
        {
            return Err(format!(
                "speculative_land_base_drifted: target bookmark '{}' resolves to {} ({}) != expected {}",
                self.target_bookmark,
                live_base_commit,
                observed_base_id.as_str(),
                expected_base_revision.as_str()
            ));
        }
        Ok(live_base_commit)
    }

    fn import_tested_rev_from_workspace(
        &self,
        stack_identity: &kiln_types::ContentId,
        workspace_dir: &std::path::Path,
        tested_rev: &str,
    ) -> Result<(), String> {
        if !workspace_dir.is_dir() {
            return Err(format!(
                "speculative_land_missing_workspace: cannot import {} because {} is absent",
                tested_rev,
                workspace_dir.display()
            ));
        }
        let short: String = stack_identity.as_str().chars().take(12).collect();
        let tmp_bookmark = format!("kiln-land-{short}");
        let tmp_remote = format!("kiln-mount-{short}");
        with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            workspace_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args(["bookmark", "set", &tmp_bookmark, "-r", tested_rev])
        .run()?
        .require_success()?;

        let git_source = if workspace_dir.join(".git").exists() {
            workspace_dir.to_path_buf()
        } else {
            workspace_dir
                .join(".jj")
                .join("repo")
                .join("store")
                .join("git")
        };

        let add_res = with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .arg("git")
        .arg("remote")
        .arg("add")
        .arg(&tmp_remote)
        .arg(&git_source)
        .run()?
        .require_success();
        if let Err(error) = add_res {
            return Err(format!(
                "speculative_land_import_failed: cannot attach workspace remote: {error}"
            ));
        }

        let fetch_res = with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args([
            "git",
            "fetch",
            "--remote",
            &tmp_remote,
            "--branch",
            &tmp_bookmark,
        ])
        .run()
        .and_then(crate::exec::Finished::require_success);

        let _ = with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args(["git", "remote", "remove", &tmp_remote])
        .run();

        fetch_res.map(|_| ()).map_err(|error| {
            format!("speculative_land_import_failed: cannot fetch {tested_rev}: {error}")
        })
    }
}

fn with_runtime_path(mut child: crate::exec::Child) -> crate::exec::Child {
    if let Some(path_env) = crate::runtime::env_var_os("PATH") {
        child = child.env("PATH", path_env);
    }
    child
}

fn generate_port_instance_id() -> String {
    let mut entropy = [0_u8; 16];
    match crate::runtime::fill_random(&mut entropy) {
        Ok(()) => format!(
            "port-{}-{}",
            std::process::id(),
            blake3::hash(&entropy).to_hex()
        ),
        Err(_) => format!(
            "port-{}-{}",
            std::process::id(),
            crate::runtime::now_monotonic_ms()
        ),
    }
}

fn validate_safe_token(field: &str, value: &str) -> Result<(), String> {
    crate::base::require_safe_cli_token(value, MAX_SUBPROCESS_TOKEN_BYTES, || {
        format!("speculative_port_invalid_{field}: unsafe token")
    })
}

fn truncate_utf8_summary(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.trim()
        .chars()
        .take(MAX_GATE_SUMMARY_BYTES)
        .collect::<String>()
}

pub(super) fn persist_receipt_atomic(
    path: &std::path::Path,
    receipt: &StackGateReceipt,
) -> Result<(), String> {
    use std::io::Write;
    let encoded = serde_json::to_vec_pretty(receipt)
        .map_err(|error| format!("failed to serialize speculative gate receipt: {error}"))?;
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => std::path::Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create speculative gate receipt directory {}: {error}",
            parent.display()
        )
    })?;
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid speculative gate receipt path {}", path.display()))?;
    let seq = RECEIPT_WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|error| {
            format!(
                "cannot create speculative gate temp receipt {}: {error}",
                temp_path.display()
            )
        })?;
    let write_res = (|| -> Result<(), String> {
        file.write_all(&encoded)
            .map_err(|error| format!("cannot write speculative gate temp receipt: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("cannot sync speculative gate temp receipt: {error}"))?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_res {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "cannot rename speculative gate temp receipt {}: {error}",
            path.display()
        ));
    }
    Ok(())
}

fn load_receipt_if_present(path: &std::path::Path) -> Result<Option<StackGateReceipt>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "speculative gate receipt path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "cannot inspect speculative gate receipt {}: {error}",
                path.display()
            ));
        }
    }
    let bytes = crate::config::read_bounded(path, MAX_GATE_RECEIPT_BYTES)?;
    let receipt: StackGateReceipt = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "speculative gate receipt {} is malformed: {error}",
            path.display()
        )
    })?;
    if receipt.schema != STACK_GATE_RECEIPT_SCHEMA {
        return Err(format!(
            "speculative gate receipt {} has unexpected schema '{}'",
            path.display(),
            receipt.schema
        ));
    }
    Ok(Some(receipt))
}

/// RAII cleanup guard ensuring a newly-mounted `branchfs` FUSE stack is
/// deterministically unmounted if any subsequent `jj` operation or receipt
/// write fails before materialization completes.
struct BranchFsMountGuard<'a> {
    port: &'a SubprocessSpeculativePort,
    socket: std::path::PathBuf,
    armed: bool,
}

impl<'a> BranchFsMountGuard<'a> {
    fn new(port: &'a SubprocessSpeculativePort, socket: std::path::PathBuf) -> Self {
        Self {
            port,
            socket,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for BranchFsMountGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.port.best_effort_unmount(&self.socket);
        }
    }
}

fn run_child_with_cancellation(
    child: crate::exec::Child,
    cancel_flag: &AtomicBool,
) -> Result<crate::exec::Finished, String> {
    let name = child.program.file_name().map_or_else(
        || "child".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    if cancel_flag.load(Ordering::Acquire) {
        return Err(format!("{name} was cancelled"));
    }
    let max_output_bytes = child
        .max_output_bytes
        .and_then(|limit| usize::try_from(limit).ok())
        .ok_or_else(|| format!("{name}: output bound exceeds host address space"))?;
    let policy = bounded_exec::OutcomePolicy::new(vec![0], true, true)
        .map_err(|_| format!("{name}: execution policy is invalid"))?;
    let stdin_max_bytes = child
        .input
        .as_ref()
        .map_or(crate::exec::STDIN_MAX_BYTES, |bytes| {
            bytes.len().saturating_add(1)
        });
    let input = child
        .input
        .map_or(bounded_exec::Input::Null, bounded_exec::Input::Bytes);
    let request = bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: child.program,
            args: child.args,
            current_dir: child.current_dir,
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment: child.environment,
            input,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms: child.timeout_ms,
            stdin_max_bytes,
            stdout_max_bytes: max_output_bytes,
            stderr_max_bytes: max_output_bytes,
            poll_interval_ms: crate::exec::POLL_INTERVAL_MS,
            teardown_timeout_ms: crate::exec::TEARDOWN_TIMEOUT_MS,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: policy,
    };
    let output = bounded_exec::run_with_cancellation(request, cancel_flag)
        .map_err(|error| format!("{name} could not run: {error}"))?;
    match (output.completion, output.disposition) {
        (bounded_exec::Completion::TimedOut, _) | (_, bounded_exec::Disposition::TimedOut) => {
            Err(format!("{name} timed out"))
        }
        (bounded_exec::Completion::Cancelled, _) | (_, bounded_exec::Disposition::Cancelled) => {
            Err(format!("{name} was cancelled"))
        }
        (_, bounded_exec::Disposition::OutputLimitExceeded(_)) => {
            Err(format!("{name} output exceeds its bound"))
        }
        (
            bounded_exec::Completion::Exited,
            bounded_exec::Disposition::Succeeded | bounded_exec::Disposition::ExitFailed,
        ) => Ok(crate::exec::Finished {
            program: name,
            exit_code: output.exit_code,
            stdout: output.stdout.bytes,
            stderr: output.stderr.bytes,
        }),
    }
}

fn evaluate_gate_execution(
    gate_mode: &GateMode,
    lattice_binary: &std::path::Path,
    work_dir: &std::path::Path,
    stack_identity: &kiln_types::ContentId,
    tested_rev: &str,
    limits: (u64, u64),
    cancel_flag: &AtomicBool,
) -> (bool, String, GateRunReceipt) {
    let (timeout_ms, max_output_bytes) = limits;
    let (mode_label, gate_id, mut child) = match gate_mode {
        GateMode::LatticeWorkflow { workflow_name } => (
            "lattice_workflow".to_owned(),
            format!("lattice:{workflow_name}"),
            crate::exec::Child::new(lattice_binary, work_dir, timeout_ms, max_output_bytes).args([
                "run",
                "--allow-local-effects",
                workflow_name.as_str(),
                "--output",
                "json",
            ]),
        ),
        GateMode::CustomArgv { binary, args } => (
            "custom_argv".to_owned(),
            binary.file_name().map_or_else(
                || "gate".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            crate::exec::Child::new(binary, work_dir, timeout_ms, max_output_bytes).args(args),
        ),
    };
    child = with_runtime_path(child)
        .env("KILN_STACK_IDENTITY", stack_identity.as_str())
        .env("KILN_TESTED_REV", tested_rev)
        .env("CARGO_INCREMENTAL", "0");

    match run_child_with_cancellation(child, cancel_flag) {
        Ok(finished) => {
            let stdout_summary = truncate_utf8_summary(&finished.stdout);
            let stderr_summary = crate::exec::detail(&finished.stderr);
            let (lattice_summary, lattice_terminal_pass, lattice_reject_reason) = if mode_label
                == "lattice_workflow"
            {
                match serde_json::from_slice::<serde_json::Value>(&finished.stdout) {
                    Ok(summary) => {
                        let status_opt = summary
                            .get("status")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_ascii_lowercase);
                        let failures_zero = summary
                            .get("failures")
                            .and_then(serde_json::Value::as_u64)
                            .is_none_or(|count| count == 0);
                        let lifecycle_ok = summary
                            .get("lifecycle")
                            .and_then(serde_json::Value::as_object)
                            .is_some_and(|lc| {
                                lc.get("terminal").and_then(serde_json::Value::as_bool)
                                    == Some(true)
                                    && lc.get("failures").and_then(serde_json::Value::as_u64)
                                        == Some(0)
                            });
                        let status_terminal_pass =
                            matches!(status_opt.as_deref(), Some("succeeded" | "passed" | "ok"))
                                && failures_zero;
                        if status_terminal_pass || lifecycle_ok {
                            (Some(summary), true, None)
                        } else {
                            (
                                Some(summary),
                                false,
                                Some(format!(
                                    "{gate_id}: lattice JSON lacks terminal success (status={status_opt:?}, failures_zero={failures_zero})"
                                )),
                            )
                        }
                    }
                    Err(err) => (
                        None,
                        false,
                        Some(format!(
                            "{gate_id}: missing or malformed lattice JSON stdout ({err})"
                        )),
                    ),
                }
            } else {
                (None, true, None)
            };
            let passed = finished.succeeded() && lattice_terminal_pass;
            let reason = if passed {
                String::new()
            } else if let Some(reject) = lattice_reject_reason {
                reject
            } else if stderr_summary.is_empty() {
                gate_id.clone()
            } else {
                format!("{gate_id}: {stderr_summary}")
            };
            let run_receipt = GateRunReceipt {
                mode: mode_label,
                gate_id,
                exit_code: finished.exit_code,
                stdout_summary,
                stderr_summary,
                lattice_summary,
            };
            (passed, reason, run_receipt)
        }
        Err(exec_err) => {
            let run_receipt = GateRunReceipt {
                mode: mode_label,
                gate_id,
                exit_code: None,
                stdout_summary: String::new(),
                stderr_summary: exec_err.clone(),
                lattice_summary: None,
            };
            (false, exec_err, run_receipt)
        }
    }
}

impl SpeculativeTrainPort for SubprocessSpeculativePort {
    fn materialize_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        jj_changes: &[String],
        generation: u64,
    ) -> Result<(), String> {
        validate_safe_token("target_bookmark", &self.target_bookmark)?;
        validate_safe_token("base_revision", base_revision.as_str())?;
        for change_id in jj_changes {
            validate_safe_token("jj_change_id", change_id)?;
        }
        if !self.repo_dir.is_dir() {
            return Err(format!(
                "speculative_repo_missing: repository directory {} does not exist",
                self.repo_dir.display()
            ));
        }

        let mountpoint = self.stack_path("mounts", "", stack_identity);
        let socket = self.stack_path("sockets", ".sock", stack_identity);
        let storage = self.state_root.join("storage");
        let cache_root = self.state_root.join("cache");
        let short: String = stack_identity.as_str().chars().take(12).collect();
        let branch_name = format!("mt-{short}-g{generation}");

        let mount_child = with_runtime_path(crate::exec::Child::new(
            &self.branchfs_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .arg("mount")
        .arg("--base")
        .arg(&self.repo_dir)
        .arg("--storage")
        .arg(&storage)
        .arg("--mountpoint")
        .arg(&mountpoint)
        .arg("--socket")
        .arg(&socket)
        .arg("--branch")
        .arg(&branch_name)
        .arg("--cache-root")
        .arg(&cache_root)
        .env("KILN_STACK_IDENTITY", stack_identity.as_str());
        mount_child.run()?.require_success()?;

        let mut mount_guard = BranchFsMountGuard::new(self, socket);

        if !mountpoint.is_dir() {
            return Err(format!(
                "speculative_workspace_missing: isolated mountpoint {} was not materialized (refusing repo_dir fallback)",
                mountpoint.display()
            ));
        }

        let base_commit_id = self.verify_live_base_bookmark(&mountpoint, base_revision, None)?;

        // Checkout `base_commit_id` in the isolated workspace and apply each ordered
        // candidate revision cumulatively onto it.
        with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            &mountpoint,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args(["new", &base_commit_id])
        .run()?
        .require_success()?;

        let tested_rev = if jj_changes.is_empty() {
            base_commit_id.clone()
        } else {
            for change_id in jj_changes {
                with_runtime_path(crate::exec::Child::new(
                    &self.jj_binary,
                    &mountpoint,
                    self.timeout_ms,
                    self.max_output_bytes,
                ))
                .args(["duplicate", change_id, "--insert-before", "@"])
                .run()?
                .require_success()?;
            }
            if self.query_jj_parents_conflict(&mountpoint)? {
                return Err(format!(
                    "speculative_stack_conflict: candidate stack conflicted when applied onto {base_commit_id}"
                ));
            }
            let tip_commit = self.query_jj_single_commit(&mountpoint, "parents(@)")?;
            validate_safe_token("tested_rev", &tip_commit)?;
            tip_commit
        };

        let receipt = StackGateReceipt {
            schema: STACK_GATE_RECEIPT_SCHEMA.to_owned(),
            stack_identity: stack_identity.clone(),
            base_revision: base_revision.clone(),
            base_commit_id,
            candidates: candidates.to_vec(),
            jj_changes: jj_changes.to_vec(),
            generation,
            tested_rev,
            workspace_dir: mountpoint,
            state: StackGateState::Materialized {
                materialized_ms: crate::runtime::now_epoch_ms(),
            },
            gate_output: None,
        };
        let _io_guard = self
            .receipt_io_lock
            .lock()
            .map_err(|_| "speculative receipt IO lock poisoned".to_owned())?;
        persist_receipt_atomic(&self.receipt_path(stack_identity), &receipt)?;
        mount_guard.disarm();
        Ok(())
    }

    fn launch_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        generation: u64,
    ) -> Result<(), String> {
        let Some(gate_mode) = self.gate_mode.clone() else {
            return Err(
                "speculative_gate_unconfigured: no lattice workflow or gate command configured"
                    .to_owned(),
            );
        };
        if let GateMode::LatticeWorkflow { ref workflow_name } = gate_mode {
            validate_safe_token("workflow_name", workflow_name)?;
        }

        let receipt_path = self.receipt_path(stack_identity);
        let expected_mountpoint = self.stack_path("mounts", "", stack_identity);
        let (work_dir, tested_rev, cancel_flag) = {
            let _io_guard = self
                .receipt_io_lock
                .lock()
                .map_err(|_| "speculative receipt IO lock poisoned".to_owned())?;
            let mut receipt = load_receipt_if_present(&receipt_path)?.ok_or_else(|| {
                format!(
                    "speculative_gate_missing_receipt: stack {} must be materialized before launch",
                    stack_identity.as_str()
                )
            })?;
            if receipt.stack_identity != *stack_identity
                || receipt.candidates != candidates
                || receipt.generation != generation
            {
                return Err(format!(
                    "speculative_gate_receipt_mismatch: durable receipt does not match stack {} generation {generation}",
                    stack_identity.as_str()
                ));
            }
            if receipt.workspace_dir != expected_mountpoint || !receipt.workspace_dir.is_dir() {
                return Err(format!(
                    "speculative_workspace_missing: isolated workspace {} is absent (refusing repo_dir fallback)",
                    receipt.workspace_dir.display()
                ));
            }

            let mut workers = self
                .active_workers
                .lock()
                .map_err(|_| "speculative gate active workers lock poisoned".to_owned())?;
            if workers.contains_key(stack_identity) {
                return Err(format!(
                    "speculative_gate_already_running: stack {} already has an active gate worker",
                    stack_identity.as_str()
                ));
            }
            if workers.len() >= self.max_in_flight_gates {
                return Err(format!(
                    "speculative_gate_capacity_exhausted: {}/{} active speculative gate workers in flight",
                    workers.len(),
                    self.max_in_flight_gates
                ));
            }

            let tested_rev = receipt.tested_rev.clone();
            receipt.state = StackGateState::Running {
                pid: std::process::id(),
                worker_instance_id: self.instance_id.clone(),
                started_ms: crate::runtime::now_epoch_ms(),
                tested_rev: tested_rev.clone(),
            };
            receipt.gate_output = None;
            persist_receipt_atomic(&receipt_path, &receipt)?;
            let cancel_flag = Arc::new(AtomicBool::new(false));
            workers.insert(stack_identity.clone(), Arc::clone(&cancel_flag));
            (receipt.workspace_dir, tested_rev, cancel_flag)
        };

        let lattice_binary = self.lattice_binary.clone();
        let timeout_ms = self.timeout_ms;
        let max_output_bytes = self.max_output_bytes;
        let active_workers = Arc::clone(&self.active_workers);
        let receipt_io_lock = Arc::clone(&self.receipt_io_lock);
        let id_owned = stack_identity.clone();
        let instance_id = self.instance_id.clone();

        let spawn_res = std::thread::Builder::new()
            .name(format!(
                "kiln-spec-gate-{}",
                id_owned.as_str().chars().take(8).collect::<String>()
            ))
            .spawn(move || {
                let (passed, reason, run_receipt) = evaluate_gate_execution(
                    &gate_mode,
                    &lattice_binary,
                    &work_dir,
                    &id_owned,
                    &tested_rev,
                    (timeout_ms, max_output_bytes),
                    &cancel_flag,
                );
                let completed_ms = crate::runtime::now_epoch_ms();
                if let Ok(_io_guard) = receipt_io_lock.lock()
                    && let Ok(Some(mut current)) = load_receipt_if_present(&receipt_path)
                    && matches!(
                        &current.state,
                        StackGateState::Running {
                            worker_instance_id,
                            ..
                        } if worker_instance_id == &instance_id
                    )
                {
                    current.state = if passed {
                        StackGateState::Passed {
                            tested_rev,
                            completed_ms,
                        }
                    } else {
                        StackGateState::Failed {
                            tested_rev,
                            reason,
                            completed_ms,
                        }
                    };
                    current.gate_output = Some(run_receipt);
                    let _ = persist_receipt_atomic(&receipt_path, &current);
                }
                if let Ok(mut workers) = active_workers.lock() {
                    workers.remove(&id_owned);
                }
            });

        if let Err(error) = spawn_res {
            if let Ok(mut workers) = self.active_workers.lock() {
                workers.remove(stack_identity);
            }
            if let Ok(_io_guard) = self.receipt_io_lock.lock()
                && let Ok(Some(mut current)) =
                    load_receipt_if_present(&self.receipt_path(stack_identity))
            {
                current.state = StackGateState::Failed {
                    tested_rev: current.tested_rev.clone(),
                    reason: format!("failed to spawn speculative gate thread: {error}"),
                    completed_ms: crate::runtime::now_epoch_ms(),
                };
                let _ = persist_receipt_atomic(&self.receipt_path(stack_identity), &current);
            }
            return Err(format!("failed to spawn speculative gate thread: {error}"));
        }
        Ok(())
    }

    fn poll_speculative_gate(
        &self,
        stack_identity: &kiln_types::ContentId,
    ) -> Result<SpeculativeGateOutcome, String> {
        let receipt_path = self.receipt_path(stack_identity);
        let _io_guard = self
            .receipt_io_lock
            .lock()
            .map_err(|_| "speculative receipt IO lock poisoned".to_owned())?;
        let Some(mut receipt) = load_receipt_if_present(&receipt_path)? else {
            return Ok(SpeculativeGateOutcome::Failed {
                gate_id: "missing_gate_receipt".to_owned(),
            });
        };

        match &receipt.state {
            StackGateState::Passed { .. } => Ok(SpeculativeGateOutcome::Passed),
            StackGateState::Failed { reason, .. } => Ok(SpeculativeGateOutcome::Failed {
                gate_id: reason.clone(),
            }),
            StackGateState::Running {
                worker_instance_id,
                tested_rev,
                ..
            } => {
                let is_live = {
                    let workers = self
                        .active_workers
                        .lock()
                        .map_err(|_| "speculative gate active workers lock poisoned".to_owned())?;
                    worker_instance_id == &self.instance_id && workers.contains_key(stack_identity)
                };
                if is_live {
                    return Ok(SpeculativeGateOutcome::Pending);
                }
                let reason = "interrupted across restart".to_owned();
                receipt.state = StackGateState::Failed {
                    tested_rev: tested_rev.clone(),
                    reason: reason.clone(),
                    completed_ms: crate::runtime::now_epoch_ms(),
                };
                persist_receipt_atomic(&receipt_path, &receipt)?;
                Ok(SpeculativeGateOutcome::Failed { gate_id: reason })
            }
            StackGateState::Materialized { .. } => {
                let reason = "interrupted before gate launch".to_owned();
                receipt.state = StackGateState::Failed {
                    tested_rev: receipt.tested_rev.clone(),
                    reason: reason.clone(),
                    completed_ms: crate::runtime::now_epoch_ms(),
                };
                persist_receipt_atomic(&receipt_path, &receipt)?;
                Ok(SpeculativeGateOutcome::Failed { gate_id: reason })
            }
        }
    }

    fn land_jj_prefix(
        &self,
        stack_identity: &kiln_types::ContentId,
        base_revision: &kiln_types::ContentId,
        candidates: &[kiln_types::CandidateId],
        jj_changes: &[String],
    ) -> Result<kiln_types::ContentId, String> {
        validate_safe_token("target_bookmark", &self.target_bookmark)?;
        validate_safe_token("base_revision", base_revision.as_str())?;
        for change in jj_changes {
            validate_safe_token("jj_change_id", change)?;
        }

        let receipt = {
            let _io_guard = self
                .receipt_io_lock
                .lock()
                .map_err(|_| "speculative receipt IO lock poisoned".to_owned())?;
            load_receipt_if_present(&self.receipt_path(stack_identity))?.ok_or_else(|| {
                format!(
                    "speculative_land_missing_receipt: no durable receipt for stack {}",
                    stack_identity.as_str()
                )
            })?
        };

        if receipt.stack_identity != *stack_identity
            || receipt.base_revision != *base_revision
            || receipt.candidates != candidates
            || receipt.jj_changes != jj_changes
        {
            return Err(format!(
                "speculative_land_receipt_mismatch: durable receipt does not match prefix for stack {}",
                stack_identity.as_str()
            ));
        }

        let passed_rev = match &receipt.state {
            StackGateState::Passed { tested_rev, .. } => tested_rev.as_str(),
            other => {
                return Err(format!(
                    "speculative_land_gate_not_passed: stack {} is in state {other:?}",
                    stack_identity.as_str()
                ));
            }
        };
        if passed_rev != receipt.tested_rev {
            return Err(format!(
                "speculative_land_tested_rev_mismatch: sealed tested_rev {} != passed {}",
                receipt.tested_rev, passed_rev
            ));
        }
        validate_safe_token("tested_rev", &receipt.tested_rev)?;
        validate_safe_token("base_commit_id", &receipt.base_commit_id)?;

        // Acquire an exclusive OS writer fence across the entire CAS base-check + import + bookmark-advance
        // critical section so concurrent landers cannot race on `target_bookmark`.
        let land_lock_path = self.state_root.join(".land.lock");
        std::fs::create_dir_all(&self.state_root).map_err(|err| {
            format!(
                "speculative_land_lock_dir_failed: {}: {err}",
                self.state_root.display()
            )
        })?;
        let land_lock_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&land_lock_path)
            .map_err(|err| {
                format!(
                    "speculative_land_lock_open_failed: {}: {err}",
                    land_lock_path.display()
                )
            })?;
        land_lock_file.lock().map_err(|err| {
            format!(
                "speculative_land_lock_acquire_failed: {}: {err}",
                land_lock_path.display()
            )
        })?;
        // Keep `land_lock_file` held until after post-set verification completes.
        let _land_lock_guard = land_lock_file;

        // Compare-and-swap guard: live target bookmark MUST still point at expected base_revision.
        let _ = self.verify_live_base_bookmark(
            &self.repo_dir,
            base_revision,
            Some(&receipt.base_commit_id),
        )?;

        // Ensure the exact immutable tested commit is present in `repo_dir`.
        if self
            .query_jj_single_commit(&self.repo_dir, &receipt.tested_rev)
            .ok()
            .as_deref()
            != Some(receipt.tested_rev.as_str())
        {
            self.import_tested_rev_from_workspace(
                stack_identity,
                &receipt.workspace_dir,
                &receipt.tested_rev,
            )?;
            let imported = self.query_jj_single_commit(&self.repo_dir, &receipt.tested_rev)?;
            if imported != receipt.tested_rev {
                return Err(format!(
                    "speculative_land_tested_rev_mismatch: imported {} != sealed {}",
                    imported, receipt.tested_rev
                ));
            }
            // Re-verify CAS base guard immediately before advancing the bookmark.
            let _ = self.verify_live_base_bookmark(
                &self.repo_dir,
                base_revision,
                Some(&receipt.base_commit_id),
            )?;
        }

        with_runtime_path(crate::exec::Child::new(
            &self.jj_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .args([
            "bookmark",
            "set",
            &self.target_bookmark,
            "-r",
            &receipt.tested_rev,
        ])
        .run()?
        .require_success()?;

        let landed_commit = self.query_jj_single_commit(&self.repo_dir, &self.target_bookmark)?;
        if landed_commit != receipt.tested_rev {
            return Err(format!(
                "speculative_land_verification_failed: target bookmark '{}' resolved to {} != expected {}",
                self.target_bookmark, landed_commit, receipt.tested_rev
            ));
        }
        content_id_from_ref(&landed_commit)
    }

    fn abort_branchfs_stack(
        &self,
        stack_identity: &kiln_types::ContentId,
        reason: kiln_ci_core::speculative_train::AbortReason,
    ) -> Result<(), String> {
        // Signal any running background speculative gate thread to cancel promptly
        // BEFORE unmounting FUSE so it does not keep running inside an unmounted path.
        let signalled_worker = if let Ok(workers) = self.active_workers.lock()
            && let Some(cancel_flag) = workers.get(stack_identity)
        {
            cancel_flag.store(true, Ordering::Release);
            true
        } else {
            false
        };
        let receipt_path = self.receipt_path(stack_identity);
        if let Ok(_io_guard) = self.receipt_io_lock.lock()
            && let Ok(Some(mut current)) = load_receipt_if_present(&receipt_path)
            && matches!(
                current.state,
                StackGateState::Materialized { .. } | StackGateState::Running { .. }
            )
        {
            current.state = StackGateState::Failed {
                tested_rev: current.tested_rev.clone(),
                reason: format!("aborted: {reason:?}"),
                completed_ms: crate::runtime::now_epoch_ms(),
            };
            let _ = persist_receipt_atomic(&receipt_path, &current);
        }
        if signalled_worker {
            // Bounded grace wait (up to 500ms) for the cancelled gate child to tear down
            // before unmounting its FUSE workspace.
            for _ in 0..50 {
                let still_running = self
                    .active_workers
                    .lock()
                    .is_ok_and(|workers| workers.contains_key(stack_identity));
                if !still_running {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let socket = self.stack_path("sockets", ".sock", stack_identity);
        if !socket.exists() {
            return Ok(());
        }
        with_runtime_path(crate::exec::Child::new(
            &self.branchfs_binary,
            &self.repo_dir,
            self.timeout_ms,
            self.max_output_bytes,
        ))
        .arg("unmount")
        .arg("--socket")
        .arg(&socket)
        .run()?
        .require_success()?;
        Ok(())
    }
}

/// Summary of actions taken in one active merge-train driver advancement step.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MergeTrainStepReport {
    pub merge_train_batches_planned: usize,
    pub commutativity_probes_attempted: usize,
    pub commutativity_proofs_recorded: usize,
    pub commutativity_probes_failed_closed: usize,
    pub speculative_synced: usize,
    pub materialized_stacks: Vec<kiln_types::ContentId>,
    pub gates_launched: Vec<kiln_types::ContentId>,
    pub bisect_probes_scheduled: Vec<kiln_ci_core::speculative_train::BisectPlan>,
    pub landed_prefixes: Vec<Vec<kiln_types::CandidateId>>,
    pub evicted_candidates: Vec<(
        kiln_types::CandidateId,
        kiln_ci_core::speculative_train::EvictionReason,
    )>,
    pub aborted_stacks: Vec<kiln_types::ContentId>,
}

/// Active driver orchestrating [`super::ledger::MergeTrainStore`] and
/// [`kiln_ci_core::speculative_train::SpeculativeTrainState`] over a
/// [`SpeculativeTrainPort`].
#[derive(Debug)]
pub struct MergeTrainDriver {
    store: std::sync::Arc<super::ledger::MergeTrainStore>,
    port: std::sync::Arc<dyn SpeculativeTrainPort>,
    hooks: Vec<crate::config::MergeTrainHookConfig>,
    prover: Option<std::sync::Arc<dyn super::prover::CommutativityProverPort>>,
    commutativity_repo_root: Option<std::path::PathBuf>,
    max_commutativity_probes_per_tick: usize,
    /// Negative probe suppression cache mapping `(base_sha, pair, drv_lo, drv_hi)` to
    /// `skip_until_ms` (`u64::MAX` for deterministic non-commuting/inconclusive results;
    /// bounded cooldown for transient prover errors to prevent head-of-line starvation).
    negative_probe_cache: std::collections::BTreeMap<NegativeProbeCacheKey, u64>,
}

impl MergeTrainDriver {
    /// Construct a new active merge-train driver backed by `store` and `port`.
    #[must_use]
    pub fn new(
        store: std::sync::Arc<super::ledger::MergeTrainStore>,
        port: std::sync::Arc<dyn SpeculativeTrainPort>,
        hooks: Vec<crate::config::MergeTrainHookConfig>,
    ) -> Self {
        Self {
            store,
            port,
            hooks,
            prover: None,
            commutativity_repo_root: None,
            max_commutativity_probes_per_tick: DEFAULT_MAX_COMMUTATIVITY_PROBES_PER_TICK,
            negative_probe_cache: std::collections::BTreeMap::new(),
        }
    }

    /// Attach an autonomous [`super::prover::CommutativityProverPort`] used to
    /// prove overlapping queued PR derivations before batch planning.
    #[must_use]
    pub fn with_commutativity_prover(
        mut self,
        prover: std::sync::Arc<dyn super::prover::CommutativityProverPort>,
    ) -> Self {
        self.prover = Some(prover);
        self
    }

    /// Configure the local repository root forwarded in
    /// [`super::prover::CommutativityProbeRequest::repo_root`].
    #[must_use]
    pub fn with_commutativity_repo_root(mut self, repo_root: std::path::PathBuf) -> Self {
        self.commutativity_repo_root = Some(repo_root);
        self
    }

    /// Override the bounded number of commutativity probes attempted per tick
    /// (clamped to `1..=MAX_COMMUTATIVITY_PROBES_PER_TICK_CEILING`).
    #[must_use]
    pub fn with_max_commutativity_probes_per_tick(mut self, max_probes: usize) -> Self {
        self.max_commutativity_probes_per_tick =
            max_probes.clamp(1, MAX_COMMUTATIVITY_PROBES_PER_TICK_CEILING);
        self
    }

    /// Access the underlying durable store.
    #[must_use]
    pub fn store(&self) -> &super::ledger::MergeTrainStore {
        &self.store
    }

    /// Enqueue one [`kiln_ci_core::speculative_train::TrainCandidate`] into the
    /// persisted speculative train and execute all resulting effects.
    ///
    /// # Errors
    /// Returns a diagnostic if persisting or executing the resulting `branchfs` /
    /// gate effects fails.
    pub fn enqueue_candidate(
        &mut self,
        candidate: kiln_ci_core::speculative_train::TrainCandidate,
        now_ms: u64,
    ) -> Result<MergeTrainStepReport, String> {
        let mut report = MergeTrainStepReport::default();
        let (state, effects) = self
            .store
            .apply_speculative_event(
                kiln_ci_core::speculative_train::TrainEvent::Enqueue { candidate },
                now_ms,
            )
            .map_err(|error| error.to_string())?;
        self.execute_train_effects(&state, &effects, &mut report, now_ms)?;
        Ok(report)
    }

    /// Advance the merge train once at `now_ms`:
    /// 1. Tick `MergeTrainStore` to form pending PR batches automatically.
    /// 2. Sync queued `MergeTrainEntry` items into `SpeculativeTrainState`.
    /// 3. Poll active speculative and bisect-probe stacks and execute all
    ///    resulting land, bisect, abort, evict, and re-speculation effects.
    ///
    /// # Errors
    /// Returns a diagnostic if durable store reads/writes or port operations fail.
    pub fn step(&mut self, now_ms: u64) -> Result<MergeTrainStepReport, String> {
        let mut report = MergeTrainStepReport::default();
        let mt_state = self.advance_passive_ledger(now_ms, &mut report)?;
        if !mt_state.paused {
            self.sync_queued_entries_into_speculative(&mt_state, now_ms, &mut report)?;
        }
        self.advance_speculative_stacks(now_ms, &mut report)?;
        Ok(report)
    }

    fn advance_passive_ledger(
        &mut self,
        now_ms: u64,
        report: &mut MergeTrainStepReport,
    ) -> Result<kiln_review_core::merge_train::MergeTrainState, String> {
        let current = self.store.load_state()?;
        if current.paused || current.target_base_sha.is_none() {
            return Ok(current);
        }
        self.probe_unproved_commutativity_pairs(&current, now_ms, report);
        match self.store.apply(
            kiln_review_core::merge_train::MergeTrainCommand::Tick { now_ms },
            now_ms,
        ) {
            Ok((status, outcome)) => {
                if let Some(batch) = outcome.planned_batch {
                    report.merge_train_batches_planned =
                        report.merge_train_batches_planned.saturating_add(1);
                    emit_driver_hook(
                        &self.hooks,
                        kiln_review_core::merge_train::MergeTrainEvent::new(
                            kiln_review_core::merge_train::MergeTrainEventKind::BatchPlanned,
                            batch.repository.clone(),
                            batch.target_branch.clone(),
                            now_ms,
                        )
                        .with_batch_id(batch.batch_id.clone())
                        .with_pr_numbers(batch.pr_numbers()),
                    );
                }
                let _ = status;
            }
            Err(super::ledger::MergeTrainStoreError::Domain(
                kiln_review_core::merge_train::MergeTrainError::TrainPaused,
            )) => {}
            Err(error) => return Err(error.to_string()),
        }
        self.store.load_state()
    }

    fn probe_unproved_commutativity_pairs(
        &mut self,
        current: &kiln_review_core::merge_train::MergeTrainState,
        now_ms: u64,
        report: &mut MergeTrainStepReport,
    ) {
        if current.policy.grouping_mode
            != kiln_review_core::merge_train::BatchGroupingMode::CommutativeParallel
        {
            return;
        }
        let Some(prover) = self.prover.as_ref().map(std::sync::Arc::clone) else {
            return;
        };
        if current.paused
            || current.active_batch.is_some()
            || current.bisect.is_some()
            || current.queued.len() < 2
        {
            return;
        }
        let Some(base_sha) = current
            .target_base_sha
            .as_deref()
            .map(str::trim)
            .filter(|sha| !sha.is_empty())
        else {
            return;
        };

        self.negative_probe_cache
            .retain(|(cached_base, _, _, _), &mut skip_until_ms| {
                cached_base == base_sha && (skip_until_ms == u64::MAX || now_ms < skip_until_ms)
            });

        let mut proved_pairs: BTreeSet<(u64, u64)> = current
            .commutativity_proofs
            .iter()
            .filter(|proof| proof.base_sha == base_sha)
            .map(kiln_review_core::merge_train::CommutativityProof::canonical_pair)
            .collect();

        let mut probes_attempted: usize = 0;
        let max_probes = self.max_commutativity_probes_per_tick;

        // Prefix-growing order `(0,1), (0,2), (1,2), (0,3), (1,3), (2,3)...`
        // maximizes complete pairwise coverage for the head of the queue within
        // the per-tick probe cap.
        'outer: for j in 1..current.queued.len() {
            for i in 0..j {
                if probes_attempted >= max_probes {
                    break 'outer;
                }
                let (Some(left), Some(right)) = (current.queued.get(i), current.queued.get(j))
                else {
                    continue;
                };
                let (Some(left_drv), Some(right_drv)) = (&left.derivation, &right.derivation)
                else {
                    continue;
                };
                let pair = canonical_pr_pair(left.pr_number, right.pr_number);
                if proved_pairs.contains(&pair) {
                    continue;
                }
                if entries_are_non_mechanical_path_disjoint(
                    left,
                    right,
                    &current.policy.mechanical_allowlist,
                ) {
                    continue;
                }

                let (drv_lo, drv_hi) = if left.pr_number <= right.pr_number {
                    (
                        left_drv.derivation_blake3.clone(),
                        right_drv.derivation_blake3.clone(),
                    )
                } else {
                    (
                        right_drv.derivation_blake3.clone(),
                        left_drv.derivation_blake3.clone(),
                    )
                };
                let cache_key = (base_sha.to_owned(), pair, drv_lo, drv_hi);
                if self
                    .negative_probe_cache
                    .get(&cache_key)
                    .is_some_and(|&skip_until_ms| {
                        skip_until_ms == u64::MAX || now_ms < skip_until_ms
                    })
                {
                    continue;
                }

                let request = super::prover::CommutativityProbeRequest {
                    repo_root: self.commutativity_repo_root.clone(),
                    base_ref: base_sha.to_owned(),
                    left_pr: left.pr_number,
                    right_pr: right.pr_number,
                    left_entry_id: format!("pr-{}", left.pr_number),
                    right_entry_id: format!("pr-{}", right.pr_number),
                    left: left_drv.clone(),
                    right: right_drv.clone(),
                };

                probes_attempted = probes_attempted.saturating_add(1);
                report.commutativity_probes_attempted =
                    report.commutativity_probes_attempted.saturating_add(1);

                match prover.prove(&request) {
                    Ok(super::prover::CommutativityProbeOutcome::Commutes(proof)) => {
                        let binding_ok = proof.validate().is_ok()
                            && proof.is_commutative()
                            && proof.matches_pair(left.pr_number, right.pr_number)
                            && proof.base_sha == base_sha
                            && proof.base_tree_blake3 == left_drv.parent_tree_blake3
                            && proof.base_tree_blake3 == right_drv.parent_tree_blake3;
                        if !binding_ok {
                            report.commutativity_probes_failed_closed =
                                report.commutativity_probes_failed_closed.saturating_add(1);
                            self.record_negative_probe_cache(cache_key, u64::MAX);
                            crate::log::warn(
                                "merge_train.commutativity_probe_invalid_proof",
                                serde_json::json!({
                                    "pr_a": left.pr_number,
                                    "pr_b": right.pr_number,
                                    "base_sha": base_sha,
                                }),
                            );
                            continue;
                        }
                        let proof_blake3 = proof.proof_blake3.clone();
                        match self.store.apply(
                            kiln_review_core::merge_train::MergeTrainCommand::RecordCommutativityProof {
                                proof,
                            },
                            now_ms,
                        ) {
                            Ok(_) => {
                                proved_pairs.insert(pair);
                                report.commutativity_proofs_recorded =
                                    report.commutativity_proofs_recorded.saturating_add(1);
                                crate::log::info(
                                    "merge_train.commutativity_proof_recorded",
                                    serde_json::json!({
                                        "pr_a": left.pr_number,
                                        "pr_b": right.pr_number,
                                        "base_sha": base_sha,
                                        "proof_blake3": proof_blake3,
                                    }),
                                );
                            }
                            Err(error) => {
                                report.commutativity_probes_failed_closed =
                                    report.commutativity_probes_failed_closed.saturating_add(1);
                                crate::log::warn(
                                    "merge_train.commutativity_proof_record_failed",
                                    serde_json::json!({
                                        "pr_a": left.pr_number,
                                        "pr_b": right.pr_number,
                                        "base_sha": base_sha,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                        }
                    }
                    Ok(super::prover::CommutativityProbeOutcome::NonCommuting { reason }) => {
                        report.commutativity_probes_failed_closed =
                            report.commutativity_probes_failed_closed.saturating_add(1);
                        self.record_negative_probe_cache(cache_key, u64::MAX);
                        crate::log::warn(
                            "merge_train.commutativity_probe_non_commuting",
                            serde_json::json!({
                                "pr_a": left.pr_number,
                                "pr_b": right.pr_number,
                                "base_sha": base_sha,
                                "reason": reason,
                            }),
                        );
                    }
                    Ok(super::prover::CommutativityProbeOutcome::Inconclusive { reason }) => {
                        report.commutativity_probes_failed_closed =
                            report.commutativity_probes_failed_closed.saturating_add(1);
                        self.record_negative_probe_cache(cache_key, u64::MAX);
                        crate::log::warn(
                            "merge_train.commutativity_probe_inconclusive",
                            serde_json::json!({
                                "pr_a": left.pr_number,
                                "pr_b": right.pr_number,
                                "base_sha": base_sha,
                                "reason": reason,
                            }),
                        );
                    }
                    Err(error) => {
                        report.commutativity_probes_failed_closed =
                            report.commutativity_probes_failed_closed.saturating_add(1);
                        let skip_until_ms = match error {
                            super::prover::CommutativityProverError::InvalidRequest(_)
                            | super::prover::CommutativityProverError::InvalidBinaryPath(_)
                            | super::prover::CommutativityProverError::ProofMismatch(_)
                            | super::prover::CommutativityProverError::InvalidOutput(_) => u64::MAX,
                            super::prover::CommutativityProverError::SpawnFailed(_)
                            | super::prover::CommutativityProverError::TimedOut { .. }
                            | super::prover::CommutativityProverError::OutputTooLarge { .. }
                            | super::prover::CommutativityProverError::NonZeroExit { .. } => {
                                now_ms.saturating_add(TRANSIENT_PROBE_ERROR_COOLDOWN_MS)
                            }
                        };
                        self.record_negative_probe_cache(cache_key, skip_until_ms);
                        crate::log::warn(
                            "merge_train.commutativity_probe_failed",
                            serde_json::json!({
                                "pr_a": left.pr_number,
                                "pr_b": right.pr_number,
                                "base_sha": base_sha,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            }
        }
    }

    fn record_negative_probe_cache(&mut self, key: NegativeProbeCacheKey, skip_until_ms: u64) {
        if self.negative_probe_cache.len() >= MAX_NEGATIVE_PROBE_CACHE
            && !self.negative_probe_cache.contains_key(&key)
            && let Some(oldest_key) = self.negative_probe_cache.keys().next().cloned()
        {
            self.negative_probe_cache.remove(&oldest_key);
        }
        self.negative_probe_cache.insert(key, skip_until_ms);
    }

    fn sync_queued_entries_into_speculative(
        &mut self,
        mt_state: &kiln_review_core::merge_train::MergeTrainState,
        now_ms: u64,
        report: &mut MergeTrainStepReport,
    ) -> Result<(), String> {
        let mut spec_state = self.store.load_speculative_state()?;
        if spec_state.slots.is_empty()
            && let Some(base_sha) = &mt_state.target_base_sha
        {
            let target_base = content_id_from_ref(base_sha)?;
            if target_base != spec_state.base_revision {
                spec_state = self.store.configure_speculative_train_when_idle(
                    target_base,
                    spec_state.max_depth,
                    now_ms,
                )?;
            }
        }
        let existing_ids: BTreeSet<String> = spec_state
            .slots
            .iter()
            .map(|slot| slot.candidate.candidate_id.as_str().to_owned())
            .collect();
        let mut remaining_capacity = spec_state.max_depth.saturating_sub(spec_state.slots.len());
        for entry in &mt_state.queued {
            if remaining_capacity == 0 {
                break;
            }
            let cand_name = format!("pr-{}", entry.pr_number);
            if existing_ids.contains(&cand_name) {
                continue;
            }
            let candidate = entry_to_train_candidate(entry)?;
            let sub_report = self.enqueue_candidate(candidate, now_ms)?;
            merge_step_reports(report, sub_report);
            report.speculative_synced = report.speculative_synced.saturating_add(1);
            remaining_capacity = remaining_capacity.saturating_sub(1);
        }
        Ok(())
    }

    fn advance_speculative_stacks(
        &mut self,
        now_ms: u64,
        report: &mut MergeTrainStepReport,
    ) -> Result<(), String> {
        for _ in 0..MAX_SPECULATIVE_ADVANCES_PER_STEP {
            let spec_state = self.store.load_speculative_state()?;
            if spec_state.slots.is_empty() {
                break;
            }
            let targets = poll_targets_for_state(&spec_state);
            let mut progressed = false;
            for stack_identity in targets {
                let outcome = self.port.poll_speculative_gate(&stack_identity)?;
                let event = match outcome {
                    SpeculativeGateOutcome::Pending => continue,
                    SpeculativeGateOutcome::Passed => {
                        kiln_ci_core::speculative_train::TrainEvent::GatePassed {
                            stack_identity: stack_identity.clone(),
                        }
                    }
                    SpeculativeGateOutcome::Failed { gate_id } => {
                        kiln_ci_core::speculative_train::TrainEvent::GateFailed {
                            stack_identity: stack_identity.clone(),
                            gate_id,
                        }
                    }
                };
                let (next_state, effects) = self
                    .store
                    .apply_speculative_event(event, now_ms)
                    .map_err(|error| error.to_string())?;
                self.execute_train_effects(&next_state, &effects, report, now_ms)?;
                progressed = true;
                break;
            }
            if !progressed {
                break;
            }
        }
        Ok(())
    }

    fn execute_train_effects(
        &mut self,
        state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
        effects: &[kiln_ci_core::speculative_train::TrainEffect],
        report: &mut MergeTrainStepReport,
        now_ms: u64,
    ) -> Result<(), String> {
        // Keep a map of candidate_id -> jj_change_id from current state + previous lookup
        // by querying slots and fallback to candidate id string.
        let mut landed_new_base: Option<kiln_types::ContentId> = None;
        for effect in effects {
            match effect {
                kiln_ci_core::speculative_train::TrainEffect::LandJjPrefix {
                    stack_identity,
                    base_revision,
                    candidates,
                } => {
                    let jj_changes = resolve_jj_changes(state, candidates);
                    let new_base = match self.port.land_jj_prefix(
                        stack_identity,
                        base_revision,
                        candidates,
                        &jj_changes,
                    ) {
                        Ok(base) => base,
                        Err(error) => {
                            self.emit_driver_kickback_trace(
                                candidates
                                    .first()
                                    .map_or("stack", kiln_types::CandidateId::as_str),
                                super::failure_trace::FailureTraceKickbackReason::LogicConflict,
                                &[],
                                now_ms,
                            );
                            return Err(error);
                        }
                    };
                    report.landed_prefixes.push(candidates.clone());
                    self.reconcile_landed_prs_in_store(candidates, &new_base, now_ms)?;
                    landed_new_base = Some(new_base);
                }
                kiln_ci_core::speculative_train::TrainEffect::AbortBranchfsStack {
                    stack_identity,
                    reason,
                } => {
                    self.port.abort_branchfs_stack(stack_identity, *reason)?;
                    report.aborted_stacks.push(stack_identity.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::EvictCandidate {
                    candidate_id,
                    reason,
                } => {
                    report
                        .evicted_candidates
                        .push((candidate_id.clone(), reason.clone()));
                    self.reconcile_evicted_pr_in_store(candidate_id, reason, now_ms)?;
                }
                kiln_ci_core::speculative_train::TrainEffect::ScheduleBisectProbe {
                    plan, ..
                } => {
                    report.bisect_probes_scheduled.push(plan.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::MaterializeBranchfsStack {
                    stack_identity,
                    base_revision,
                    candidates,
                    generation,
                } => {
                    // Skip materializing old-base re-speculations if LandJjPrefix just moved trunk
                    // in this exact effect batch; BaseMoved right below will re-materialize on
                    // the updated trunk revision.
                    if landed_new_base.is_some() {
                        continue;
                    }
                    let jj_changes = resolve_jj_changes(state, candidates);
                    self.port.materialize_branchfs_stack(
                        stack_identity,
                        base_revision,
                        candidates,
                        &jj_changes,
                        *generation,
                    )?;
                    report.materialized_stacks.push(stack_identity.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::LaunchSpeculativeGate {
                    stack_identity,
                    candidates,
                    generation,
                } => {
                    if landed_new_base.is_some() {
                        continue;
                    }
                    self.port
                        .launch_speculative_gate(stack_identity, candidates, *generation)?;
                    report.gates_launched.push(stack_identity.clone());
                }
            }
        }

        if let Some(new_base_revision) = landed_new_base
            && new_base_revision != state.base_revision
            && !state.slots.is_empty()
        {
            let (moved_state, moved_effects) = self
                .store
                .apply_speculative_event(
                    kiln_ci_core::speculative_train::TrainEvent::BaseMoved { new_base_revision },
                    now_ms,
                )
                .map_err(|error| error.to_string())?;
            Box::pin_empty_or_exec(self, &moved_state, &moved_effects, report, now_ms)?;
        }
        Ok(())
    }

    fn reconcile_landed_prs_in_store(
        &self,
        candidates: &[kiln_types::CandidateId],
        new_base: &kiln_types::ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        let mt_state = self.store.load_state()?;
        let landed_prs: Vec<u64> = candidates
            .iter()
            .filter_map(parse_pr_candidate_id)
            .collect();
        if landed_prs.is_empty() {
            return Ok(());
        }
        let repo = mt_state.repository.clone().unwrap_or_default();
        let target_branch = mt_state.target_branch.clone();
        if let Some(batch) = &mt_state.active_batch
            && batch.pr_numbers().iter().all(|pr| landed_prs.contains(pr))
        {
            match self.store.apply(
                kiln_review_core::merge_train::MergeTrainCommand::RecordBatchCiResult(
                    kiln_review_core::merge_train::BatchCiResult::Passed {
                        batch_id: batch.batch_id.clone(),
                        tested_base_sha: batch.base_sha.clone(),
                        landed_sha: new_base.as_str().chars().take(40).collect(),
                        completed_at_ms: now_ms,
                        conflict_iterations: 0,
                    },
                ),
                now_ms,
            ) {
                Ok(_) => {}
                Err(super::ledger::MergeTrainStoreError::Domain(error)) => {
                    crate::log::warn(
                        "merge_train.record_batch_passed_domain_skipped",
                        serde_json::json!({
                            "batch_id": batch.batch_id,
                            "landed_prs": landed_prs,
                            "error": error.to_string(),
                        }),
                    );
                }
                Err(error) => {
                    crate::log::warn(
                        "merge_train.record_batch_passed_store_failed",
                        serde_json::json!({
                            "batch_id": batch.batch_id,
                            "landed_prs": landed_prs,
                            "error": error.to_string(),
                        }),
                    );
                    return Err(error.to_string());
                }
            }
        } else {
            for pr in &landed_prs {
                match self.store.apply(
                    kiln_review_core::merge_train::MergeTrainCommand::Dequeue {
                        pr_number: *pr,
                        actor: "kiln-speculative-train".to_owned(),
                        reason: format!("landed onto {}", new_base.as_str()),
                    },
                    now_ms,
                ) {
                    Ok(_) => {}
                    Err(super::ledger::MergeTrainStoreError::Domain(error)) => {
                        crate::log::warn(
                            "merge_train.landed_dequeue_domain_skipped",
                            serde_json::json!({
                                "pr_number": pr,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    Err(error) => {
                        crate::log::warn(
                            "merge_train.landed_dequeue_store_failed",
                            serde_json::json!({
                                "pr_number": pr,
                                "error": error.to_string(),
                            }),
                        );
                        return Err(error.to_string());
                    }
                }
            }
        }
        emit_driver_hook(
            &self.hooks,
            kiln_review_core::merge_train::MergeTrainEvent::new(
                kiln_review_core::merge_train::MergeTrainEventKind::BatchLanded,
                repo,
                target_branch,
                now_ms,
            )
            .with_pr_numbers(landed_prs)
            .with_base_sha(new_base.as_str().to_owned()),
        );
        Ok(())
    }

    fn reconcile_evicted_pr_in_store(
        &self,
        candidate_id: &kiln_types::CandidateId,
        reason: &kiln_ci_core::speculative_train::EvictionReason,
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(pr_number) = parse_pr_candidate_id(candidate_id) else {
            return Ok(());
        };
        let mt_state = self.store.load_state()?;
        let repo = mt_state.repository.clone().unwrap_or_default();
        let target_branch = mt_state.target_branch;
        let reason_text = format!("speculative train evicted culprit: {reason:?}");
        let trace_record = super::failure_trace::build_merge_train_kickback_failure_trace(
            &super::failure_trace::MergeTrainKickbackTraceInput {
                repository: &repo,
                host: "merge-train-driver",
                candidate_id: candidate_id.as_str(),
                target_branch: &target_branch,
                reason: super::failure_trace::FailureTraceKickbackReason::BatchCiFailure,
                conflicted_paths: &[],
                at_ms: now_ms,
            },
        );
        super::failure_trace::emit_failure_trace(&trace_record);
        match self.store.apply(
            kiln_review_core::merge_train::MergeTrainCommand::Dequeue {
                pr_number,
                actor: "kiln-speculative-train".to_owned(),
                reason: reason_text.clone(),
            },
            now_ms,
        ) {
            Ok(_) => {}
            Err(super::ledger::MergeTrainStoreError::Domain(error)) => {
                crate::log::warn(
                    "merge_train.evicted_dequeue_domain_skipped",
                    serde_json::json!({
                        "pr_number": pr_number,
                        "error": error.to_string(),
                    }),
                );
            }
            Err(error) => {
                crate::log::warn(
                    "merge_train.evicted_dequeue_store_failed",
                    serde_json::json!({
                        "pr_number": pr_number,
                        "error": error.to_string(),
                    }),
                );
                return Err(error.to_string());
            }
        }
        emit_driver_hook(
            &self.hooks,
            kiln_review_core::merge_train::MergeTrainEvent::new(
                kiln_review_core::merge_train::MergeTrainEventKind::CulpritEjected,
                repo,
                target_branch,
                now_ms,
            )
            .with_pr_numbers(vec![pr_number])
            .with_details(reason_text),
        );
        Ok(())
    }

    fn emit_driver_kickback_trace(
        &self,
        candidate_id: &str,
        reason: super::failure_trace::FailureTraceKickbackReason,
        conflicted_paths: &[String],
        now_ms: u64,
    ) {
        let (repo, target_branch) = self.store.load_state().map_or_else(
            |_| {
                (
                    String::new(),
                    kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned(),
                )
            },
            |mt| (mt.repository.unwrap_or_default(), mt.target_branch),
        );
        let record = super::failure_trace::build_merge_train_kickback_failure_trace(
            &super::failure_trace::MergeTrainKickbackTraceInput {
                repository: &repo,
                host: "merge-train-driver",
                candidate_id,
                target_branch: &target_branch,
                reason,
                conflicted_paths,
                at_ms: now_ms,
            },
        );
        super::failure_trace::emit_failure_trace(&record);
    }
}

/// Helper trait avoiding recursive `execute_train_effects` infinite-type issues
/// without heap-allocating unnecessarily unless `BaseMoved` triggers re-speculation.
trait ExecMoved {
    fn pin_empty_or_exec(
        driver: &mut MergeTrainDriver,
        state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
        effects: &[kiln_ci_core::speculative_train::TrainEffect],
        report: &mut MergeTrainStepReport,
        now_ms: u64,
    ) -> Result<(), String>;
}

impl ExecMoved for Box<()> {
    fn pin_empty_or_exec(
        driver: &mut MergeTrainDriver,
        state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
        effects: &[kiln_ci_core::speculative_train::TrainEffect],
        report: &mut MergeTrainStepReport,
        _now_ms: u64,
    ) -> Result<(), String> {
        for effect in effects {
            match effect {
                kiln_ci_core::speculative_train::TrainEffect::AbortBranchfsStack {
                    stack_identity,
                    reason,
                } => {
                    driver.port.abort_branchfs_stack(stack_identity, *reason)?;
                    report.aborted_stacks.push(stack_identity.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::MaterializeBranchfsStack {
                    stack_identity,
                    base_revision,
                    candidates,
                    generation,
                } => {
                    let jj_changes = resolve_jj_changes(state, candidates);
                    driver.port.materialize_branchfs_stack(
                        stack_identity,
                        base_revision,
                        candidates,
                        &jj_changes,
                        *generation,
                    )?;
                    report.materialized_stacks.push(stack_identity.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::LaunchSpeculativeGate {
                    stack_identity,
                    candidates,
                    generation,
                } => {
                    driver
                        .port
                        .launch_speculative_gate(stack_identity, candidates, *generation)?;
                    report.gates_launched.push(stack_identity.clone());
                }
                kiln_ci_core::speculative_train::TrainEffect::LandJjPrefix { .. }
                | kiln_ci_core::speculative_train::TrainEffect::EvictCandidate { .. }
                | kiln_ci_core::speculative_train::TrainEffect::ScheduleBisectProbe { .. } => {}
            }
        }
        Ok(())
    }
}

/// Handle for a bounded background merge-train advancement thread.
#[derive(Debug)]
pub struct MergeTrainBackgroundHandle {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MergeTrainBackgroundHandle {
    /// Spawn a background merge-train advancement loop ticking every `interval_ms`.
    ///
    /// # Errors
    /// Returns a diagnostic if spawning the background thread fails.
    pub fn spawn(
        mut driver: MergeTrainDriver,
        interval_ms: u64,
        clock: fn() -> u64,
    ) -> Result<Self, String> {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = std::sync::Arc::clone(&stop);
        let sleep_dur = std::time::Duration::from_millis(interval_ms.max(10));
        let thread = std::thread::Builder::new()
            .name("kiln-merge-train-driver".to_owned())
            .spawn(move || {
                while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                    let now_ms = clock();
                    if let Err(error) = driver.step(now_ms) {
                        crate::log::warn(
                            "merge_train.driver_step_failed",
                            serde_json::json!({ "error": error }),
                        );
                    }
                    std::thread::sleep(sleep_dur);
                }
            })
            .map_err(|error| format!("cannot spawn merge-train background driver: {error}"))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Signal the background driver to stop and join its thread.
    ///
    /// # Errors
    /// Returns a diagnostic if the background thread panicked.
    pub fn shutdown(mut self) -> Result<(), String> {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.thread.take() {
            handle
                .join()
                .map_err(|_| "merge-train background driver panicked".to_owned())?;
        }
        Ok(())
    }
}

impl Drop for MergeTrainBackgroundHandle {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.thread.take()
            && handle.join().is_err()
        {
            // Background thread panicked during shutdown.
        }
    }
}

fn poll_targets_for_state(
    state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
) -> Vec<kiln_types::ContentId> {
    match &state.phase {
        kiln_ci_core::speculative_train::TrainPhase::Idle => Vec::new(),
        kiln_ci_core::speculative_train::TrainPhase::Bisecting(plan) => {
            vec![plan.probe_stack_identity.clone()]
        }
        kiln_ci_core::speculative_train::TrainPhase::Speculating => state
            .slots
            .iter()
            .rev()
            .map(|slot| slot.stack_identity.clone())
            .collect(),
    }
}

fn resolve_jj_changes(
    state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
    candidates: &[kiln_types::CandidateId],
) -> Vec<String> {
    candidates
        .iter()
        .map(|cand_id| {
            state
                .slots
                .iter()
                .find(|slot| &slot.candidate.candidate_id == cand_id)
                .map_or_else(
                    || cand_id.as_str().to_owned(),
                    |slot| slot.candidate.jj_change_id.clone(),
                )
        })
        .collect()
}

fn entry_to_train_candidate(
    entry: &kiln_review_core::merge_train::MergeTrainEntry,
) -> Result<kiln_ci_core::speculative_train::TrainCandidate, String> {
    let candidate_id = kiln_types::CandidateId::new(format!("pr-{}", entry.pr_number))
        .map_err(|error| error.message)?;
    let jj_change_id = entry
        .change_id
        .clone()
        .unwrap_or_else(|| entry.head_sha.clone());
    let source_snapshot = content_id_from_ref(&entry.head_sha)?;
    let affected_targets = entry.touched_paths.iter().cloned().collect();
    Ok(kiln_ci_core::speculative_train::TrainCandidate {
        candidate_id,
        jj_change_id,
        source_snapshot,
        affected_targets,
    })
}

pub(super) fn content_id_from_ref(raw: &str) -> Result<kiln_types::ContentId, String> {
    if kiln_types::is_ascii_hex_len(raw, 64) {
        return kiln_types::ContentId::from_blake3_hex(raw.to_ascii_lowercase())
            .map_err(|error| error.message);
    }
    let hash = blake3::hash(raw.as_bytes()).to_hex().to_string();
    kiln_types::ContentId::from_blake3_hex(hash).map_err(|error| error.message)
}

fn parse_pr_candidate_id(candidate_id: &kiln_types::CandidateId) -> Option<u64> {
    candidate_id.as_str().strip_prefix("pr-")?.parse().ok()
}

fn emit_driver_hook(
    hooks: &[crate::config::MergeTrainHookConfig],
    event: kiln_review_core::merge_train::MergeTrainEvent,
) {
    if !hooks.is_empty() {
        super::events::dispatch_merge_train_event(hooks, &event);
    }
}

const fn canonical_pr_pair(x: u64, y: u64) -> (u64, u64) {
    if x <= y { (x, y) } else { (y, x) }
}

fn entries_are_non_mechanical_path_disjoint(
    a: &kiln_review_core::merge_train::MergeTrainEntry,
    b: &kiln_review_core::merge_train::MergeTrainEntry,
    allowlist: &kiln_review_core::merge_train::MechanicalAllowlist,
) -> bool {
    if a.touched_paths.is_empty() || b.touched_paths.is_empty() {
        return false;
    }
    let a_non_mech: BTreeSet<&str> = a
        .touched_paths
        .iter()
        .map(String::as_str)
        .filter(|path| allowlist.match_path(path).is_none())
        .collect();
    !b.touched_paths
        .iter()
        .map(String::as_str)
        .filter(|path| allowlist.match_path(path).is_none())
        .any(|path| a_non_mech.contains(path))
}

fn merge_step_reports(into: &mut MergeTrainStepReport, from: MergeTrainStepReport) {
    into.merge_train_batches_planned = into
        .merge_train_batches_planned
        .saturating_add(from.merge_train_batches_planned);
    into.commutativity_probes_attempted = into
        .commutativity_probes_attempted
        .saturating_add(from.commutativity_probes_attempted);
    into.commutativity_proofs_recorded = into
        .commutativity_proofs_recorded
        .saturating_add(from.commutativity_proofs_recorded);
    into.commutativity_probes_failed_closed = into
        .commutativity_probes_failed_closed
        .saturating_add(from.commutativity_probes_failed_closed);
    into.speculative_synced = into
        .speculative_synced
        .saturating_add(from.speculative_synced);
    into.materialized_stacks.extend(from.materialized_stacks);
    into.gates_launched.extend(from.gates_launched);
    into.bisect_probes_scheduled
        .extend(from.bisect_probes_scheduled);
    into.landed_prefixes.extend(from.landed_prefixes);
    into.evicted_candidates.extend(from.evicted_candidates);
    into.aborted_stacks.extend(from.aborted_stacks);
}
