//! Pure functional core + thin shell for enrolled-project Cairn auto-import
//! and Slurm coding-agent DAG wave launching.
//!
//! Pure functions own DAG topological planning (`plan_cairn_dag_order`),
//! allowlisted coding-agent command construction (`build_cairn_agent_command`),
//! and deterministic BLAKE3 work/wave identities. Thin shell functions perform
//! project/filesystem inspection, idempotent `Implementer` work-ledger
//! admission (`sync_project_cairns`, `sync_all_enrolled_cairns`), and Slurm
//! batch wave submission (`launch_slurm_cairn_dag`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use kiln_fleet_core::wire_types::{
    CairnAutoImportSummaryDto, ProjectsSyncCairnsResponse, SlurmCairnDagLaunchRequest,
    SlurmCairnDagLaunchResponse, SlurmCairnDagNodeDto, SlurmSubmitRequest,
};
use kiln_impl_core::{
    AcceptanceObligation, AdmissionDecision, IMPLEMENTATION_WORK_SCHEMA, INTERACTIVE_AGENT_EFFECT,
    ImplementationWork, MAX_OBLIGATION_BYTES, MAX_OUTCOME_BYTES, MAX_TITLE_BYTES, SourceRef,
    TerminalPolicy, WorkBudget, WorkSourceKind,
};
use kiln_implementer::Implementer;
use kiln_types::{ContentId, ExternalRef};
use serde_json::json;

use crate::cairn_lifecycle::{
    CairnChangeSummary, CairnError, CairnStage, get_detail, list_changes, validate_change_id,
};
use crate::config::{
    MAX_SLURM_CPUS_LIMIT, MAX_SLURM_MEMORY_MB_LIMIT, MAX_SLURM_PARTITION_BYTES,
    MAX_SLURM_TIME_LIMIT_MINUTES, MIN_SLURM_MEMORY_MB,
};
use crate::exec::Child;
use crate::log;
use crate::projects::{
    ProjectError, ProjectMode, ProjectRecord, ProjectRegistry, validate_checkout_path,
    validate_repo_name,
};
use crate::slurm::{
    MAX_SLURM_DEPENDS_ON_JOBS, MAX_SLURM_JOB_LABEL_BYTES, SlurmClusterBridge, SlurmError,
};

/// Allowlisted coding-agent kinds accepted for Slurm Cairn DAG execution.
pub const ALLOWED_CAIRN_AGENT_KINDS: [&str; 4] = ["omp", "claude", "codex", "agy"];
/// Default coding-agent kind when `SlurmCairnDagLaunchRequest.agent_kind` is omitted.
pub const DEFAULT_CAIRN_DAG_AGENT_KIND: &str = "omp";
/// Default CPU count per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_CPUS: u32 = 4;
/// Default memory (MiB) per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_MEMORY_MB: u64 = 8_192;
/// Default wall-clock limit (minutes) per Cairn DAG Slurm job when omitted.
pub const DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES: u32 = 60;
/// Default fallback partition label used only for dry-run planning when Slurm is unconfigured.
pub const DEFAULT_DRY_RUN_PARTITION: &str = "default";
/// Default attempt budget for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_ATTEMPTS: u8 = 3;
/// Default per-attempt wall-clock minutes for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT: u32 = 30;
/// Default work priority (`1..=255`) for auto-imported Cairn work items.
pub const DEFAULT_CAIRN_IMPORT_PRIORITY: u8 = 50;
/// Domain tag for deterministic Cairn auto-import BLAKE3 work identities.
pub const CAIRN_AUTO_IMPORT_DOMAIN: &str = "kiln.cairn-auto-import.v1";
/// Domain tag for deterministic Slurm Cairn DAG wave BLAKE3 identifiers.
pub const SLURM_CAIRN_WAVE_DOMAIN: &str = "kiln.slurm.cairn-dag-wave.v1";
/// Minimum hex length of an exact git commit SHA (SHA-1).
pub const MIN_GIT_COMMIT_HEX_BYTES: usize = 40;
/// Maximum hex length of an exact git commit SHA (SHA-256).
pub const MAX_GIT_COMMIT_HEX_BYTES: usize = 64;
/// Bounded timeout for read-only `git rev-parse --verify HEAD`.
pub const GIT_HEAD_RESOLVE_TIMEOUT_MS: u64 = 5_000;
/// Maximum output bytes accepted from `git rev-parse --verify HEAD`.
pub const GIT_HEAD_MAX_OUTPUT_BYTES: usize = 4_096;
/// Default per-attempt wall-clock minutes for promoted Cairn work items.
pub const DEFAULT_CAIRN_PROMOTE_MINUTES_PER_ATTEMPT: u32 = 30;

const _: () = {
    assert!(DEFAULT_CAIRN_DAG_CPUS > 0);
    assert!(DEFAULT_CAIRN_DAG_MEMORY_MB >= MIN_SLURM_MEMORY_MB);
    assert!(DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES > 0);
    assert!(DEFAULT_CAIRN_IMPORT_ATTEMPTS > 0);
    assert!(DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT > 0);
    assert!(DEFAULT_CAIRN_IMPORT_PRIORITY > 0);
    assert!(MIN_GIT_COMMIT_HEX_BYTES == 40);
    assert!(MAX_GIT_COMMIT_HEX_BYTES == 64);
    assert!(GIT_HEAD_RESOLVE_TIMEOUT_MS > 0);
};

/// Typed failure returned by Cairn auto-import and Slurm DAG wave operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CairnDagError {
    InvalidInput { code: &'static str, message: String },
    Forbidden { code: &'static str, message: String },
    NotFound { code: &'static str, message: String },
    Conflict { code: &'static str, message: String },
    NotConfigured { code: &'static str, message: String },
    Unavailable { code: &'static str, message: String },
    Internal { code: &'static str, message: String },
}

impl CairnDagError {
    /// Canonical stable error code string.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput { code, .. }
            | Self::Forbidden { code, .. }
            | Self::NotFound { code, .. }
            | Self::Conflict { code, .. }
            | Self::NotConfigured { code, .. }
            | Self::Unavailable { code, .. }
            | Self::Internal { code, .. } => code,
        }
    }

    /// HTTP status code corresponding to this error variant.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::InvalidInput { .. } => 400,
            Self::Forbidden { .. } => 403,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::NotConfigured { .. } => 501,
            Self::Unavailable { .. } => 502,
            Self::Internal { .. } => 500,
        }
    }

    /// Human-readable error diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidInput { message, .. }
            | Self::Forbidden { message, .. }
            | Self::NotFound { message, .. }
            | Self::Conflict { message, .. }
            | Self::NotConfigured { message, .. }
            | Self::Unavailable { message, .. }
            | Self::Internal { message, .. } => message,
        }
    }
}

impl From<ProjectError> for CairnDagError {
    fn from(error: ProjectError) -> Self {
        match error {
            ProjectError::Invalid { code, message } => Self::InvalidInput { code, message },
            ProjectError::NotFound { code, message } => Self::NotFound { code, message },
            ProjectError::Internal { code, message } => Self::Internal { code, message },
        }
    }
}

impl From<CairnError> for CairnDagError {
    fn from(error: CairnError) -> Self {
        match error {
            CairnError::Invalid { code, message } => Self::InvalidInput { code, message },
            CairnError::Forbidden { code, message } => Self::Forbidden { code, message },
            CairnError::NotFound { code, message } => Self::NotFound { code, message },
            CairnError::Conflict { code, message }
            | CairnError::CasConflict { code, message, .. } => Self::Conflict { code, message },
            CairnError::Internal { code, message } => Self::Internal { code, message },
        }
    }
}

impl From<SlurmError> for CairnDagError {
    fn from(error: SlurmError) -> Self {
        match error {
            SlurmError::NotConfigured { message } => Self::NotConfigured {
                code: "slurm_not_configured",
                message,
            },
            SlurmError::InvalidInput { code, message } => Self::InvalidInput { code, message },
            SlurmError::Conflict { code, message } => Self::Conflict { code, message },
            SlurmError::NotFound { message } => Self::NotFound {
                code: "slurm_job_not_found",
                message,
            },
            SlurmError::Unavailable { code, message } => Self::Unavailable { code, message },
        }
    }
}

/// Deterministic BLAKE3 identity seed for an auto-imported Cairn change.
#[must_use]
pub fn deterministic_cairn_auto_import_id(repository: &str, change_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CAIRN_AUTO_IMPORT_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(repository.to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    hasher.update(change_id.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Deterministic BLAKE3 wave identifier (`"cdw-" + 16 hex chars`) for a Slurm Cairn DAG launch.
#[must_use]
pub fn deterministic_cairn_wave_id(
    repository: &str,
    agent_kind: &str,
    ordered_change_ids: &[String],
    now_ms: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(SLURM_CAIRN_WAVE_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(repository.to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    hasher.update(agent_kind.as_bytes());
    hasher.update(&now_ms.to_be_bytes());
    for id in ordered_change_ids {
        hasher.update(b"\0");
        hasher.update(id.as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let prefix = hex.as_str().get(..16).unwrap_or("0000000000000000");
    format!("cdw-{prefix}")
}

/// Validate and normalize an allowlisted coding agent kind (`omp`, `claude`, `codex`, `agy`).
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] for any unknown or arbitrary command name.
pub fn validate_cairn_agent_kind(raw: Option<&str>) -> Result<&'static str, CairnDagError> {
    let candidate = raw.unwrap_or(DEFAULT_CAIRN_DAG_AGENT_KIND).trim();
    for allowed in ALLOWED_CAIRN_AGENT_KINDS {
        if candidate.eq_ignore_ascii_case(allowed) {
            return Ok(allowed);
        }
    }
    Err(CairnDagError::InvalidInput {
        code: "cairn_dag_agent_invalid",
        message: format!(
            "agent_kind {candidate:?} is not allowlisted (expected one of: {})",
            ALLOWED_CAIRN_AGENT_KINDS.join(", ")
        ),
    })
}

/// Pure deterministic Kahn topological planner over active Cairn changes.
///
/// - Filters out archived changes (`archived == true`).
/// - When `root_change_id` is `Some(root)`, validates `root`, fails cleanly with
///   [`CairnDagError::NotFound`] if missing, and restricts the plan to `root`
///   plus its transitive active prerequisites.
/// - Orders nodes deterministically with lexicographical tie-breaking on
///   `change_id` so every prerequisite appears strictly before its dependents.
/// - Rejects dependency cycles fail-closed with [`CairnDagError::Conflict`]
///   naming every remaining cycle member.
///
/// # Errors
/// Returns `InvalidInput` for a malformed `root_change_id`, `NotFound` if
/// `root_change_id` is absent from active changes, or `Conflict` on a cycle.
pub fn plan_cairn_dag_order(
    changes: &[CairnChangeSummary],
    root_change_id: Option<&str>,
) -> Result<Vec<CairnChangeSummary>, CairnDagError> {
    let mut active: BTreeMap<String, &CairnChangeSummary> = BTreeMap::new();
    for change in changes {
        if !change.archived {
            active.insert(change.change_id.clone(), change);
        }
    }

    let included: BTreeSet<String> = if let Some(raw_root) = root_change_id {
        let root = validate_change_id(raw_root).map_err(|msg| CairnDagError::InvalidInput {
            code: "cairn_dag_root_invalid",
            message: msg,
        })?;
        if !active.contains_key(&root) {
            return Err(CairnDagError::NotFound {
                code: "cairn_dag_root_not_found",
                message: format!("active cairn change `{root}` was not found"),
            });
        }
        let mut reachable = BTreeSet::new();
        let mut queue = VecDeque::new();
        reachable.insert(root.clone());
        queue.push_back(root);
        while let Some(current) = queue.pop_front() {
            if let Some(summary) = active.get(&current) {
                for dep in &summary.depends_on {
                    if active.contains_key(dep) && reachable.insert(dep.clone()) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }
        reachable
    } else {
        active.keys().cloned().collect()
    };

    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in &included {
        in_degree.insert(id.clone(), 0);
        dependents.insert(id.clone(), Vec::new());
    }

    for id in &included {
        let Some(summary) = active.get(id) else {
            continue;
        };
        let mut unique_parents = BTreeSet::new();
        for dep in &summary.depends_on {
            if included.contains(dep) {
                unique_parents.insert(dep.clone());
            }
        }
        if let Some(deg) = in_degree.get_mut(id) {
            *deg = unique_parents.len();
        }
        for parent in unique_parents {
            if let Some(children) = dependents.get_mut(&parent) {
                children.push(id.clone());
            }
        }
    }

    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter_map(|(id, deg)| (*deg == 0).then_some(id.clone()))
        .collect();

    let mut ordered = Vec::with_capacity(included.len());
    while let Some(next_id) = ready.pop_first() {
        if let Some(summary) = active.get(&next_id) {
            ordered.push((*summary).clone());
        }
        if let Some(children) = dependents.get(&next_id) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }

    if ordered.len() < included.len() {
        let cycle_members: Vec<String> = in_degree
            .into_iter()
            .filter_map(|(id, deg)| (deg > 0).then_some(id))
            .collect();
        return Err(CairnDagError::Conflict {
            code: "cairn_dag_cycle",
            message: format!(
                "dependency cycle detected among cairn changes: {}",
                cycle_members.join(", ")
            ),
        });
    }

    Ok(ordered)
}

/// Pure safe Slurm coding-agent command builder (`argv: Vec<String>`).
///
/// Validates `agent_kind` against [`ALLOWED_CAIRN_AGENT_KINDS`], validates
/// `repository`, `change_id`, and `checkout`, and returns an injection-free
/// single-line `/bin/sh -eu -c <fixed-script> -- <checkout> <repo> <slug> <prompt>`
/// argv vector with zero control characters (so it passes
/// [`crate::slurm::validate_submit_request`] and is POSIX-quoted by
/// `SlurmClusterBridge`).
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] if any parameter is invalid or
/// `agent_kind` is not allowlisted.
pub fn build_cairn_agent_command(
    agent_kind: &str,
    repository: &str,
    change_id: &str,
    checkout: &Path,
) -> Result<Vec<String>, CairnDagError> {
    let kind = validate_cairn_agent_kind(Some(agent_kind))?;
    let canonical_repo =
        validate_repo_name(repository).map_err(|msg| CairnDagError::InvalidInput {
            code: "cairn_dag_repository_invalid",
            message: msg,
        })?;
    let valid_change =
        validate_change_id(change_id).map_err(|msg| CairnDagError::InvalidInput {
            code: "cairn_dag_change_invalid",
            message: msg,
        })?;
    let valid_checkout =
        validate_checkout_path(Some(checkout)).map_err(|msg| CairnDagError::InvalidInput {
            code: "cairn_dag_checkout_invalid",
            message: msg,
        })?;
    let checkout_str = valid_checkout
        .ok_or_else(|| CairnDagError::InvalidInput {
            code: "cairn_dag_checkout_invalid",
            message: "checkout path is required".to_owned(),
        })?
        .to_string_lossy()
        .into_owned();

    let agent_exec = match kind {
        "omp" => "exec omp --print --no-pty --approval-mode=yolo \"$4\"",
        "claude" => "exec claude --print --dangerously-skip-permissions -- \"$4\"",
        "codex" => "exec codex exec --sandbox workspace-write --skip-git-repo-check -- \"$4\"",
        "agy" => "exec agy --dangerously-skip-permissions --mode auto --print \"$4\"",
        _ => {
            return Err(CairnDagError::InvalidInput {
                code: "cairn_dag_agent_invalid",
                message: format!("unsupported agent kind {kind:?}"),
            });
        }
    };

    let worktree_slug = format!("{valid_change}-slurm");
    let prompt = format!(
        "Implement Cairn change '{valid_change}' in repository '{canonical_repo}'. Read .cairn/changes/{valid_change}/proposal.md, .cairn/changes/{valid_change}/design.md, and .cairn/changes/{valid_change}/tasks.md, complete all unchecked tasks with tests and verification, and report results."
    );
    let script = format!(
        "H=\"${{HOME:-/tmp}}\"; \
ME=\"$(id -un 2>/dev/null || printf '%s' \"${{USER:-}}\")\"; \
PATH=\"$H/.local/bin:$H/.nix-profile/bin:$H/.gemini/antigravity-cli/bin:$H/.cargo/bin:/etc/profiles/per-user/$ME/bin:/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin${{PATH:+:$PATH}}\"; \
export PATH; \
WT=\"${{ONIX_WORKTREE_ROOT:-$H/.local/state/worktrees}}/$2/$3\"; \
if [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ]; then cd \"$WT\"; \
elif command -v onix-worktree-gc >/dev/null 2>&1 && onix-worktree-gc new --roots \"$1\" \"$2\" \"$3\" >/dev/null 2>&1 && ( [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ] ); then cd \"$WT\"; \
elif ( [ -d \"$1/.git\" ] || [ -f \"$1/.git\" ] ) && mkdir -p \"$(dirname \"$WT\")\" && git -c safe.directory=\"$1\" -C \"$1\" worktree add --detach \"$WT\" HEAD >/dev/null 2>&1 && ( [ -d \"$WT/.git\" ] || [ -f \"$WT/.git\" ] ); then cd \"$WT\"; \
elif [ -d \"$1\" ]; then cd \"$1\"; \
else printf 'kiln-slurm: checkout directory not found: %s\\n' \"$1\" >&2; exit 2; fi; \
command -v {kind} >/dev/null 2>&1 || {{ printf 'kiln-slurm: agent CLI %s not found in PATH=%s\\n' '{kind}' \"$PATH\" >&2; exit 127; }}; \
{agent_exec}"
    );

    Ok(vec![
        "/bin/sh".to_owned(),
        "-eu".to_owned(),
        "-c".to_owned(),
        script,
        "--".to_owned(),
        checkout_str,
        canonical_repo,
        worktree_slug,
        prompt,
    ])
}

/// Pure eligibility predicate for Cairn auto-import into the work ledger.
///
/// Rejects archived changes, proposal-only drafts, and changes whose task
/// checklist is already 100% complete (`cairn_change_tasks_complete`).
#[must_use]
pub const fn is_cairn_change_eligible(
    stage: CairnStage,
    task_done: u32,
    task_total: u32,
    include_incomplete: bool,
) -> bool {
    if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total) {
        return false;
    }
    match stage {
        CairnStage::Ready => true,
        CairnStage::Tasks | CairnStage::Design => include_incomplete,
        CairnStage::Proposal | CairnStage::Archived => false,
    }
}

/// Convert [`CairnStage`] to its canonical snake_case wire string.
#[must_use]
pub const fn cairn_stage_str(stage: CairnStage) -> &'static str {
    match stage {
        CairnStage::Proposal => "proposal",
        CairnStage::Design => "design",
        CairnStage::Tasks => "tasks",
        CairnStage::Ready => "ready",
        CairnStage::Archived => "archived",
    }
}

/// Pure validator for a git commit SHA returned by `git rev-parse --verify HEAD`.
///
/// Accepts 40..=64 ASCII hexadecimal digits (SHA-1 or SHA-256), trimming
/// surrounding whitespace and normalizing to lowercase. Rejects abbreviated
/// SHAs, multi-line strings, non-hex characters, or empty strings.
#[must_use]
pub fn parse_git_head_commit(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < MIN_GIT_COMMIT_HEX_BYTES || trimmed.len() > MAX_GIT_COMMIT_HEX_BYTES {
        return None;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Pure builder converting a validated git commit SHA into a canonical
/// `ExternalRef("git", "commit", sha)`.
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] if `commit_sha` is not a valid full git SHA.
pub fn git_base_ref(commit_sha: &str) -> Result<ExternalRef, CairnDagError> {
    let normalized = parse_git_head_commit(commit_sha).ok_or_else(|| CairnDagError::InvalidInput {
        code: "cairn_git_base_invalid",
        message: format!(
            "git base commit must be {MIN_GIT_COMMIT_HEX_BYTES}..={MAX_GIT_COMMIT_HEX_BYTES} hex characters"
        ),
    })?;
    ExternalRef::new("git", "commit", &normalized).map_err(|err| CairnDagError::InvalidInput {
        code: "cairn_git_base_invalid",
        message: format!("{}: {}", err.code, err.message),
    })
}

fn find_git_binary() -> Option<PathBuf> {
    if let Some(env_path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&env_path) {
            let candidate = dir.join("git");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for fallback in [
        "/run/current-system/sw/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        let candidate = Path::new(fallback).join("git");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Thin shell resolving the exact git `HEAD` commit SHA (`git rev-parse --verify HEAD`)
/// of a local non-symlink checkout directory using read-only git flags.
///
/// Returns `None` cleanly when `checkout` is not a git repository, has an unborn
/// `HEAD` (no commits yet), is unreadable, or `git` is unavailable.
#[must_use]
pub fn resolve_checkout_git_head(checkout: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(checkout).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    let git_bin = find_git_binary()?;
    let safe_dir_arg = format!("safe.directory={}", checkout.to_string_lossy());
    let mut child = Child::new(
        &git_bin,
        checkout,
        GIT_HEAD_RESOLVE_TIMEOUT_MS,
        GIT_HEAD_MAX_OUTPUT_BYTES,
    )
    .env("GIT_OPTIONAL_LOCKS", "0")
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
    .arg("-c")
    .arg(safe_dir_arg)
    .arg("-C")
    .arg(checkout)
    .arg("rev-parse")
    .arg("--verify")
    .arg("HEAD");
    if let Some(path_env) = std::env::var_os("PATH") {
        child = child.env("PATH", path_env);
    }
    let finished = child.run().ok()?.require_success().ok()?;
    let stdout = finished.stdout_text().ok()?;
    parse_git_head_commit(&stdout)
}

/// Pure builder constructing an idempotent [`ImplementationWork`] item for one
/// auto-imported Cairn change using deterministic BLAKE3 work identity
/// (`kiln.cairn-auto-import.v1\0<repo>\0<change_id>`).
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] if `repository`, `change_id`, or `base_commit` is invalid.
pub fn build_cairn_auto_import_work(
    project: &ProjectRecord,
    change: &CairnChangeSummary,
    actor: &str,
    verification_profile: ContentId,
) -> Result<ImplementationWork, CairnDagError> {
    build_cairn_auto_import_work_with_base(project, change, actor, verification_profile, None, 1)
}

/// Pure builder constructing an idempotent [`ImplementationWork`] item for one
/// auto-imported Cairn change with an optional exact git base commit SHA and
/// explicit ledger `revision`.
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] if `base_commit` is malformed or `revision == 0`.
pub fn build_cairn_auto_import_work_with_base(
    project: &ProjectRecord,
    change: &CairnChangeSummary,
    actor: &str,
    verification_profile: ContentId,
    base_commit: Option<&str>,
    revision: u64,
) -> Result<ImplementationWork, CairnDagError> {
    if revision == 0 {
        return Err(CairnDagError::InvalidInput {
            code: "cairn_import_revision",
            message: "work revision must be >= 1".to_owned(),
        });
    }
    let base = base_commit.map(git_base_ref).transpose()?;
    let native_id = deterministic_cairn_auto_import_id(&project.repository, &change.change_id);
    let source_version =
        ContentId::from_blake3_hex(&native_id).map_err(|err| CairnDagError::Internal {
            code: "cairn_import_identity",
            message: format!("{}: {}", err.code, err.message),
        })?;
    let external = ExternalRef::new("kiln", "cairn_auto_import", &native_id).map_err(|err| {
        CairnDagError::Internal {
            code: "cairn_import_identity",
            message: format!("{}: {}", err.code, err.message),
        }
    })?;
    let source_ref = SourceRef {
        kind: WorkSourceKind::CairnArtifact,
        source: external,
        native_id,
        version: source_version,
    };
    let title = truncate_utf8_bytes(&format!("cairn:{}", change.change_id), MAX_TITLE_BYTES);
    let raw_outcome = if change.summary.trim().is_empty() {
        format!("cairn:{}", change.change_id)
    } else {
        format!("cairn:{}: {}", change.change_id, change.summary.trim())
    };
    let requested_outcome = truncate_utf8_bytes(&raw_outcome, MAX_OUTCOME_BYTES);
    let acceptance_statement = truncate_utf8_bytes(&requested_outcome, MAX_OBLIGATION_BYTES);
    let project_slug: String = project.project.chars().take(100).collect();

    Ok(ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision,
        actor: actor.to_owned(),
        repository: project.repository.clone(),
        project: project_slug,
        base,
        title,
        requested_outcome,
        acceptance: vec![AcceptanceObligation {
            id: "cairn_change".to_owned(),
            statement: acceptance_statement,
        }],
        dependencies: Vec::new(),
        permitted_paths: Vec::new(),
        permitted_effects: BTreeSet::from([
            "write_source".to_owned(),
            INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile,
        budget: WorkBudget {
            attempts: DEFAULT_CAIRN_IMPORT_ATTEMPTS,
            minutes_per_attempt: DEFAULT_CAIRN_IMPORT_MINUTES_PER_ATTEMPT,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: DEFAULT_CAIRN_IMPORT_PRIORITY,
        aliases: vec![source_ref],
    })
}

/// Parameters for promoting one validated Cairn change into the work ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CairnPromoteWorkParams<'a> {
    pub change_id: &'a str,
    pub summary: &'a str,
    pub priority: u8,
    pub permitted_paths: Vec<String>,
    pub interactive: bool,
    pub budget_attempts: u8,
    pub base_commit: Option<&'a str>,
    pub revision: u64,
}

/// Pure builder constructing an [`ImplementationWork`] item for
/// `POST /v1/cairn/promote`, binding the checkout's exact git `HEAD` commit
/// when available and sharing the deterministic Cairn canonical key so
/// promoting an already-synced change supersedes cleanly without duplicates.
///
/// # Errors
/// Returns [`CairnDagError::InvalidInput`] on invalid `base_commit`, `priority`,
/// `budget_attempts`, or `revision`.
pub fn build_promoted_cairn_work(
    project: &ProjectRecord,
    params: CairnPromoteWorkParams<'_>,
    actor: &str,
    verification_profile: ContentId,
) -> Result<ImplementationWork, CairnDagError> {
    if params.revision == 0 {
        return Err(CairnDagError::InvalidInput {
            code: "cairn_promote_revision",
            message: "work revision must be >= 1".to_owned(),
        });
    }
    if params.priority == 0 {
        return Err(CairnDagError::InvalidInput {
            code: "work_priority_invalid",
            message: "priority must be between 1 and 255".to_owned(),
        });
    }
    if params.budget_attempts == 0 || params.budget_attempts > kiln_impl_core::MAX_ATTEMPTS_BOUND {
        return Err(CairnDagError::InvalidInput {
            code: "work_budget_invalid",
            message: format!(
                "budget_attempts must be between 1 and {}",
                kiln_impl_core::MAX_ATTEMPTS_BOUND
            ),
        });
    }
    let base = params.base_commit.map(git_base_ref).transpose()?;
    let native_id = deterministic_cairn_auto_import_id(&project.repository, params.change_id);
    let source_version =
        ContentId::from_blake3_hex(&native_id).map_err(|err| CairnDagError::Internal {
            code: "cairn_promote_identity",
            message: format!("{}: {}", err.code, err.message),
        })?;
    let external = ExternalRef::new("kiln", "cairn_auto_import", &native_id).map_err(|err| {
        CairnDagError::Internal {
            code: "cairn_promote_identity",
            message: format!("{}: {}", err.code, err.message),
        }
    })?;
    let source_ref = SourceRef {
        kind: WorkSourceKind::CairnArtifact,
        source: external,
        native_id,
        version: source_version,
    };
    let title = truncate_utf8_bytes(&format!("cairn:{}", params.change_id), MAX_TITLE_BYTES);
    let raw_outcome = if params.summary.trim().is_empty() {
        format!("cairn:{}", params.change_id)
    } else {
        format!("cairn:{}: {}", params.change_id, params.summary.trim())
    };
    let requested_outcome = truncate_utf8_bytes(&raw_outcome, MAX_OUTCOME_BYTES);
    let acceptance_statement = truncate_utf8_bytes(&requested_outcome, MAX_OBLIGATION_BYTES);
    let project_slug: String = project.project.chars().take(100).collect();
    let mut permitted_effects = BTreeSet::from(["write_source".to_owned()]);
    if params.interactive {
        permitted_effects.insert(INTERACTIVE_AGENT_EFFECT.to_owned());
    }

    Ok(ImplementationWork {
        schema: IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: params.revision,
        actor: actor.to_owned(),
        repository: project.repository.clone(),
        project: project_slug,
        base,
        title,
        requested_outcome,
        acceptance: vec![AcceptanceObligation {
            id: "cairn_change".to_owned(),
            statement: acceptance_statement,
        }],
        dependencies: Vec::new(),
        permitted_paths: params.permitted_paths,
        permitted_effects,
        verification_profile,
        budget: WorkBudget {
            attempts: params.budget_attempts,
            minutes_per_attempt: DEFAULT_CAIRN_PROMOTE_MINUTES_PER_ATTEMPT,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: params.priority,
        aliases: vec![source_ref],
    })
}

/// Promote one validated Cairn change into `implementer`'s durable `WorkLedger`,
/// resolving the checkout's exact git `HEAD` commit as `base` when available.
///
/// # Errors
/// Returns [`CairnDagError`] if actor enrollment, work construction, or ledger admission fails.
#[allow(clippy::too_many_arguments)]
pub fn promote_cairn_change_work(
    project: &ProjectRecord,
    change_id: &str,
    summary: &str,
    priority: u8,
    permitted_paths: Vec<String>,
    interactive: bool,
    budget_attempts: u8,
    implementer: &mut Implementer,
    enrolled_actors: &BTreeSet<String>,
    caller_actor: &str,
) -> Result<(ContentId, AdmissionDecision, ImplementationWork), CairnDagError> {
    let checkout_head = project
        .checkout
        .as_deref()
        .and_then(resolve_checkout_git_head);
    let ledger = implementer.work().map_err(|err| CairnDagError::Internal {
        code: "cairn_promote_store",
        message: err,
    })?;
    let verification_profile = ledger
        .current()
        .find(|existing| existing.repository == project.repository)
        .map(|existing| existing.verification_profile.clone())
        .unwrap_or_else(default_cairn_verification_profile);
    let actor = resolve_enrolled_actor(enrolled_actors, caller_actor)?;

    let probe = build_promoted_cairn_work(
        project,
        CairnPromoteWorkParams {
            change_id,
            summary,
            priority,
            permitted_paths: permitted_paths.clone(),
            interactive,
            budget_attempts,
            base_commit: checkout_head.as_deref(),
            revision: 1,
        },
        &actor,
        verification_profile.clone(),
    )?;
    let canonical_key = probe
        .canonical_key()
        .map_err(|diag| CairnDagError::InvalidInput {
            code: "work_invalid",
            message: format!("{}: {}", diag.code, diag.message),
        })?;
    let existing = ledger.get(&canonical_key);
    let work = match existing {
        Some(prev) => {
            // If identical at prev.revision, keep revision so admission is idempotent;
            // otherwise bump revision + 1 so the promoted settings & git base supersede cleanly.
            let at_same_rev = build_promoted_cairn_work(
                project,
                CairnPromoteWorkParams {
                    change_id,
                    summary,
                    priority,
                    permitted_paths: permitted_paths.clone(),
                    interactive,
                    budget_attempts,
                    base_commit: checkout_head.as_deref(),
                    revision: prev.revision,
                },
                &actor,
                verification_profile.clone(),
            )?;
            let same_identity = prev.identity().ok() == at_same_rev.identity().ok();
            if same_identity {
                at_same_rev
            } else {
                build_promoted_cairn_work(
                    project,
                    CairnPromoteWorkParams {
                        change_id,
                        summary,
                        priority,
                        permitted_paths,
                        interactive,
                        budget_attempts,
                        base_commit: checkout_head.as_deref(),
                        revision: prev.revision.saturating_add(1),
                    },
                    &actor,
                    verification_profile,
                )?
            }
        }
        None => probe,
    };

    let work_id = work
        .identity()
        .map_err(|diag| CairnDagError::InvalidInput {
            code: "work_invalid",
            message: format!("{}: {}", diag.code, diag.message),
        })?;
    let decision = implementer.admit(&work, None).map_err(|err| {
        if err.contains("implementation_unenrolled")
            || err.contains("work_invalid")
            || err.contains("permitted_path")
        {
            CairnDagError::InvalidInput {
                code: "work_invalid",
                message: err,
            }
        } else {
            CairnDagError::Internal {
                code: "cairn_promote_store",
                message: err,
            }
        }
    })?;
    Ok((work_id, decision, work))
}

/// Idempotently import eligible active Cairn changes for one enrolled project
/// into `implementer`'s durable `WorkLedger`.
///
/// Repeated sweeps NEVER duplicate existing work items because each change uses
/// a deterministic BLAKE3 canonical key (`kiln.cairn-auto-import.v1 || repo || change_id`).
///
/// # Errors
/// Returns [`CairnDagError`] if listing Cairn changes or reading the work ledger fails.
pub fn sync_project_cairns(
    project: &ProjectRecord,
    implementer: &mut Implementer,
    enrolled_actors: &BTreeSet<String>,
    caller_actor: &str,
    include_incomplete: bool,
    now_ms: u64,
) -> Result<CairnAutoImportSummaryDto, CairnDagError> {
    let mut summary = CairnAutoImportSummaryDto {
        repository: project.repository.clone(),
        imported: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        total_scanned: 0,
        imported_at_ms: now_ms,
    };

    if !project.enabled {
        return Ok(summary);
    }
    let Some(checkout) = project.checkout.as_deref() else {
        return Ok(summary);
    };
    let changes_dir = checkout.join(".cairn").join("changes");
    let has_changes_dir = fs::symlink_metadata(&changes_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir());
    if !has_changes_dir {
        return Ok(summary);
    }

    let (changes, _) = list_changes(
        std::slice::from_ref(project),
        Some(&project.repository),
        false,
    )?;
    summary.total_scanned = changes.len();
    if changes.is_empty() {
        return Ok(summary);
    }

    // Observed-mode projects are not enrolled in ImplementationWork dispatch; skip cleanly.
    if project.mode != ProjectMode::Dispatchable {
        for change in changes {
            summary.skipped.push(change.change_id);
        }
        return Ok(summary);
    }

    let ledger = implementer.work().map_err(|err| CairnDagError::Internal {
        code: "cairn_import_store",
        message: err,
    })?;
    let mut existing_by_key: BTreeMap<String, (u64, bool)> = ledger
        .current()
        .filter_map(|work| {
            let key = work.canonical_key().ok()?.as_str().to_owned();
            let has_git_base = crate::dispatch::git_base(work).is_some();
            Some((key, (work.revision, has_git_base)))
        })
        .collect();
    let verification_profile = ledger
        .current()
        .find(|existing| existing.repository == project.repository)
        .map(|existing| existing.verification_profile.clone())
        .unwrap_or_else(default_cairn_verification_profile);

    let actor = resolve_enrolled_actor(enrolled_actors, caller_actor)?;
    let checkout_head = resolve_checkout_git_head(checkout);

    for change in &changes {
        if change.archived
            || !is_cairn_change_eligible(
                change.stage,
                change.task_done,
                change.task_total,
                include_incomplete,
            )
        {
            summary.skipped.push(change.change_id.clone());
            continue;
        }
        let probe = build_cairn_auto_import_work_with_base(
            project,
            change,
            &actor,
            verification_profile.clone(),
            checkout_head.as_deref(),
            1,
        )?;
        let canonical_key = match probe.canonical_key() {
            Ok(key) => key.as_str().to_owned(),
            Err(diag) => {
                summary.failed.push(format!(
                    "{}: {}: {}",
                    change.change_id, diag.code, diag.message
                ));
                continue;
            }
        };
        let work = match existing_by_key.get(&canonical_key).copied() {
            None => probe,
            Some((existing_rev, false)) if checkout_head.is_some() => {
                // Heal previously imported work that lacked an exact git base commit
                // by superseding it once with the checkout's resolved HEAD commit.
                build_cairn_auto_import_work_with_base(
                    project,
                    change,
                    &actor,
                    verification_profile.clone(),
                    checkout_head.as_deref(),
                    existing_rev.saturating_add(1),
                )?
            }
            Some(_) => {
                summary.skipped.push(change.change_id.clone());
                continue;
            }
        };
        let has_base = work.base.is_some();
        match implementer.admit(&work, None) {
            Ok(AdmissionDecision::Admitted { .. } | AdmissionDecision::Superseded { .. }) => {
                existing_by_key.insert(canonical_key, (work.revision, has_base));
                summary.imported.push(change.change_id.clone());
            }
            Ok(AdmissionDecision::Duplicate { .. } | AdmissionDecision::Stale { .. }) => {
                existing_by_key.insert(canonical_key, (work.revision, has_base));
                summary.skipped.push(change.change_id.clone());
            }
            Err(err) => {
                summary.failed.push(format!("{}: {err}", change.change_id));
            }
        }
    }

    Ok(summary)
}

/// Sweep all enabled enrolled projects with a `.cairn/changes/` directory and
/// idempotently import their eligible active changes into `implementer`.
///
/// # Errors
/// Returns [`CairnDagError`] if listing projects fails.
pub fn sync_all_enrolled_cairns(
    projects: &ProjectRegistry,
    implementer: &mut Implementer,
    enrolled_actors: &BTreeSet<String>,
    caller_actor: &str,
    include_incomplete: bool,
    now_ms: u64,
) -> Result<ProjectsSyncCairnsResponse, CairnDagError> {
    let all = projects.list()?;
    let mut summaries = Vec::new();
    let mut total_imported = 0usize;
    let mut total_skipped = 0usize;
    let mut total_failed = 0usize;

    for project in &all {
        if !project.enabled {
            continue;
        }
        let Some(checkout) = project.checkout.as_deref() else {
            continue;
        };
        let changes_dir = checkout.join(".cairn").join("changes");
        if !fs::symlink_metadata(&changes_dir)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
        {
            continue;
        }
        let summary = sync_project_cairns(
            project,
            implementer,
            enrolled_actors,
            caller_actor,
            include_incomplete,
            now_ms,
        )?;
        total_imported = total_imported.saturating_add(summary.imported.len());
        total_skipped = total_skipped.saturating_add(summary.skipped.len());
        total_failed = total_failed.saturating_add(summary.failed.len());
        summaries.push(summary);
    }

    Ok(ProjectsSyncCairnsResponse {
        summaries,
        total_imported,
        total_skipped,
        total_failed,
    })
}

/// Plan and optionally launch a Slurm coding-agent DAG wave for one enrolled
/// project's active Cairn changes in topological order.
///
/// - When `req.dry_run == true`, validates every input, plans the topological
///   DAG order, validates command construction, and returns planned nodes with
///   simulated `afterok:<parent_change_id>` dependencies WITHOUT invoking `sbatch`.
/// - When `req.dry_run == false`, submits each non-completed change in
///   topological order via [`SlurmClusterBridge::submit_job`], chaining parent
///   numeric Slurm job IDs with `--dependency=afterok:<parent_ids>` and setting
///   `--chdir=<checkout>`.
///
/// # Errors
/// Returns [`CairnDagError`] on unknown/invalid project, missing checkout,
/// invalid agent kind or resource bounds, missing `root_change_id`, dependency
/// cycle, unconfigured Slurm (live launch), or `sbatch` failure.
pub fn launch_slurm_cairn_dag(
    projects: &ProjectRegistry,
    slurm: &SlurmClusterBridge,
    req: &SlurmCairnDagLaunchRequest,
    actor: &str,
    now_ms: u64,
) -> Result<SlurmCairnDagLaunchResponse, CairnDagError> {
    let agent_kind = validate_cairn_agent_kind(req.agent_kind.as_deref())?;
    let project = projects.get(&req.repository)?;
    let checkout = project
        .checkout
        .as_deref()
        .ok_or_else(|| CairnDagError::InvalidInput {
            code: "cairn_checkout_missing",
            message: format!(
                "project `{}` has no configured local checkout path",
                project.repository
            ),
        })?;
    let (changes, _) = list_changes(
        std::slice::from_ref(&project),
        Some(&project.repository),
        false,
    )?;
    let ordered = match plan_cairn_dag_order(&changes, req.root_change_id.as_deref()) {
        Ok(ordered) => ordered,
        Err(CairnDagError::NotFound { code, message }) => {
            if let Some(raw_root) = req.root_change_id.as_deref()
                && let Ok(valid_root) = validate_change_id(raw_root)
                && get_detail(&project, &valid_root, true).is_ok()
            {
                return Err(CairnDagError::InvalidInput {
                    code: "cairn_dag_root_archived",
                    message: format!(
                        "cairn change `{valid_root}` is archived and cannot be launched"
                    ),
                });
            }
            return Err(CairnDagError::NotFound { code, message });
        }
        Err(err) => return Err(err),
    };
    if ordered.is_empty() {
        return Err(CairnDagError::InvalidInput {
            code: "cairn_dag_empty",
            message: format!(
                "repository `{}` has no active cairn changes to launch",
                project.repository
            ),
        });
    }
    if !req.dry_run
        && ordered.iter().all(|change| {
            kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(
                change.task_done,
                change.task_total,
            )
        })
    {
        return Err(CairnDagError::InvalidInput {
            code: "cairn_dag_no_launchable_changes",
            message: format!(
                "all {} active cairn changes in `{}` already have completed tasks",
                ordered.len(),
                project.repository
            ),
        });
    }

    let (partition, cpus, memory_mb, time_limit_minutes) = resolve_dag_resources(slurm, req)?;

    let ordered_ids: Vec<String> = ordered.iter().map(|c| c.change_id.clone()).collect();
    let wave_id =
        deterministic_cairn_wave_id(&project.repository, agent_kind, &ordered_ids, now_ms);

    let mut nodes = Vec::with_capacity(ordered.len());
    let mut submitted_count = 0usize;
    let mut skipped_count = 0usize;
    // Maps each visited change_id -> active Slurm job IDs (live) or active change IDs (dry_run)
    // that downstream dependents must wait for (propagating through skipped intermediate nodes).
    let mut active_dep_tokens: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for change in ordered {
        let stage = cairn_stage_str(change.stage).to_owned();
        let mut resolved_parents = Vec::new();
        let mut seen_parents = BTreeSet::new();
        for dep in &change.depends_on {
            if let Some(tokens) = active_dep_tokens.get(dep) {
                for tok in tokens {
                    if seen_parents.insert(tok.clone()) {
                        resolved_parents.push(tok.clone());
                    }
                }
            }
        }

        if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(
            change.task_done,
            change.task_total,
        ) {
            skipped_count = skipped_count.saturating_add(1);
            active_dep_tokens.insert(change.change_id.clone(), resolved_parents);
            nodes.push(SlurmCairnDagNodeDto {
                change_id: change.change_id,
                stage,
                depends_on: change.depends_on,
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr: None,
                skipped_reason: Some("all_tasks_completed".to_owned()),
            });
            continue;
        }

        if resolved_parents.len() > MAX_SLURM_DEPENDS_ON_JOBS {
            return Err(CairnDagError::InvalidInput {
                code: "slurm_dependency_invalid",
                message: format!(
                    "cairn change `{}` has {} active parent jobs (max {MAX_SLURM_DEPENDS_ON_JOBS})",
                    change.change_id,
                    resolved_parents.len()
                ),
            });
        }

        let command = build_cairn_agent_command(
            agent_kind,
            &project.repository,
            &change.change_id,
            checkout,
        )?;
        let dependency_expr = (!resolved_parents.is_empty())
            .then(|| format!("afterok:{}", resolved_parents.join(":")));

        if req.dry_run {
            active_dep_tokens.insert(change.change_id.clone(), vec![change.change_id.clone()]);
            nodes.push(SlurmCairnDagNodeDto {
                change_id: change.change_id,
                stage,
                depends_on: change.depends_on,
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr,
                skipped_reason: None,
            });
            continue;
        }

        let job_label: String = format!("cairn-{}", change.change_id)
            .chars()
            .take(MAX_SLURM_JOB_LABEL_BYTES)
            .collect();

        let submit_req = SlurmSubmitRequest {
            partition: partition.clone(),
            cpus,
            memory_mb,
            gpus: 0,
            time_limit_minutes,
            command,
            work_id: None,
            tenant: None,
            job_label: Some(job_label),
            expected_rv: None,
            depends_on_job_ids: resolved_parents,
            working_dir: Some(checkout.to_string_lossy().into_owned()),
            repository: Some(project.repository.clone()),
            change_id: Some(change.change_id.clone()),
        };

        let submitted = slurm.submit_job(&submit_req, actor, now_ms)?;
        let numeric_job_id = submitted
            .external_ref
            .strip_prefix("slurm:")
            .unwrap_or(submitted.external_ref.as_str())
            .to_owned();
        active_dep_tokens.insert(change.change_id.clone(), vec![numeric_job_id.clone()]);
        submitted_count = submitted_count.saturating_add(1);
        nodes.push(SlurmCairnDagNodeDto {
            change_id: change.change_id,
            stage,
            depends_on: change.depends_on,
            slurm_job_id: Some(numeric_job_id),
            correlation_id: Some(submitted.correlation_id),
            dependency_expr,
            skipped_reason: None,
        });
    }

    log::info(
        "slurm.cairn_dag_launched",
        json!({
            "actor": actor,
            "wave_id": wave_id,
            "repository": project.repository,
            "agent_kind": agent_kind,
            "partition": partition,
            "dry_run": req.dry_run,
            "submitted_count": submitted_count,
            "skipped_count": skipped_count,
            "total_nodes": nodes.len(),
        }),
    );

    Ok(SlurmCairnDagLaunchResponse {
        wave_id,
        repository: project.repository,
        agent_kind: agent_kind.to_owned(),
        partition,
        dry_run: req.dry_run,
        submitted_count,
        skipped_count,
        nodes,
    })
}

fn resolve_dag_resources(
    slurm: &SlurmClusterBridge,
    req: &SlurmCairnDagLaunchRequest,
) -> Result<(String, u32, u64, u32), CairnDagError> {
    if let Some(cfg) = slurm.config()
        && cfg.enabled
    {
        let partition = req
            .partition
            .clone()
            .unwrap_or_else(|| cfg.default_partition.clone());
        if !cfg
            .allowed_partitions
            .iter()
            .any(|allowed| allowed == &partition)
        {
            return Err(CairnDagError::InvalidInput {
                code: "slurm_partition_denied",
                message: format!("partition {partition:?} is not in allowed_partitions"),
            });
        }
        let cpus = req
            .cpus
            .unwrap_or_else(|| DEFAULT_CAIRN_DAG_CPUS.min(cfg.max_cpus));
        if cpus == 0 || cpus > cfg.max_cpus {
            return Err(CairnDagError::InvalidInput {
                code: "slurm_cpus_invalid",
                message: format!("cpus must lie within 1..={}", cfg.max_cpus),
            });
        }
        let memory_mb = req
            .memory_mb
            .unwrap_or_else(|| DEFAULT_CAIRN_DAG_MEMORY_MB.min(cfg.max_memory_mb));
        if memory_mb < MIN_SLURM_MEMORY_MB || memory_mb > cfg.max_memory_mb {
            return Err(CairnDagError::InvalidInput {
                code: "slurm_memory_invalid",
                message: format!(
                    "memory_mb must lie within {MIN_SLURM_MEMORY_MB}..={}",
                    cfg.max_memory_mb
                ),
            });
        }
        let time_limit_minutes = req.time_limit_minutes.unwrap_or_else(|| {
            DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES.min(cfg.max_time_limit_minutes)
        });
        if time_limit_minutes == 0 || time_limit_minutes > cfg.max_time_limit_minutes {
            return Err(CairnDagError::InvalidInput {
                code: "slurm_time_limit_invalid",
                message: format!(
                    "time_limit_minutes must lie within 1..={}",
                    cfg.max_time_limit_minutes
                ),
            });
        }
        return Ok((partition, cpus, memory_mb, time_limit_minutes));
    }

    if !req.dry_run {
        return Err(CairnDagError::NotConfigured {
            code: "slurm_not_configured",
            message: "slurm cluster integration is not configured or enabled".to_owned(),
        });
    }

    let partition = req
        .partition
        .clone()
        .unwrap_or_else(|| DEFAULT_DRY_RUN_PARTITION.to_owned());
    let partition_ok = !partition.is_empty()
        && partition.len() <= MAX_SLURM_PARTITION_BYTES
        && partition
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !partition_ok {
        return Err(CairnDagError::InvalidInput {
            code: "slurm_partition_denied",
            message: format!("partition {partition:?} is invalid"),
        });
    }
    let cpus = req.cpus.unwrap_or(DEFAULT_CAIRN_DAG_CPUS);
    if cpus == 0 || cpus > MAX_SLURM_CPUS_LIMIT {
        return Err(CairnDagError::InvalidInput {
            code: "slurm_cpus_invalid",
            message: format!("cpus must lie within 1..={MAX_SLURM_CPUS_LIMIT}"),
        });
    }
    let memory_mb = req.memory_mb.unwrap_or(DEFAULT_CAIRN_DAG_MEMORY_MB);
    if !(MIN_SLURM_MEMORY_MB..=MAX_SLURM_MEMORY_MB_LIMIT).contains(&memory_mb) {
        return Err(CairnDagError::InvalidInput {
            code: "slurm_memory_invalid",
            message: format!(
                "memory_mb must lie within {MIN_SLURM_MEMORY_MB}..={MAX_SLURM_MEMORY_MB_LIMIT}"
            ),
        });
    }
    let time_limit_minutes = req
        .time_limit_minutes
        .unwrap_or(DEFAULT_CAIRN_DAG_TIME_LIMIT_MINUTES);
    if time_limit_minutes == 0 || time_limit_minutes > MAX_SLURM_TIME_LIMIT_MINUTES {
        return Err(CairnDagError::InvalidInput {
            code: "slurm_time_limit_invalid",
            message: format!(
                "time_limit_minutes must lie within 1..={MAX_SLURM_TIME_LIMIT_MINUTES}"
            ),
        });
    }
    Ok((partition, cpus, memory_mb, time_limit_minutes))
}

fn resolve_enrolled_actor(
    actors: &BTreeSet<String>,
    caller_actor: &str,
) -> Result<String, CairnDagError> {
    if actors.contains(caller_actor) {
        return Ok(caller_actor.to_owned());
    }
    if actors.contains("operator") {
        return Ok("operator".to_owned());
    }
    actors
        .iter()
        .next()
        .cloned()
        .ok_or_else(|| CairnDagError::InvalidInput {
            code: "implementation_unenrolled",
            message: "no enrolled actor is configured".to_owned(),
        })
}

fn default_cairn_verification_profile() -> ContentId {
    let hex = blake3::hash(b"kiln.operator.verification-profile.v1")
        .to_hex()
        .to_string();
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
}

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    value.get(..end).unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use kiln_impl_core::Enrollment;

    use super::*;
    use crate::config::{FleetConfig, SlurmFleetConfig};
    use crate::projects::ProjectSource;
    use crate::slurm::{SlurmCommandOutput, SlurmCommandRunner};

    fn summary(id: &str, stage: CairnStage, archived: bool, deps: &[&str]) -> CairnChangeSummary {
        CairnChangeSummary {
            repository: "onixresearch/kiln".to_owned(),
            change_id: id.to_owned(),
            stage,
            archived,
            has_proposal: true,
            has_design: matches!(
                stage,
                CairnStage::Design | CairnStage::Tasks | CairnStage::Ready
            ),
            has_tasks: matches!(stage, CairnStage::Tasks | CairnStage::Ready),
            task_done: 0,
            task_total: if stage == CairnStage::Ready { 2 } else { 0 },
            tasks_complete: false,
            launchable: !archived,
            launch_block_reason: archived.then(|| "archived".to_owned()),
            depends_on: deps.iter().map(|s| (*s).to_owned()).collect(),
            summary: format!("Summary for {id}"),
            updated_ms: 1_000,
        }
    }

    #[test]
    fn plan_cairn_dag_order_handles_diamond_root_filter_archived_and_cycles() {
        // Diamond DAG: a -> {b, c} -> d, plus unrelated e and archived x.
        let changes = vec![
            summary("d", CairnStage::Ready, false, &["c", "b"]),
            summary("c", CairnStage::Ready, false, &["a"]),
            summary("b", CairnStage::Ready, false, &["a"]),
            summary("a", CairnStage::Ready, false, &[]),
            summary("e", CairnStage::Ready, false, &[]),
            summary("x", CairnStage::Archived, true, &[]),
        ];

        // Full DAG: archived `x` excluded; lexicographical tie-breaking yields a, b, c, d, e
        // (Wait: both `a` and `e` have in_degree=0, so `a` pops first, making `b` and `c` ready;
        // lexicographically `b` < `c` < `e`, then `d` < `e` -> a, b, c, d, e).
        let full = plan_cairn_dag_order(&changes, None).unwrap_or_else(|e| unreachable!("{e:?}"));
        let full_ids: Vec<&str> = full.iter().map(|c| c.change_id.as_str()).collect();
        assert_eq!(full_ids, vec!["a", "b", "c", "d", "e"]);
        assert!(!full_ids.contains(&"x"));

        // Subgraph rooted at `c` includes only `a` -> `c`.
        let sub =
            plan_cairn_dag_order(&changes, Some("c")).unwrap_or_else(|e| unreachable!("{e:?}"));
        let sub_ids: Vec<&str> = sub.iter().map(|c| c.change_id.as_str()).collect();
        assert_eq!(sub_ids, vec!["a", "c"]);

        // Subgraph rooted at `d` excludes unrelated `e`.
        let diamond =
            plan_cairn_dag_order(&changes, Some("d")).unwrap_or_else(|e| unreachable!("{e:?}"));
        let diamond_ids: Vec<&str> = diamond.iter().map(|c| c.change_id.as_str()).collect();
        assert_eq!(diamond_ids, vec!["a", "b", "c", "d"]);

        // Negative: unknown root returns NotFound; archived root also returns NotFound.
        assert_eq!(
            plan_cairn_dag_order(&changes, Some("missing"))
                .err()
                .map(|e| (e.status(), e.code())),
            Some((404, "cairn_dag_root_not_found"))
        );
        assert_eq!(
            plan_cairn_dag_order(&changes, Some("x"))
                .err()
                .map(|e| (e.status(), e.code())),
            Some((404, "cairn_dag_root_not_found"))
        );

        // Negative: cycle rejected fail-closed with cycle member names.
        let cyclic = vec![
            summary("alpha", CairnStage::Ready, false, &["beta"]),
            summary("beta", CairnStage::Ready, false, &["gamma"]),
            summary("gamma", CairnStage::Ready, false, &["alpha"]),
        ];
        let err = plan_cairn_dag_order(&cyclic, None)
            .err()
            .unwrap_or_else(|| unreachable!("expected cycle error"));
        assert_eq!(err.status(), 409);
        assert_eq!(err.code(), "cairn_dag_cycle");
        assert!(err.message().contains("alpha"));
        assert!(err.message().contains("beta"));
        assert!(err.message().contains("gamma"));
    }

    #[test]
    fn build_cairn_agent_command_allowlists_agents_and_is_injection_free() {
        let checkout = Path::new("/srv/repos/kiln");
        for kind in ALLOWED_CAIRN_AGENT_KINDS {
            let argv =
                build_cairn_agent_command(kind, "OnixResearch/Kiln", "add-feature", checkout)
                    .unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(argv.first().map(String::as_str), Some("/bin/sh"));
            assert!(
                argv.iter()
                    .all(|a| !a.is_empty() && !a.chars().any(char::is_control))
            );
            assert!(argv.iter().any(|a| a == "onixresearch/kiln"));
            assert!(argv.iter().any(|a| a == "add-feature-slurm"));
            assert!(
                argv.last()
                    .is_some_and(|p| p.contains(".cairn/changes/add-feature/proposal.md"))
            );
        }

        // Negative: unknown / arbitrary shell commands rejected fail-closed.
        for bad in ["bash", "rm -rf /", "", "python3", "omp; id"] {
            assert_eq!(
                build_cairn_agent_command(bad, "onixresearch/kiln", "add-feature", checkout)
                    .err()
                    .map(|e| e.code()),
                Some("cairn_dag_agent_invalid"),
                "expected rejection for agent={bad:?}"
            );
        }
    }

    fn write_cairn_change(
        checkout: &Path,
        change_id: &str,
        stage: CairnStage,
        deps: &[&str],
        all_done: bool,
    ) {
        let dir = checkout.join(".cairn").join("changes").join(change_id);
        fs::create_dir_all(&dir).unwrap_or_else(|e| unreachable!("{e}"));
        fs::write(
            dir.join("proposal.md"),
            format!("# Proposal: {change_id}\n\nImplement {change_id}.\n"),
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        if matches!(
            stage,
            CairnStage::Design | CairnStage::Tasks | CairnStage::Ready
        ) {
            fs::write(dir.join("design.md"), format!("# Design: {change_id}\n"))
                .unwrap_or_else(|e| unreachable!("{e}"));
        }
        if matches!(stage, CairnStage::Tasks | CairnStage::Ready) {
            let tasks = if stage == CairnStage::Ready {
                if all_done {
                    "- [x] Task one\n- [x] Task two\n"
                } else {
                    "- [x] Task one\n- [ ] Task two\n"
                }
            } else {
                "Notes without checklist items yet.\n"
            };
            fs::write(dir.join("tasks.md"), tasks).unwrap_or_else(|e| unreachable!("{e}"));
        }
        if !deps.is_empty() {
            let deps_json = serde_json::json!({ "depends_on": deps }).to_string();
            fs::write(dir.join("dependencies.json"), deps_json)
                .unwrap_or_else(|e| unreachable!("{e}"));
        }
    }

    #[test]
    fn sync_project_cairns_imports_idempotently_and_honors_include_incomplete() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let checkout = dir.path().join("repo");
        write_cairn_change(&checkout, "ready-a", CairnStage::Ready, &[], false);
        write_cairn_change(&checkout, "design-b", CairnStage::Design, &[], false);
        write_cairn_change(&checkout, "proposal-c", CairnStage::Proposal, &[], false);

        let project = ProjectRecord {
            repository: "onixresearch/kiln".to_owned(),
            project: "kiln".to_owned(),
            checkout: Some(checkout),
            mode: ProjectMode::Dispatchable,
            source: ProjectSource::Dynamic,
            enabled: true,
            cairn_detected: true,
            added_at_ms: 1_000,
        };
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let db = dir.path().join("impl.sqlite");
        let actors = enrollment.actors.clone();
        let mut implementer =
            Implementer::open(&db, enrollment).unwrap_or_else(|e| unreachable!("{e}"));

        // First sweep (include_incomplete = false): imports only ready-a.
        let first = sync_project_cairns(
            &project,
            &mut implementer,
            &actors,
            "operator",
            false,
            5_000,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(first.total_scanned, 3);
        assert_eq!(first.imported, vec!["ready-a"]);
        assert_eq!(first.skipped, vec!["design-b", "proposal-c"]);
        assert!(first.failed.is_empty());

        // Second sweep (idempotency): ready-a is skipped, zero duplicates added.
        let second = sync_project_cairns(
            &project,
            &mut implementer,
            &actors,
            "operator",
            false,
            6_000,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(second.imported.is_empty());
        assert_eq!(second.skipped, vec!["design-b", "proposal-c", "ready-a"]);
        assert_eq!(
            implementer
                .work()
                .unwrap_or_else(|e| unreachable!("{e}"))
                .current()
                .count(),
            1
        );

        // Third sweep (include_incomplete = true): imports design-b, still skips ready-a and proposal-c.
        let third =
            sync_project_cairns(&project, &mut implementer, &actors, "operator", true, 7_000)
                .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(third.imported, vec!["design-b"]);
        assert_eq!(third.skipped, vec!["proposal-c", "ready-a"]);
        assert_eq!(
            implementer
                .work()
                .unwrap_or_else(|e| unreachable!("{e}"))
                .current()
                .count(),
            2
        );
    }

    #[derive(Debug)]
    struct SequentialMockSlurm {
        next_id: AtomicU64,
        recorded_sbatch: Mutex<Vec<Vec<String>>>,
    }

    impl SequentialMockSlurm {
        fn new(start: u64) -> Self {
            Self {
                next_id: AtomicU64::new(start),
                recorded_sbatch: Mutex::new(Vec::new()),
            }
        }
    }

    impl SlurmCommandRunner for SequentialMockSlurm {
        fn run(
            &self,
            program: &Path,
            args: &[String],
            _current_dir: &Path,
            _stdin: Option<&[u8]>,
        ) -> Result<SlurmCommandOutput, String> {
            let bin = program
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            match bin {
                "sinfo" => Ok(SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: "cpu|up|0/4/0/4|0/64/0/64|infinite|(null)\n".to_owned(),
                    stderr: String::new(),
                }),
                "squeue" => Ok(SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                }),
                "sbatch" => {
                    if let Ok(mut guard) = self.recorded_sbatch.lock() {
                        guard.push(args.to_vec());
                    }
                    let id = self.next_id.fetch_add(1, Ordering::SeqCst);
                    Ok(SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: format!("{id};test-cluster\n"),
                        stderr: String::new(),
                    })
                }
                other => Err(format!("unexpected binary {other}")),
            }
        }
    }

    fn test_registry_and_bridge(
        dir: &Path,
        checkout: &Path,
        runner: Arc<SequentialMockSlurm>,
    ) -> (ProjectRegistry, SlurmClusterBridge) {
        let db = dir.join("impl.sqlite");
        let enroll_path = dir.join("enrollment.json");
        let inv_path = dir.join("inventory.json");
        let slurm_work = dir.join("slurm-work");
        fs::create_dir_all(&slurm_work).unwrap_or_else(|e| unreachable!("{e}"));

        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let cfg_json = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "coord",
            "listen": ["127.0.0.1:0"],
            "peers": {},
            "operators": ["coord"],
            "tailscale": "/bin/true",
            "implementer": { "database": db, "enrollment": enroll_path },
            "inventory": inv_path,
            "dispatch": { "enabled": false, "kinds": [] },
        });
        let config = FleetConfig::from_json(cfg_json.to_string().as_bytes())
            .unwrap_or_else(|e| unreachable!("{e}"));
        let registry =
            ProjectRegistry::load(&config, &enrollment).unwrap_or_else(|e| unreachable!("{e}"));
        registry
            .enroll(
                "onixresearch/kiln",
                Some("kiln"),
                Some(checkout),
                ProjectMode::Dispatchable,
                1_000,
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let slurm_cfg = SlurmFleetConfig {
            enabled: true,
            cluster: "test-cluster".to_owned(),
            default_partition: "cpu".to_owned(),
            allowed_partitions: vec!["cpu".to_owned()],
            account: None,
            qos: None,
            sbatch: PathBuf::from("/usr/bin/sbatch"),
            squeue: PathBuf::from("/usr/bin/squeue"),
            scancel: PathBuf::from("/usr/bin/scancel"),
            sacct: PathBuf::from("/usr/bin/sacct"),
            sinfo: PathBuf::from("/usr/bin/sinfo"),
            work_dir: slurm_work,
            max_cpus: 32,
            max_memory_mb: 65_536,
            max_gpus: 0,
            max_time_limit_minutes: 1_440,
            max_in_flight: 16,
            gres_gpu_prefix: None,
        };
        let bridge =
            SlurmClusterBridge::with_runner(Some(slurm_cfg), runner as Arc<dyn SlurmCommandRunner>);
        (registry, bridge)
    }

    #[test]
    fn launch_slurm_cairn_dag_supports_dry_run_and_real_afterok_chaining() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let checkout = dir.path().join("repo");
        // base -> child, plus done-node (100% completed -> skipped).
        write_cairn_change(&checkout, "base", CairnStage::Ready, &[], false);
        write_cairn_change(&checkout, "child", CairnStage::Ready, &["base"], false);
        write_cairn_change(&checkout, "done-node", CairnStage::Ready, &[], true);

        let runner = Arc::new(SequentialMockSlurm::new(500));
        let (registry, bridge) =
            test_registry_and_bridge(dir.path(), &checkout, Arc::clone(&runner));

        // 1. Dry-run plans without invoking sbatch.
        let dry_req = SlurmCairnDagLaunchRequest {
            repository: "onixresearch/kiln".to_owned(),
            root_change_id: None,
            agent_kind: Some("claude".to_owned()),
            partition: None,
            cpus: Some(4),
            memory_mb: Some(8_192),
            time_limit_minutes: Some(60),
            dry_run: true,
        };
        let dry = launch_slurm_cairn_dag(&registry, &bridge, &dry_req, "operator", 10_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(dry.wave_id.starts_with("cdw-"));
        assert_eq!(dry.wave_id.len(), 20);
        assert!(dry.dry_run);
        assert_eq!(dry.submitted_count, 0);
        assert_eq!(dry.skipped_count, 1);
        assert_eq!(dry.nodes.len(), 3);
        let child_dry = dry
            .nodes
            .iter()
            .find(|n| n.change_id == "child")
            .unwrap_or_else(|| unreachable!("missing child node"));
        assert_eq!(child_dry.dependency_expr.as_deref(), Some("afterok:base"));
        assert!(child_dry.slurm_job_id.is_none());
        let done_dry = dry
            .nodes
            .iter()
            .find(|n| n.change_id == "done-node")
            .unwrap_or_else(|| unreachable!("missing done-node"));
        assert_eq!(
            done_dry.skipped_reason.as_deref(),
            Some("all_tasks_completed")
        );
        assert!(
            runner
                .recorded_sbatch
                .lock()
                .map(|g| g.is_empty())
                .unwrap_or(false)
        );

        // 2. Live run submits base (500) then child (501) with --dependency=afterok:500.
        let live_req = SlurmCairnDagLaunchRequest {
            dry_run: false,
            ..dry_req
        };
        let live = launch_slurm_cairn_dag(&registry, &bridge, &live_req, "operator", 11_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(!live.dry_run);
        assert_eq!(live.submitted_count, 2);
        assert_eq!(live.skipped_count, 1);
        let base_node = live
            .nodes
            .iter()
            .find(|n| n.change_id == "base")
            .unwrap_or_else(|| unreachable!("missing base"));
        assert_eq!(base_node.slurm_job_id.as_deref(), Some("500"));
        assert_eq!(base_node.dependency_expr, None);
        let child_node = live
            .nodes
            .iter()
            .find(|n| n.change_id == "child")
            .unwrap_or_else(|| unreachable!("missing child"));
        assert_eq!(child_node.slurm_job_id.as_deref(), Some("501"));
        assert_eq!(child_node.dependency_expr.as_deref(), Some("afterok:500"));

        let sbatch_calls = runner
            .recorded_sbatch
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(sbatch_calls.len(), 2);
        assert!(
            !sbatch_calls
                .first()
                .is_some_and(|args| args.iter().any(|a| a.starts_with("--dependency=")))
        );
        assert!(
            sbatch_calls
                .get(1)
                .is_some_and(|args| args.iter().any(|a| a == "--dependency=afterok:500"))
        );
        let expected_chdir = format!("--chdir={}", checkout.display());
        assert!(
            sbatch_calls
                .get(1)
                .is_some_and(|args| args.iter().any(|a| a == &expected_chdir))
        );
    }

    #[test]
    fn launch_slurm_cairn_dag_propagates_deps_through_skipped_nodes_and_deduplicates_dry_run() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let checkout = dir.path().join("repo");
        // root (active) -> mid (100% done, skipped) -> leaf (active, duplicate dep on mid)
        write_cairn_change(&checkout, "root", CairnStage::Ready, &[], false);
        write_cairn_change(&checkout, "mid", CairnStage::Ready, &["root"], true);
        write_cairn_change(&checkout, "leaf", CairnStage::Ready, &["mid", "mid"], false);

        let runner = Arc::new(SequentialMockSlurm::new(700));
        let (registry, bridge) =
            test_registry_and_bridge(dir.path(), &checkout, Arc::clone(&runner));

        let dry_req = SlurmCairnDagLaunchRequest {
            repository: "onixresearch/kiln".to_owned(),
            root_change_id: None,
            agent_kind: Some("omp".to_owned()),
            partition: None,
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            dry_run: true,
        };
        let dry = launch_slurm_cairn_dag(&registry, &bridge, &dry_req, "operator", 20_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let leaf_dry = dry
            .nodes
            .iter()
            .find(|n| n.change_id == "leaf")
            .unwrap_or_else(|| unreachable!("missing leaf"));
        assert_eq!(leaf_dry.dependency_expr.as_deref(), Some("afterok:root"));

        let live = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                dry_run: false,
                ..dry_req
            },
            "operator",
            21_000,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(live.submitted_count, 2);
        assert_eq!(live.skipped_count, 1);
        let leaf_live = live
            .nodes
            .iter()
            .find(|n| n.change_id == "leaf")
            .unwrap_or_else(|| unreachable!("missing leaf"));
        assert_eq!(leaf_live.dependency_expr.as_deref(), Some("afterok:700"));
    }

    #[test]
    fn generated_cairn_agent_shell_script_executes_with_worktree_path_and_flags() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let fake_home = dir.path().join("home");
        let bin_dir = fake_home.join(".local").join("bin");
        let wt_root = dir.path().join("worktrees");
        // Intentionally include a space and apostrophe in the checkout path to prove quoting safety.
        let checkout = dir.path().join("my 'quoted' repo");
        fs::create_dir_all(&bin_dir).unwrap_or_else(|e| unreachable!("{e}"));
        fs::create_dir_all(&checkout).unwrap_or_else(|e| unreachable!("{e}"));
        write_cairn_change(&checkout, "test-change", CairnStage::Ready, &[], false);

        // Initialize a real git repo in `checkout` so worktree creation executes for real.
        let git_init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&checkout)
            .status();
        let git_ok = git_init.is_ok_and(|s| s.success());
        if git_ok {
            let _ = Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "add",
                    ".",
                ])
                .current_dir(&checkout)
                .status();
            let _ = Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "-q",
                    "-m",
                    "init",
                ])
                .current_dir(&checkout)
                .status();
        }

        // Write stub agent executables into fake_home/.local/bin that echo cwd + argv.
        for kind in ALLOWED_CAIRN_AGENT_KINDS {
            let stub = bin_dir.join(kind);
            fs::write(
                &stub,
                "#!/bin/sh\nprintf 'CWD=%s\\n' \"$PWD\"\nfor a in \"$@\"; do printf 'ARG=%s\\n' \"$a\"; done\n",
            )
            .unwrap_or_else(|e| unreachable!("{e}"));
            let mut perms = fs::metadata(&stub)
                .unwrap_or_else(|e| unreachable!("{e}"))
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&stub, perms).unwrap_or_else(|e| unreachable!("{e}"));
        }

        for (kind, expected_flag) in [
            ("omp", "--approval-mode=yolo"),
            ("claude", "--dangerously-skip-permissions"),
            ("codex", "workspace-write"),
            ("agy", "--dangerously-skip-permissions"),
        ] {
            let argv =
                build_cairn_agent_command(kind, "OnixResearch/Kiln", "test-change", &checkout)
                    .unwrap_or_else(|e| unreachable!("{e:?}"));
            assert!(
                argv.iter()
                    .all(|a| a.len() <= crate::slurm::MAX_SLURM_ARG_BYTES),
                "command arg exceeds MAX_SLURM_ARG_BYTES"
            );
            let (prog, rest) = argv
                .split_first()
                .unwrap_or_else(|| unreachable!("empty argv"));
            let out = Command::new(prog)
                .args(rest)
                .env_clear()
                .env("HOME", &fake_home)
                .env("ONIX_WORKTREE_ROOT", &wt_root)
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap_or_else(|e| unreachable!("sh exec failed: {e}"));
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "agent={kind} failed: status={:?} stderr={stderr}",
                out.status
            );
            assert!(
                stdout.contains(&format!("ARG={expected_flag}")),
                "agent={kind} missing {expected_flag} in stdout={stdout}"
            );
            assert!(
                stdout.contains(".cairn/changes/test-change/proposal.md"),
                "agent={kind} missing prompt in stdout={stdout}"
            );
            if git_ok {
                let expected_wt = wt_root
                    .join("onixresearch")
                    .join("kiln")
                    .join("test-change-slurm");
                assert!(
                    stdout.contains(&format!("CWD={}", expected_wt.display())),
                    "agent={kind} did not enter created worktree {}; stdout={stdout}",
                    expected_wt.display()
                );
            }
        }

        // Negative: missing checkout directory fails with clear exit code 2.
        let missing = dir.path().join("does-not-exist");
        let argv = build_cairn_agent_command("omp", "onixresearch/kiln", "test-change", &missing)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let (prog, rest) = argv
            .split_first()
            .unwrap_or_else(|| unreachable!("empty argv"));
        let out = Command::new(prog)
            .args(rest)
            .env_clear()
            .env("HOME", &fake_home)
            .env("ONIX_WORKTREE_ROOT", dir.path().join("wt-missing"))
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(out.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("checkout directory not found"),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn parse_git_head_commit_and_git_base_ref_validate_strictly() {
        let sha1 = "0123456789ABCDEF0123456789abcdef01234567";
        assert_eq!(
            parse_git_head_commit(&format!("  {sha1}\n")),
            Some(sha1.to_ascii_lowercase())
        );
        let sha256 = "a".repeat(64);
        assert_eq!(parse_git_head_commit(&sha256), Some(sha256.clone()));
        let base = git_base_ref(sha1).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(base.provider_namespace.as_str(), "git");
        assert_eq!(base.native_kind.as_str(), "commit");
        assert_eq!(base.native_id.as_str(), sha1.to_ascii_lowercase());

        // Negative: empty, short, non-hex, multi-line, oversized rejected.
        for bad in [
            "",
            "   ",
            "deadbeef",
            &"a".repeat(39),
            &"a".repeat(65),
            &format!("{}g", "a".repeat(39)),
            &format!("{}\n{}", "a".repeat(40), "b".repeat(40)),
        ] {
            assert_eq!(
                parse_git_head_commit(bad),
                None,
                "expected rejection for {bad:?}"
            );
            assert_eq!(
                git_base_ref(bad).err().map(|e| e.code()),
                Some("cairn_git_base_invalid")
            );
        }
    }

    #[test]
    fn sync_and_promote_bind_exact_git_head_base_commit_and_heal_ungrounded_work() {
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let checkout = dir.path().join("git-repo");
        fs::create_dir_all(&checkout).unwrap_or_else(|e| unreachable!("{e}"));
        write_cairn_change(&checkout, "ready-git", CairnStage::Ready, &[], false);

        // Initialize a real git repository with one commit.
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&checkout)
            .status()
            .unwrap_or_else(|e| unreachable!("git init failed: {e}"));
        assert!(init.success());
        let add = Command::new("git")
            .args(["add", "."])
            .current_dir(&checkout)
            .status()
            .unwrap_or_else(|e| unreachable!("git add failed: {e}"));
        assert!(add.success());
        let commit = Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "-m",
                "initial",
            ])
            .current_dir(&checkout)
            .status()
            .unwrap_or_else(|e| unreachable!("git commit failed: {e}"));
        assert!(commit.success());

        let expected_head = resolve_checkout_git_head(&checkout)
            .unwrap_or_else(|| unreachable!("expected resolved git HEAD"));
        assert_eq!(expected_head.len(), 40);

        let project = ProjectRecord {
            repository: "onixresearch/kiln".to_owned(),
            project: "kiln".to_owned(),
            checkout: Some(checkout.clone()),
            mode: ProjectMode::Dispatchable,
            source: ProjectSource::Dynamic,
            enabled: true,
            cairn_detected: true,
            added_at_ms: 1_000,
        };
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let actors = enrollment.actors.clone();
        let db = dir.path().join("impl.sqlite");
        let mut implementer =
            Implementer::open(&db, enrollment).unwrap_or_else(|e| unreachable!("{e}"));

        // Pre-seed an ungrounded legacy auto-import (revision 1, base: None) to verify healing.
        let legacy_change = summary("ready-git", CairnStage::Ready, false, &[]);
        let legacy_work = build_cairn_auto_import_work(
            &project,
            &legacy_change,
            "operator",
            default_cairn_verification_profile(),
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(crate::dispatch::git_base(&legacy_work).is_none());
        let _ = implementer
            .admit(&legacy_work, None)
            .unwrap_or_else(|e| unreachable!("{e}"));

        // First sync heals the legacy ungrounded item to revision 2 with exact git HEAD.
        let healed = sync_project_cairns(
            &project,
            &mut implementer,
            &actors,
            "operator",
            false,
            10_000,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(healed.imported, vec!["ready-git"]);
        assert!(healed.failed.is_empty());
        let current: Vec<_> = implementer
            .work()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .current()
            .cloned()
            .collect();
        assert_eq!(current.len(), 1);
        let first = current
            .first()
            .unwrap_or_else(|| unreachable!("expected 1 current item"));
        assert_eq!(first.revision, 2);
        assert_eq!(
            crate::dispatch::git_base(first).as_deref(),
            Some(expected_head.as_str())
        );

        // Second sync is strictly idempotent: already grounded -> skipped, revision stays 2.
        let again = sync_project_cairns(
            &project,
            &mut implementer,
            &actors,
            "operator",
            false,
            11_000,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(again.imported.is_empty());
        assert_eq!(again.skipped, vec!["ready-git"]);

        // Promoting the same change with higher priority supersedes cleanly with exact git HEAD
        // and creates zero duplicate work items.
        let (_work_id, decision, promoted_work) = promote_cairn_change_work(
            &project,
            "ready-git",
            "Implement ready-git.",
            90,
            vec!["crates/kiln-fleet".to_owned()],
            true,
            4,
            &mut implementer,
            &actors,
            "operator",
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(matches!(decision, AdmissionDecision::Superseded { .. }));
        assert_eq!(promoted_work.revision, 3);
        assert_eq!(promoted_work.priority, 90);
        assert_eq!(
            crate::dispatch::git_base(&promoted_work).as_deref(),
            Some(expected_head.as_str())
        );
        assert_eq!(
            implementer
                .work()
                .unwrap_or_else(|e| unreachable!("{e}"))
                .current()
                .count(),
            1
        );

        // Negative: non-git directory returns None cleanly.
        let plain_dir = dir.path().join("not-a-git-repo");
        fs::create_dir_all(&plain_dir).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(resolve_checkout_git_head(&plain_dir), None);
    }

    #[test]
    fn launch_slurm_cairn_dag_rejects_empty_repo_archived_root_bad_partition_and_completed_live() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let checkout = dir.path().join("repo");
        fs::create_dir_all(&checkout).unwrap_or_else(|e| unreachable!("{e}"));

        let runner = Arc::new(SequentialMockSlurm::new(900));
        let (registry, bridge) =
            test_registry_and_bridge(dir.path(), &checkout, Arc::clone(&runner));

        let base_req = SlurmCairnDagLaunchRequest {
            repository: "onixresearch/kiln".to_owned(),
            root_change_id: None,
            agent_kind: Some("omp".to_owned()),
            partition: None,
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            dry_run: true,
        };

        // 1. Missing/unenrolled repository -> 404.
        let err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                repository: "onixresearch/unknown".to_owned(),
                ..base_req.clone()
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected missing repo error"));
        assert_eq!(err.status(), 404);

        // 2. 0 active changes -> 400 cairn_dag_empty.
        let err = launch_slurm_cairn_dag(&registry, &bridge, &base_req, "operator", 1_000)
            .err()
            .unwrap_or_else(|| unreachable!("expected empty dag error"));
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "cairn_dag_empty");

        // Create one completed active change and one archived change.
        write_cairn_change(&checkout, "done-only", CairnStage::Ready, &[], true);
        let archived_dir = checkout
            .join(".cairn")
            .join("archive")
            .join("2026-12-01-old-feature");
        fs::create_dir_all(&archived_dir).unwrap_or_else(|e| unreachable!("{e}"));
        fs::write(archived_dir.join("proposal.md"), "# Old\nArchived.\n")
            .unwrap_or_else(|e| unreachable!("{e}"));

        // 3. Archived root_change_id -> 400 cairn_dag_root_archived.
        let err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                root_change_id: Some("old-feature".to_owned()),
                ..base_req.clone()
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected archived root error"));
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "cairn_dag_root_archived");
        assert!(err.message().contains("archived"));

        // 4. Unknown root_change_id -> 404 cairn_dag_root_not_found.
        let err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                root_change_id: Some("does-not-exist".to_owned()),
                ..base_req.clone()
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected missing root error"));
        assert_eq!(err.status(), 404);
        assert_eq!(err.code(), "cairn_dag_root_not_found");

        // 5. Invalid partition -> 400 slurm_partition_denied.
        let err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                partition: Some("bogus".to_owned()),
                ..base_req.clone()
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected invalid partition error"));
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "slurm_partition_denied");

        // 6. Invalid agent_kind -> 400 cairn_dag_agent_invalid.
        let err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                agent_kind: Some("evil-sh".to_owned()),
                ..base_req.clone()
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected invalid agent error"));
        assert_eq!(err.status(), 400);
        assert_eq!(err.code(), "cairn_dag_agent_invalid");

        // 7. All active changes completed: dry_run previews skipped node; live fails with 400.
        let dry = launch_slurm_cairn_dag(&registry, &bridge, &base_req, "operator", 1_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(dry.skipped_count, 1);
        assert_eq!(dry.submitted_count, 0);
        let live_err = launch_slurm_cairn_dag(
            &registry,
            &bridge,
            &SlurmCairnDagLaunchRequest {
                dry_run: false,
                ..base_req
            },
            "operator",
            1_000,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected no launchable changes error"));
        assert_eq!(live_err.status(), 400);
        assert_eq!(live_err.code(), "cairn_dag_no_launchable_changes");
    }
}
