//! Explicit mutating Jujutsu Merge Train integrator shell.
//!
//! This module is intentionally and strictly separated from the read-only
//! [`crate::cli`] observation shell. It operates exclusively on a dedicated
//! local colocated `jj` + Git integrator workspace managed by the Merge Train
//! service and never modifies or weakens the read-only observation path.
//!
//! Every child process is invoked through `bounded_exec` with explicit `argv`
//! (zero shell interpolation), named timeouts, bounded stdout/stderr capture,
//! and fail-closed validation before external effects.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, ExecutionOutput, Input,
    OutcomePolicy, RunRequest, TerminationScope,
};
use kiln_ci_core::source::valid_jujutsu_change_id;
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_types::{CoreResult, Diagnostic};
use serde::{Deserialize, Serialize};

/// Exact Git commit SHA length in lowercase hexadecimal characters.
pub const COMMIT_ID_HEX: usize = crate::cli::COMMIT_ID_HEX;
/// Exact `jj` operation ID length in lowercase hexadecimal characters.
pub const OPERATION_ID_HEX: usize = crate::cli::OPERATION_ID_HEX;
/// Default per-command execution timeout in milliseconds (30 seconds).
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 30_000;
/// Minimum admitted execution timeout in milliseconds.
pub const MIN_COMMAND_TIMEOUT_MS: u64 = 100;
/// Maximum admitted execution timeout in milliseconds (10 minutes).
pub const MAX_COMMAND_TIMEOUT_MS: u64 = 600_000;
/// Poll interval for bounded child execution in milliseconds.
pub const COMMAND_POLL_INTERVAL_MS: u64 = 25;
/// Teardown grace timeout after termination in milliseconds.
pub const COMMAND_TEARDOWN_TIMEOUT_MS: u64 = 2_000;
/// Maximum captured stdout bytes per command (4 MiB, sufficient for lockfiles).
pub const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum captured stderr bytes per command (64 KiB).
pub const MAX_STDERR_BYTES: usize = 65_536;
/// Maximum pull requests admitted in a single linear merge-train stack.
pub const MAX_STAGED_PRS: usize = 64;
/// Maximum commits admitted within a single pull request range `base..pr`.
pub const MAX_COMMITS_PER_PR: usize = 64;
/// Maximum conflict locations reported for one revision.
pub const MAX_CONFLICT_LOCATIONS: usize = 256;
/// Maximum regenerators executed in one regeneration pass.
pub const MAX_REGENERATORS_PER_RUN: usize = 16;
/// Maximum explicit `argv` elements allowed per regenerator command.
pub const MAX_REGENERATOR_ARGS: usize = 64;
/// Maximum environment entries allowed per regenerator command.
pub const MAX_REGENERATOR_ENV_ENTRIES: usize = 32;
/// Maximum byte length of remote names, branch names, and regenerator IDs.
pub const MAX_IDENTIFIER_BYTES: usize = 128;
/// Maximum byte length of a relative repository path.
pub const MAX_PATH_BYTES: usize = 1024;
/// Default Git remote name for the integrator workspace.
pub const DEFAULT_REMOTE_NAME: &str = "origin";
/// Default Merge Train target branch (`dev`-only by default).
pub const DEFAULT_TARGET_BRANCH: &str = "dev";
/// Minimum marker repetition length emitted by `jj` materialized conflicts.
const MIN_CONFLICT_MARKER_LEN: usize = 7;

const JJ_CONFIG_NONE: &str = "/dev/null";
const DEFAULT_INTEGRATOR_USER: &str = "Kiln Merge Train";
const DEFAULT_INTEGRATOR_EMAIL: &str = "merge-train@kiln.local";
const PROTECTED_DEFAULT_BRANCHES: &[&str] = &["main", "master"];
const FORBIDDEN_SHELL_BASENAMES: &[&str] = &[
    "sh",
    "bash",
    "dash",
    "zsh",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "ash",
    "cmd",
    "cmd.exe",
    "powershell",
    "pwsh",
];

const COMMIT_ROW_TEMPLATE: &str = r#""[" ++ json(commit_id) ++ "," ++ json(change_id) ++ "," ++ json(divergent) ++ "," ++ json(conflict) ++ "," ++ json(parents.len()) ++ "]\n""#;

/// Explicit mechanical regenerator command with absolute program path and
/// explicit argument vector (zero shell interpolation).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegeneratorCommand {
    /// Absolute path to the executable; shell interpreters are refused.
    pub program: PathBuf,
    /// Explicit argument vector passed directly to `execve`.
    pub args: Vec<String>,
    /// Optional per-command timeout override in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Optional explicit environment variables (added on top of a cleared environment).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Configuration and safety bounds for [`JjMergeTrainShell`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JjMergeTrainConfig {
    /// Absolute path to the dedicated local colocated `jj` + Git integrator workspace.
    pub workspace_path: PathBuf,
    /// Absolute path to the `jj` executable.
    pub jj_executable: PathBuf,
    /// Absolute path to the `git` executable.
    pub git_executable: PathBuf,
    /// Configured remote name (default `"origin"`).
    pub remote_name: String,
    /// Target branch for the Merge Train (default `"dev"`; `"main"`/`"master"` refused by default).
    pub target_branch: String,
    /// Explicit escape hatch to permit `"main"` or `"master"`; defaults to `false`.
    #[serde(default)]
    pub allow_protected_target_override: bool,
    /// Bounded execution timeout in milliseconds for `jj`, `git`, and regenerator invocations.
    pub command_timeout_ms: u64,
    /// Named mechanical regenerators keyed by regenerator identifier.
    #[serde(default)]
    pub regenerators: BTreeMap<String, RegeneratorCommand>,
}

impl JjMergeTrainConfig {
    /// Construct a `dev`-only default configuration for a dedicated integrator workspace.
    #[must_use]
    pub fn new(workspace_path: PathBuf, jj_executable: PathBuf, git_executable: PathBuf) -> Self {
        Self {
            workspace_path,
            jj_executable,
            git_executable,
            remote_name: DEFAULT_REMOTE_NAME.to_owned(),
            target_branch: DEFAULT_TARGET_BRANCH.to_owned(),
            allow_protected_target_override: false,
            command_timeout_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            regenerators: BTreeMap::new(),
        }
    }

    /// Pure validation of all paths, bounds, branch protections, and regenerator definitions.
    pub fn validate(&self) -> CoreResult<()> {
        if !self.workspace_path.is_absolute() {
            return Err(diagnostic(
                "workspace_path_invalid",
                "merge_train.workspace_path",
                "integrator workspace path must be absolute",
            ));
        }
        if !self.jj_executable.is_absolute() {
            return Err(diagnostic(
                "jj_executable_invalid",
                "merge_train.jj_executable",
                "jj executable path must be absolute",
            ));
        }
        if !self.git_executable.is_absolute() {
            return Err(diagnostic(
                "git_executable_invalid",
                "merge_train.git_executable",
                "git executable path must be absolute",
            ));
        }
        validate_remote_name(&self.remote_name)?;
        validate_branch_name(&self.target_branch, self.allow_protected_target_override)?;
        validate_timeout_ms(self.command_timeout_ms, "merge_train.command_timeout_ms")?;
        for (id, command) in &self.regenerators {
            validate_regenerator_command(id, command)?;
        }
        Ok(())
    }
}

/// Kind of validated exact revision identifier admitted by the staging shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExactRevisionKind {
    /// 40-character lowercase hexadecimal Git commit SHA.
    CommitId,
    /// 32-character lowercase `k..=z` Jujutsu change ID.
    ChangeId,
}

/// Exact pull-request revision submitted for linear stacking onto `base_sha`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StagedPrRef {
    /// Forge pull-request number.
    pub pr_number: u64,
    /// Exact 40-char Git commit ID (or exact 32-char `jj` change ID) of the PR head.
    pub rev: String,
}

/// One pull request's stacked commit identity after linear `jj rebase`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StagedCommit {
    /// Forge pull-request number.
    pub pr_number: u64,
    /// Original exact commit SHA of the PR head prior to stacking.
    pub source_commit_id: String,
    /// Stable `jj` change ID of the stacked PR tip commit.
    pub change_id: String,
    /// Exact Git commit SHA of the stacked PR tip commit.
    pub commit_id: String,
    /// All stacked `jj` change IDs created for this PR (oldest to newest; length 1 for single-commit PRs).
    pub stacked_change_ids: Vec<String>,
    /// Whether the stacked PR tip currently carries materialized `jj` conflicts.
    pub has_conflict: bool,
}

/// Result of linearly stacking one or more PRs onto an exact base SHA.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StagedStack {
    /// Exact 40-char base commit SHA onto which the stack was rebased.
    pub base_sha: String,
    /// Stacked PR commits in FIFO order (strictly linear parent chain).
    pub commits: Vec<StagedCommit>,
    /// Stable `jj` change ID of the tip commit of the linear stack.
    pub tip_change_id: String,
    /// Exact Git commit SHA of the tip commit of the linear stack.
    pub tip_commit_id: String,
}

/// Exact resolved metadata for one revision in the integrator workspace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRevision {
    /// Exact 40-char Git commit SHA.
    pub commit_id: String,
    /// Stable 32-char `jj` change ID.
    pub change_id: String,
    /// Whether the revision currently has unresolved conflicts.
    pub has_conflict: bool,
    /// Number of parent commits (`1` for normal linear commits).
    pub parent_count: usize,
}

/// One conflicted path entry parsed from `jj resolve --list`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResolvedConflictPath {
    /// Workspace-relative conflicted path.
    pub path: String,
    /// Conflict summary reported by `jj resolve --list`.
    pub summary: String,
}

/// Actionable conflict location (`file:line`) extracted from a conflicted `jj` commit.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConflictLocation {
    /// Workspace-relative file path.
    pub path: String,
    /// 1-based line number of the opening conflict marker (`1` fallback for binary/delete conflicts).
    pub line: usize,
    /// Conflict summary reported by `jj resolve --list`.
    pub summary: String,
}

impl ConflictLocation {
    /// Format as an actionable `file:line` reference for `needs-rebase` kickbacks.
    #[must_use]
    pub fn file_line(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

/// Outcome of deterministic mechanical regeneration on a conflicted revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RegenerationOutcome {
    /// Stable `jj` change ID of the regenerated revision.
    pub change_id: String,
    /// Exact Git commit SHA before regeneration.
    pub before_commit_id: String,
    /// Exact Git commit SHA after regeneration (with zero conflicts).
    pub after_commit_id: String,
    /// Ordered list of regenerator IDs executed.
    pub executed_regenerators: Vec<String>,
    /// Sorted list of workspace-relative paths modified by regeneration (all verified inside `allowed_paths`).
    pub modified_paths: Vec<String>,
}

#[derive(Deserialize)]
struct CommitRow(String, String, bool, bool, usize);

fn diagnostic(code: &str, field: &str, message: impl AsRef<str>) -> Diagnostic {
    Diagnostic::new(code, field, message.as_ref())
}

fn infra(code: &str, message: impl Into<String>) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.into(),
    })
}

fn timed_out(code: &str, message: impl Into<String>) -> PortFailure {
    PortFailure::TimedOut(InfrastructureFailure {
        code: code.to_owned(),
        message: message.into(),
    })
}

fn is_lower_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_lower_hex_field(
    value: &str,
    expected_len: usize,
    code: &str,
    field: &str,
    message: &str,
) -> CoreResult<()> {
    if !is_lower_hex(value, expected_len) {
        return Err(diagnostic(code, field, message));
    }
    Ok(())
}

/// Pure: validate an exact 40-char lowercase hex Git commit SHA.
pub fn validate_commit_sha(sha: &str) -> CoreResult<()> {
    validate_lower_hex_field(
        sha,
        COMMIT_ID_HEX,
        "commit_sha_invalid",
        "merge_train.commit_sha",
        "expected a 40-character lowercase hexadecimal Git commit SHA",
    )
}

/// Pure: validate an exact 128-char lowercase hex `jj` operation ID.
pub fn validate_operation_id(op: &str) -> CoreResult<()> {
    validate_lower_hex_field(
        op,
        OPERATION_ID_HEX,
        "operation_id_invalid",
        "merge_train.operation_id",
        "expected a 128-character lowercase hexadecimal jj operation ID",
    )
}

/// Pure: validate an exact revision identifier (40-char Git commit SHA or 32-char `jj` change ID).
pub fn validate_exact_revision(rev: &str) -> CoreResult<ExactRevisionKind> {
    if is_lower_hex(rev, COMMIT_ID_HEX) {
        return Ok(ExactRevisionKind::CommitId);
    }
    if valid_jujutsu_change_id(rev) {
        return Ok(ExactRevisionKind::ChangeId);
    }
    Err(diagnostic(
        "revision_invalid",
        "merge_train.rev",
        "revision must be an exact 40-char hex commit ID or full 32-char jj change ID",
    ))
}

/// Pure: construct an injection-proof `jj` revset expression for one exact revision.
pub fn revset_for_exact_revision(rev: &str) -> CoreResult<String> {
    match validate_exact_revision(rev)? {
        ExactRevisionKind::CommitId => Ok(format!("commit_id({rev})")),
        ExactRevisionKind::ChangeId => Ok(format!("change_id({rev})")),
    }
}

fn is_bounded_git_token(value: &str, extra_bytes: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= MAX_IDENTIFIER_BYTES
        && !value.starts_with('-')
        && !value.ends_with('.')
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || extra_bytes.contains(&b))
}

/// Pure: validate a Git remote name.
pub fn validate_remote_name(remote: &str) -> CoreResult<()> {
    if remote.starts_with('.') || !is_bounded_git_token(remote, b"-_.") {
        return Err(diagnostic(
            "remote_name_invalid",
            "merge_train.remote_name",
            "Git remote name is empty, oversized, or contains disallowed characters",
        ));
    }
    Ok(())
}

/// Pure: validate a Merge Train target branch name and enforce default protection
/// against targeting `"main"` or `"master"`.
pub fn validate_branch_name(branch: &str, allow_protected_target_override: bool) -> CoreResult<()> {
    if !is_bounded_git_token(branch, b"-_./")
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with(".lock")
        || branch.contains("//")
        || branch.contains("@{")
    {
        return Err(diagnostic(
            "target_branch_invalid",
            "merge_train.target_branch",
            "target branch name is empty, oversized, or not a safe Git branch name",
        ));
    }
    if !allow_protected_target_override && PROTECTED_DEFAULT_BRANCHES.contains(&branch) {
        return Err(diagnostic(
            "protected_target_branch",
            "merge_train.target_branch",
            format!(
                "target branch `{branch}` is refused by default; Merge Train targets `dev` unless explicitly overridden"
            ),
        ));
    }
    Ok(())
}

fn validate_timeout_ms(timeout_ms: u64, field: &str) -> CoreResult<()> {
    if !(MIN_COMMAND_TIMEOUT_MS..=MAX_COMMAND_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(diagnostic(
            "timeout_out_of_bounds",
            field,
            format!(
                "command timeout {timeout_ms}ms must be within {MIN_COMMAND_TIMEOUT_MS}..={MAX_COMMAND_TIMEOUT_MS}ms"
            ),
        ));
    }
    Ok(())
}

/// Pure: validate a configured mechanical regenerator definition (refuses shell wrappers).
pub fn validate_regenerator_command(id: &str, command: &RegeneratorCommand) -> CoreResult<()> {
    if id.is_empty()
        || id.len() > MAX_IDENTIFIER_BYTES
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(diagnostic(
            "regenerator_id_invalid",
            "merge_train.regenerators",
            "regenerator identifier is empty, oversized, or contains disallowed characters",
        ));
    }
    if !command.program.is_absolute() {
        return Err(diagnostic(
            "regenerator_program_not_absolute",
            "merge_train.regenerators.program",
            format!("regenerator `{id}` program path must be absolute"),
        ));
    }
    let basename = command
        .program
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| {
            diagnostic(
                "regenerator_program_invalid",
                "merge_train.regenerators.program",
                format!("regenerator `{id}` program path has no valid executable filename"),
            )
        })?;
    if FORBIDDEN_SHELL_BASENAMES.contains(&basename.as_str()) {
        return Err(diagnostic(
            "regenerator_shell_forbidden",
            "merge_train.regenerators.program",
            format!(
                "regenerator `{id}` may not invoke shell interpreter `{basename}`; supply an explicit binary and argv"
            ),
        ));
    }
    if command.args.len() > MAX_REGENERATOR_ARGS {
        return Err(diagnostic(
            "regenerator_args_bound",
            "merge_train.regenerators.args",
            format!("regenerator `{id}` exceeds MAX_REGENERATOR_ARGS ({MAX_REGENERATOR_ARGS})"),
        ));
    }
    if command.args.iter().any(|arg| arg.contains('\0')) {
        return Err(diagnostic(
            "regenerator_arg_nul",
            "merge_train.regenerators.args",
            format!("regenerator `{id}` argument contains NUL byte"),
        ));
    }
    if let Some(ms) = command.timeout_ms {
        validate_timeout_ms(ms, "merge_train.regenerators.timeout_ms")?;
    }
    if command.env.len() > MAX_REGENERATOR_ENV_ENTRIES {
        return Err(diagnostic(
            "regenerator_env_bound",
            "merge_train.regenerators.env",
            format!(
                "regenerator `{id}` exceeds MAX_REGENERATOR_ENV_ENTRIES ({MAX_REGENERATOR_ENV_ENTRIES})"
            ),
        ));
    }
    for (key, value) in &command.env {
        if key.is_empty()
            || key.contains('=')
            || key.contains('\0')
            || value.contains('\0')
            || key.len() > MAX_IDENTIFIER_BYTES
        {
            return Err(diagnostic(
                "regenerator_env_invalid",
                "merge_train.regenerators.env",
                format!("regenerator `{id}` contains an invalid environment entry"),
            ));
        }
    }
    Ok(())
}

/// Pure: validate and normalize a workspace-relative allowlisted path.
pub fn validate_allowed_path(path: &str) -> CoreResult<String> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.contains('\0')
        || path.contains('\\')
        || path.starts_with('/')
    {
        return Err(diagnostic(
            "allowed_path_invalid",
            "merge_train.allowed_paths",
            "allowlisted path must be a bounded workspace-relative POSIX path",
        ));
    }
    let mut parts = Vec::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(segment) => {
                let text = segment.to_str().ok_or_else(|| {
                    diagnostic(
                        "allowed_path_invalid",
                        "merge_train.allowed_paths",
                        "allowlisted path must be valid UTF-8",
                    )
                })?;
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(diagnostic(
                    "allowed_path_traversal",
                    "merge_train.allowed_paths",
                    "allowlisted path must not contain parent or root traversal",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(diagnostic(
            "allowed_path_invalid",
            "merge_train.allowed_paths",
            "allowlisted path cannot resolve to repository root",
        ));
    }
    Ok(parts.join("/"))
}

/// Pure: escape a string for `jj` double-quoted string literals (`revset`/`fileset`).
#[must_use]
pub fn escape_jj_string_literal(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Pure: build an exact `jj` fileset expression (`root-file:"..."`) for a relative path.
pub fn root_file_fileset(path: &str) -> CoreResult<String> {
    let normalized = validate_allowed_path(path)?;
    Ok(format!(
        "root-file:\"{}\"",
        escape_jj_string_literal(&normalized)
    ))
}

/// Pure: build an exact `jj` revset for `<branch>@<remote>` without glob expansion.
pub fn remote_bookmark_revset(branch: &str, remote: &str) -> CoreResult<String> {
    validate_remote_name(remote)?;
    // Allow override here because caller validated target_branch protection via config.
    validate_branch_name(branch, true)?;
    Ok(format!(
        "remote_bookmarks(exact:\"{}\", exact:\"{}\")",
        escape_jj_string_literal(branch),
        escape_jj_string_literal(remote)
    ))
}

/// Pure: parse `jj resolve --list` stdout into deterministically sorted conflicted path entries.
pub fn parse_resolve_list_output(stdout: &[u8]) -> CoreResult<Vec<ResolvedConflictPath>> {
    let text = std::str::from_utf8(stdout).map_err(|_| {
        diagnostic(
            "resolve_list_invalid_utf8",
            "jujutsu.resolve_list",
            "jj resolve --list output was not valid UTF-8",
        )
    })?;
    let mut entries = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (path, summary) = split_resolve_list_line(line).ok_or_else(|| {
            diagnostic(
                "resolve_list_parse_error",
                "jujutsu.resolve_list",
                format!("unexpected jj resolve --list line format: `{line}`"),
            )
        })?;
        let normalized_path = validate_allowed_path(path)?;
        if entries.len() >= MAX_CONFLICT_LOCATIONS {
            return Err(diagnostic(
                "conflict_limit_exceeded",
                "jujutsu.resolve_list",
                format!(
                    "conflicted file count exceeds MAX_CONFLICT_LOCATIONS ({MAX_CONFLICT_LOCATIONS})"
                ),
            ));
        }
        entries.push(ResolvedConflictPath {
            path: normalized_path,
            summary: summary.to_owned(),
        });
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

fn split_resolve_list_line(line: &str) -> Option<(&str, &str)> {
    // Primary jj format: `<path><spaces><N>-sided conflict...`
    if let Some(sided_pos) = line.rfind("-sided conflict") {
        let prefix = line.get(..sided_pos)?;
        let digit_count = prefix
            .bytes()
            .rev()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digit_count > 0 {
            let summary_start = sided_pos.checked_sub(digit_count)?;
            let before_summary = line.get(..summary_start)?;
            if before_summary.ends_with("  ") || before_summary.ends_with('\t') {
                let path = before_summary.trim_end();
                let summary = line.get(summary_start..)?.trim();
                if !path.is_empty() && !summary.is_empty() {
                    return Some((path, summary));
                }
            }
        }
    }
    // Fallback for future jj summary wording separated by 4+ spaces or 2+ spaces.
    for separator in ["    ", "  "] {
        if let Some(pos) = line.rfind(separator) {
            let path = line.get(..pos)?.trim_end();
            let summary = line.get(pos..)?.trim();
            if !path.is_empty() && !summary.is_empty() {
                return Some((path, summary));
            }
        }
    }
    None
}

fn conflict_marker_run_len(line: &[u8], marker: u8) -> usize {
    line.iter().take_while(|&&byte| byte == marker).count()
}

fn starts_with_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn is_jj_conflict_open_marker(line: &[u8]) -> Option<usize> {
    let run = conflict_marker_run_len(line, b'<');
    if run < MIN_CONFLICT_MARKER_LEN {
        return None;
    }
    let rest = line.get(run..)?;
    if rest.is_empty() {
        return Some(run);
    }
    let trimmed = rest
        .iter()
        .position(|&byte| byte != b' ' && byte != b'\t')
        .and_then(|idx| rest.get(idx..))
        .unwrap_or(&[]);
    if rest.first().is_some_and(|&b| b == b' ' || b == b'\t')
        && starts_with_ascii_case_insensitive(trimmed, b"conflict")
    {
        return Some(run);
    }
    None
}

fn is_jj_conflict_close_marker(line: &[u8], expected_len: usize) -> bool {
    let run = conflict_marker_run_len(line, b'>');
    if run != expected_len {
        return false;
    }
    match line.get(run) {
        None | Some(b' ' | b'\t') => true,
        Some(_) => false,
    }
}

fn is_jj_conflict_body_marker(line: &[u8]) -> bool {
    let pct = conflict_marker_run_len(line, b'%');
    if pct >= MIN_CONFLICT_MARKER_LEN && matches!(line.get(pct), None | Some(b' ' | b'\t')) {
        return true;
    }
    let plus = conflict_marker_run_len(line, b'+');
    plus >= MIN_CONFLICT_MARKER_LEN && matches!(line.get(plus), None | Some(b' ' | b'\t'))
}

/// Pure: extract 1-based starting line numbers of materialized `jj` conflict hunks
/// (`<<<<<<< conflict` / `<<<<<<< Conflict`, with `%%%%%%%` / `+++++++` fallback).
///
/// Always returns at least `[1]` so binary or add/delete conflicts are never silently dropped.
#[must_use]
pub fn extract_conflict_lines(file_bytes: &[u8]) -> Vec<usize> {
    let mut start_lines = Vec::new();
    let mut fallback_body_line: Option<usize> = None;
    let mut open_marker_len: Option<usize> = None;

    for (idx, raw_line) in file_bytes.split(|&byte| byte == b'\n').enumerate() {
        let line_no = idx.saturating_add(1);
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if let Some(expected_len) = open_marker_len {
            if is_jj_conflict_close_marker(line, expected_len) {
                open_marker_len = None;
            }
            continue;
        }
        if let Some(marker_len) = is_jj_conflict_open_marker(line) {
            if start_lines.len() < MAX_CONFLICT_LOCATIONS {
                start_lines.push(line_no);
            }
            open_marker_len = Some(marker_len);
        } else if fallback_body_line.is_none() && is_jj_conflict_body_marker(line) {
            fallback_body_line = Some(line_no);
        }
    }

    if !start_lines.is_empty() {
        return start_lines;
    }
    if let Some(line_no) = fallback_body_line {
        return vec![line_no];
    }
    vec![1]
}

/// Pure: parse `jj diff --name-only` stdout into a sorted set of workspace-relative paths.
pub fn parse_name_only_diff(stdout: &[u8]) -> CoreResult<BTreeSet<String>> {
    let text = std::str::from_utf8(stdout).map_err(|_| {
        diagnostic(
            "diff_output_invalid_utf8",
            "jujutsu.diff",
            "jj diff --name-only output was not valid UTF-8",
        )
    })?;
    let mut paths = BTreeSet::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let normalized = validate_allowed_path(line)?;
        paths.insert(normalized);
    }
    Ok(paths)
}

/// Pure: return every modified path that is NOT permitted by `allowed_paths`.
#[must_use]
pub fn check_allowlist_diff(changed: &BTreeSet<String>, allowed: &BTreeSet<String>) -> Vec<String> {
    changed.difference(allowed).cloned().collect()
}

/// Pure: classify `git push --force-with-lease` stderr for CAS base drift.
#[must_use]
pub fn is_cas_drift_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("stale info")
        || lower.contains("fetch first")
        || lower.contains("non-fast-forward")
        || (lower.contains("[rejected]") && lower.contains("refs/heads/"))
}

/// Pure: construct explicit `argv` for conditional fast-forward CAS push via Git.
pub fn build_fast_forward_push_args(
    workspace: &Path,
    remote: &str,
    target_branch: &str,
    allow_protected_target_override: bool,
    tip_commit_id: &str,
    expected_base_sha: &str,
) -> CoreResult<Vec<OsString>> {
    if !workspace.is_absolute() {
        return Err(diagnostic(
            "workspace_path_invalid",
            "merge_train.workspace_path",
            "integrator workspace path must be absolute",
        ));
    }
    validate_remote_name(remote)?;
    validate_branch_name(target_branch, allow_protected_target_override)?;
    validate_commit_sha(tip_commit_id)?;
    validate_commit_sha(expected_base_sha)?;
    Ok(vec![
        "-C".into(),
        workspace.as_os_str().to_owned(),
        "push".into(),
        format!("--force-with-lease=refs/heads/{target_branch}:{expected_base_sha}").into(),
        remote.into(),
        format!("{tip_commit_id}:refs/heads/{target_branch}").into(),
    ])
}

fn parse_commit_rows(stdout: &[u8]) -> CoreResult<Vec<ResolvedRevision>> {
    let text = std::str::from_utf8(stdout).map_err(|_| {
        diagnostic(
            "jujutsu_output_invalid",
            "jujutsu.log",
            "jj log output was not valid UTF-8",
        )
    })?;
    let mut rows = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let CommitRow(commit_id, change_id, divergent, has_conflict, parent_count) =
            serde_json::from_str(line).map_err(|_| {
                diagnostic(
                    "jujutsu_output_invalid",
                    "jujutsu.log",
                    "jj log output did not match fixed JSON template",
                )
            })?;
        validate_commit_sha(&commit_id)?;
        if !valid_jujutsu_change_id(&change_id) {
            return Err(diagnostic(
                "jujutsu_output_invalid",
                "jujutsu.log",
                "jj log returned a malformed change ID",
            ));
        }
        if divergent {
            return Err(diagnostic(
                "revision_divergent",
                "jujutsu.log",
                format!("jj change `{change_id}` is divergent"),
            ));
        }
        rows.push(ResolvedRevision {
            commit_id,
            change_id,
            has_conflict,
            parent_count,
        });
    }
    Ok(rows)
}

fn parse_single_line_hex(stdout: &[u8], expected_len: usize, code: &str) -> CoreResult<String> {
    let text = std::str::from_utf8(stdout)
        .map_err(|_| diagnostic(code, "jujutsu.output", "jj output was not valid UTF-8"))?;
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines
        .next()
        .ok_or_else(|| diagnostic(code, "jujutsu.output", "jj returned no matching entry"))?;
    if lines.next().is_some() {
        return Err(diagnostic(
            code,
            "jujutsu.output",
            "jj returned multiple ambiguous entries where exactly one was expected",
        ));
    }
    if !is_lower_hex(first, expected_len) {
        return Err(diagnostic(
            code,
            "jujutsu.output",
            format!("jj returned malformed {expected_len}-char hex identifier"),
        ));
    }
    Ok(first.to_owned())
}

fn join_parent_dirs(paths: &[&Path]) -> OsString {
    let mut dirs: Vec<&Path> = Vec::new();
    for path in paths {
        if let Some(parent) = path.parent()
            && !dirs.contains(&parent)
        {
            dirs.push(parent);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// Explicit mutating Jujutsu Merge Train integrator shell operating on one
/// dedicated local colocated `jj` + Git workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JjMergeTrainShell {
    config: JjMergeTrainConfig,
}

impl JjMergeTrainShell {
    /// Validate configuration and construct a mutating Merge Train shell.
    ///
    /// Fails closed before any external effect if the target branch is protected
    /// (`main`/`master` without explicit override), executables/workspace are not
    /// absolute, timeouts are out of bounds, or a regenerator invokes a shell.
    pub fn new(config: JjMergeTrainConfig) -> PortResult<Self> {
        config.validate()?;
        Ok(Self { config })
    }

    /// Borrow the validated configuration.
    #[must_use]
    pub const fn config(&self) -> &JjMergeTrainConfig {
        &self.config
    }

    /// Fetch `<remote>` via `jj git fetch --remote <remote>`, resolve the exact
    /// 40-char hex `base_sha` of `<target_branch>@<remote>`, and reset `@` to a
    /// clean empty working copy on top of `base_sha`.
    pub fn fetch_and_reset_base(&self) -> PortResult<String> {
        self.config.validate()?;
        self.run_jj(&["git", "fetch", "--remote", &self.config.remote_name])?;
        let base_revset =
            remote_bookmark_revset(&self.config.target_branch, &self.config.remote_name)?;
        let output = self.run_jj(&[
            "log",
            "--no-graph",
            "-r",
            &base_revset,
            "-T",
            r#"commit_id ++ "\n""#,
        ])?;
        let text = std::str::from_utf8(&output.stdout.bytes).map_err(|_| {
            PortFailure::Domain(diagnostic(
                "jujutsu_output_invalid",
                "merge_train.base_sha",
                "jj log output for base branch was not valid UTF-8",
            ))
        })?;
        let commits: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let base_sha = match commits.as_slice() {
            [] => {
                return Err(PortFailure::Domain(diagnostic(
                    "base_branch_missing",
                    "merge_train.target_branch",
                    format!(
                        "remote branch `{}@{}` was not found after fetch",
                        self.config.target_branch, self.config.remote_name
                    ),
                )));
            }
            [single] => {
                validate_commit_sha(single)?;
                (*single).to_owned()
            }
            _ => {
                return Err(PortFailure::Domain(diagnostic(
                    "base_branch_conflicted",
                    "merge_train.target_branch",
                    format!(
                        "remote branch `{}@{}` resolved to multiple commits",
                        self.config.target_branch, self.config.remote_name
                    ),
                )));
            }
        };
        let base_rev = format!("commit_id({base_sha})");
        self.run_jj(&["new", &base_rev])?;
        Ok(base_sha)
    }

    /// Resolve one exact revision (40-char commit ID or 32-char `jj` change ID)
    /// to its current commit ID, change ID, conflict status, and parent count.
    pub fn resolve_revision(&self, rev: &str) -> PortResult<ResolvedRevision> {
        let revset = revset_for_exact_revision(rev)?;
        let rows = self.query_commits(&revset, false)?;
        match rows.as_slice() {
            [] => Err(PortFailure::Domain(diagnostic(
                "revision_not_found",
                "merge_train.rev",
                format!("revision `{rev}` was not found in the integrator workspace"),
            ))),
            [single] => Ok(single.clone()),
            _ => Err(PortFailure::Domain(diagnostic(
                "revision_ambiguous",
                "merge_train.rev",
                format!("revision `{rev}` resolved to multiple commits"),
            ))),
        }
    }

    /// Stack pull requests strictly linearly onto `base_sha` in FIFO order via
    /// `jj rebase` onto the previous stacked commit (never an N-parent octopus
    /// merge). Because `jj` stores conflicts inside commits, stacking never
    /// halts on a conflict.
    pub fn stack_prs_linearly(
        &self,
        base_sha: &str,
        pr_revs: &[StagedPrRef],
    ) -> PortResult<StagedStack> {
        self.config.validate()?;
        validate_commit_sha(base_sha)?;
        if pr_revs.is_empty() || pr_revs.len() > MAX_STAGED_PRS {
            return Err(PortFailure::Domain(diagnostic(
                "stack_bound",
                "merge_train.pr_revs",
                format!(
                    "staged PR batch must contain 1..={MAX_STAGED_PRS} entries, got {}",
                    pr_revs.len()
                ),
            )));
        }
        let mut seen_prs = BTreeSet::new();
        let mut seen_revs = BTreeSet::new();
        for pr in pr_revs {
            validate_exact_revision(&pr.rev)?;
            if !seen_prs.insert(pr.pr_number) {
                return Err(PortFailure::Domain(diagnostic(
                    "duplicate_pr_number",
                    "merge_train.pr_revs",
                    format!("duplicate PR #{} in merge train batch", pr.pr_number),
                )));
            }
            if !seen_revs.insert(pr.rev.as_str()) {
                return Err(PortFailure::Domain(diagnostic(
                    "duplicate_pr_revision",
                    "merge_train.pr_revs",
                    format!("duplicate revision `{}` in merge train batch", pr.rev),
                )));
            }
        }

        // Verify base exists and resolve each PR range before mutating.
        let _ = self.resolve_revision(base_sha)?;
        let mut planned_ranges: Vec<(u64, String, Vec<ResolvedRevision>)> =
            Vec::with_capacity(pr_revs.len());
        for pr in pr_revs {
            let pr_tip = self.resolve_revision(&pr.rev)?;
            let range_revset = format!("commit_id({base_sha})..commit_id({})", pr_tip.commit_id);
            let commits = self.query_commits(&range_revset, true)?;
            if commits.is_empty() {
                return Err(PortFailure::Domain(diagnostic(
                    "pr_already_in_base",
                    "merge_train.pr_revs",
                    format!(
                        "PR #{} ({}) has no commits ahead of base {base_sha}",
                        pr.pr_number, pr_tip.commit_id
                    ),
                )));
            }
            if commits.len() > MAX_COMMITS_PER_PR {
                return Err(PortFailure::Domain(diagnostic(
                    "pr_commit_limit_exceeded",
                    "merge_train.pr_revs",
                    format!(
                        "PR #{} exceeds MAX_COMMITS_PER_PR ({MAX_COMMITS_PER_PR})",
                        pr.pr_number
                    ),
                )));
            }
            if commits.iter().any(|commit| commit.parent_count != 1) {
                return Err(PortFailure::Domain(diagnostic(
                    "non_linear_pr_commit",
                    "merge_train.pr_revs",
                    format!(
                        "PR #{} contains a merge commit; linear Merge Train stacking admits only single-parent commits",
                        pr.pr_number
                    ),
                )));
            }
            planned_ranges.push((pr.pr_number, pr_tip.commit_id, commits));
        }

        let op_before = self.current_operation_id()?;
        let result = self.stack_planned_ranges(base_sha, &planned_ranges);
        if result.is_err() {
            let _ = self.rollback_to_operation(&op_before);
        }
        result
    }

    fn stack_planned_ranges(
        &self,
        base_sha: &str,
        planned_ranges: &[(u64, String, Vec<ResolvedRevision>)],
    ) -> PortResult<StagedStack> {
        let mut current_onto = base_sha.to_owned();
        let mut staged_commits = Vec::with_capacity(planned_ranges.len());

        for (pr_number, source_commit_id, range_commits) in planned_ranges {
            let mut pr_stacked_changes = Vec::with_capacity(range_commits.len());
            let mut last_rebased: Option<ResolvedRevision> = None;

            for commit in range_commits {
                let dup_change_id = self.duplicate_single_commit(&commit.commit_id)?;
                let dup_revset = format!("change_id({dup_change_id})");
                let onto_revset = format!("commit_id({current_onto})");
                self.run_jj(&["rebase", "-r", &dup_revset, "-o", &onto_revset])?;
                let rebased = self.resolve_revision(&dup_change_id)?;
                if rebased.parent_count != 1 {
                    return Err(PortFailure::Domain(diagnostic(
                        "non_linear_stack",
                        "merge_train.stack",
                        "rebased commit unexpectedly has multiple parents",
                    )));
                }
                current_onto.clone_from(&rebased.commit_id);
                pr_stacked_changes.push(rebased.change_id.clone());
                last_rebased = Some(rebased);
            }

            let tip = last_rebased.ok_or_else(|| {
                PortFailure::Domain(diagnostic(
                    "pr_already_in_base",
                    "merge_train.pr_revs",
                    format!("PR #{pr_number} produced no stacked commits"),
                ))
            })?;
            staged_commits.push(StagedCommit {
                pr_number: *pr_number,
                source_commit_id: source_commit_id.clone(),
                change_id: tip.change_id,
                commit_id: tip.commit_id,
                stacked_change_ids: pr_stacked_changes,
                has_conflict: tip.has_conflict,
            });
        }

        let tip = staged_commits.last().ok_or_else(|| {
            PortFailure::Domain(diagnostic(
                "stack_empty",
                "merge_train.stack",
                "linear stack produced no tip commit",
            ))
        })?;
        Ok(StagedStack {
            base_sha: base_sha.to_owned(),
            tip_change_id: tip.change_id.clone(),
            tip_commit_id: tip.commit_id.clone(),
            commits: staged_commits,
        })
    }

    fn duplicate_single_commit(&self, commit_id: &str) -> PortResult<String> {
        let siblings_revset = format!("children(parents(commit_id({commit_id})))");
        let before: BTreeSet<String> = self
            .query_commits(&siblings_revset, false)?
            .into_iter()
            .map(|row| row.commit_id)
            .collect();
        let target_revset = format!("commit_id({commit_id})");
        self.run_jj(&["duplicate", "-r", &target_revset])?;
        let after = self.query_commits(&siblings_revset, false)?;
        let created: Vec<ResolvedRevision> = after
            .into_iter()
            .filter(|row| !before.contains(&row.commit_id))
            .collect();
        match created.as_slice() {
            [single] => Ok(single.change_id.clone()),
            _ => Err(infra(
                "duplicate_commit_unexpected",
                format!(
                    "expected jj duplicate of {commit_id} to create 1 commit, observed {}",
                    created.len()
                ),
            )),
        }
    }

    /// Inspect all conflicts at `<rev>` using `jj resolve --list -r <rev>` and
    /// `jj file show -r <rev> <path>`, extracting exact 1-based starting line
    /// numbers (`file:line`) for actionable `needs-rebase` kickbacks.
    pub fn inspect_conflicts(&self, rev: &str) -> PortResult<Vec<ConflictLocation>> {
        let resolved = self.resolve_revision(rev)?;
        let revset = format!("commit_id({})", resolved.commit_id);
        let conflicted_paths = self.list_conflicted_paths(&revset)?;
        if conflicted_paths.is_empty() {
            return Ok(Vec::new());
        }

        let mut locations = Vec::new();
        for entry in conflicted_paths {
            let fileset = root_file_fileset(&entry.path)?;
            let lines = match self.run_jj(&["file", "show", "-r", &revset, &fileset]) {
                Ok(output) => extract_conflict_lines(&output.stdout.bytes),
                Err(_) => vec![1],
            };
            for line in lines {
                if locations.len() >= MAX_CONFLICT_LOCATIONS {
                    return Err(PortFailure::Domain(diagnostic(
                        "conflict_limit_exceeded",
                        "jujutsu.conflicts",
                        format!(
                            "conflict location count exceeds MAX_CONFLICT_LOCATIONS ({MAX_CONFLICT_LOCATIONS})"
                        ),
                    )));
                }
                locations.push(ConflictLocation {
                    path: entry.path.clone(),
                    line,
                    summary: entry.summary.clone(),
                });
            }
        }
        locations.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.line.cmp(&right.line))
        });
        Ok(locations)
    }

    fn list_conflicted_paths(&self, revset: &str) -> PortResult<Vec<ResolvedConflictPath>> {
        // `jj resolve --list` exits 0 when conflicts exist and 2 when none exist.
        let output = self.run_jj_with_codes(&["resolve", "--list", "-r", revset], vec![0, 2])?;
        if output.exit_code == Some(2) {
            let stderr = String::from_utf8_lossy(&output.stderr.bytes);
            if stderr.contains("No conflicts found") {
                return Ok(Vec::new());
            }
            return Err(infra(
                "jj_resolve_list_failed",
                format!("jj resolve --list exited 2 unexpectedly: {}", stderr.trim()),
            ));
        }
        parse_resolve_list_output(&output.stdout.bytes).map_err(PortFailure::Domain)
    }

    /// Check out `<rev>` in the dedicated integrator workspace, run each named
    /// [`RegeneratorCommand`] with bounded timeout and explicit `argv`, verify
    /// that ONLY paths in `allowed_paths` were modified (rolling back via
    /// `jj op restore` on any allowlist violation or command failure), and
    /// verify `jj resolve --list` is now empty.
    pub fn apply_mechanical_regenerators(
        &self,
        rev: &str,
        regenerator_ids: &[String],
        allowed_paths: &BTreeSet<String>,
    ) -> PortResult<RegenerationOutcome> {
        self.config.validate()?;
        if regenerator_ids.is_empty() || regenerator_ids.len() > MAX_REGENERATORS_PER_RUN {
            return Err(PortFailure::Domain(diagnostic(
                "regenerator_batch_bound",
                "merge_train.regenerators",
                format!(
                    "regenerator invocation list must contain 1..={MAX_REGENERATORS_PER_RUN} entries"
                ),
            )));
        }
        if allowed_paths.is_empty() {
            return Err(PortFailure::Domain(diagnostic(
                "allowed_paths_empty",
                "merge_train.allowed_paths",
                "mechanical regeneration requires a non-empty allowlist of permitted paths",
            )));
        }

        let mut normalized_allowed = BTreeSet::new();
        for path in allowed_paths {
            normalized_allowed.insert(validate_allowed_path(path)?);
        }
        let mut commands: Vec<(&str, &RegeneratorCommand)> =
            Vec::with_capacity(regenerator_ids.len());
        for id in regenerator_ids {
            let cmd = self.config.regenerators.get(id).ok_or_else(|| {
                PortFailure::Domain(diagnostic(
                    "regenerator_unknown",
                    "merge_train.regenerators",
                    format!("regenerator `{id}` is not configured"),
                ))
            })?;
            validate_regenerator_command(id, cmd)?;
            commands.push((id.as_str(), cmd));
        }

        let before_rev = self.resolve_revision(rev)?;
        let op_before = self.current_operation_id()?;

        let edit_revset = format!("change_id({})", before_rev.change_id);
        if let Err(err) = self.run_jj(&["edit", &edit_revset]) {
            let _ = self.rollback_to_operation(&op_before);
            return Err(err);
        }

        for (id, command) in &commands {
            if let Err(err) = self.run_regenerator(id, command) {
                let _ = self.rollback_to_operation(&op_before);
                return Err(err);
            }
        }

        // Snapshot working-copy changes and diff strictly against `before_rev.commit_id`
        // so files already touched by the PR itself are not misattributed to the regenerator.
        let from_revset = format!("commit_id({})", before_rev.commit_id);
        let diff_output =
            match self.run_jj(&["diff", "--from", &from_revset, "--to", "@", "--name-only"]) {
                Ok(output) => output,
                Err(err) => {
                    let _ = self.rollback_to_operation(&op_before);
                    return Err(err);
                }
            };
        let modified = match parse_name_only_diff(&diff_output.stdout.bytes) {
            Ok(paths) => paths,
            Err(diag) => {
                let _ = self.rollback_to_operation(&op_before);
                return Err(PortFailure::Domain(diag));
            }
        };

        let escaped = check_allowlist_diff(&modified, &normalized_allowed);
        if !escaped.is_empty() {
            self.rollback_to_operation(&op_before)?;
            return Err(PortFailure::Domain(diagnostic(
                "regenerator_allowlist_violation",
                "merge_train.allowed_paths",
                format!(
                    "regenerator modified paths outside allowed_paths and was rolled back: {}",
                    escaped.join(", ")
                ),
            )));
        }

        let remaining = match self.list_conflicted_paths("@") {
            Ok(paths) => paths,
            Err(err) => {
                let _ = self.rollback_to_operation(&op_before);
                return Err(err);
            }
        };
        if !remaining.is_empty() {
            self.rollback_to_operation(&op_before)?;
            let remaining_names: Vec<&str> = remaining.iter().map(|c| c.path.as_str()).collect();
            return Err(PortFailure::Domain(diagnostic(
                "conflicts_remaining_after_regeneration",
                "merge_train.conflicts",
                format!(
                    "conflicts remain after mechanical regeneration (rolled back): {}",
                    remaining_names.join(", ")
                ),
            )));
        }

        let after_rev = self.resolve_revision(&before_rev.change_id)?;
        // Detach working copy onto a clean empty commit above the regenerated change.
        let after_revset = format!("commit_id({})", after_rev.commit_id);
        self.run_jj(&["new", &after_revset])?;

        Ok(RegenerationOutcome {
            change_id: after_rev.change_id,
            before_commit_id: before_rev.commit_id,
            after_commit_id: after_rev.commit_id,
            executed_regenerators: regenerator_ids.to_vec(),
            modified_paths: modified.into_iter().collect(),
        })
    }

    /// Eject a failing or conflicting culprit commit from the linear stack via
    /// `jj abandon <rev>`, letting `jj` auto-rebase all surviving descendants cleanly.
    pub fn eject_culprit(&self, rev: &str) -> PortResult<()> {
        self.config.validate()?;
        let target = self.resolve_revision(rev)?;
        // Guard against abandoning the remote target base commit itself.
        let base_revset =
            remote_bookmark_revset(&self.config.target_branch, &self.config.remote_name)?;
        if let Ok(base_rows) = self.query_commits(&base_revset, false)
            && base_rows
                .iter()
                .any(|row| row.commit_id == target.commit_id)
        {
            return Err(PortFailure::Domain(diagnostic(
                "cannot_eject_base_commit",
                "merge_train.rev",
                "refusing to abandon the remote target base commit",
            )));
        }
        let revset = format!("commit_id({})", target.commit_id);
        self.run_jj(&["abandon", &revset])?;
        Ok(())
    }

    /// Verify `<tip_rev>` has zero conflicts (both at the tip via `jj resolve --list`
    /// and across the linear stack `expected_base_sha..tip`), verify it is a strict
    /// single-parent descendant of `expected_base_sha`, and push via Git conditional
    /// CAS (`--force-with-lease=refs/heads/<target>:<expected_base_sha>`).
    ///
    /// Returns the exact landed 40-char lowercase hex Git `commit_id`.
    pub fn fast_forward_push(&self, tip_rev: &str, expected_base_sha: &str) -> PortResult<String> {
        self.config.validate()?;
        validate_commit_sha(expected_base_sha)?;
        let tip = self.resolve_revision(tip_rev)?;

        if tip.commit_id == expected_base_sha {
            return Err(PortFailure::Domain(diagnostic(
                "not_strict_descendant",
                "merge_train.tip_rev",
                "tip revision equals expected_base_sha; refusing no-op push",
            )));
        }

        // Verify zero conflicts at the tip via `jj resolve --list`.
        let tip_revset = format!("commit_id({})", tip.commit_id);
        let tip_conflicts = self.list_conflicted_paths(&tip_revset)?;
        if !tip_conflicts.is_empty() || tip.has_conflict {
            let paths: Vec<&str> = tip_conflicts.iter().map(|c| c.path.as_str()).collect();
            return Err(PortFailure::Domain(diagnostic(
                "conflicted_tip",
                "merge_train.tip_rev",
                format!(
                    "refusing to push conflicted tip {}: {}",
                    tip.commit_id,
                    paths.join(", ")
                ),
            )));
        }

        // Verify `expected_base_sha` is a strict ancestor of `tip.commit_id`.
        let ancestor_check_revset = format!(
            "commit_id({expected_base_sha}) & ancestors(commit_id({})) ~ commit_id({})",
            tip.commit_id, tip.commit_id
        );
        let ancestor_rows = self.query_commits(&ancestor_check_revset, false)?;
        if ancestor_rows.len() != 1
            || ancestor_rows
                .first()
                .is_none_or(|row| row.commit_id != expected_base_sha)
        {
            return Err(PortFailure::Domain(diagnostic(
                "not_strict_descendant",
                "merge_train.tip_rev",
                format!(
                    "tip {} is not a strict descendant of expected base {expected_base_sha}",
                    tip.commit_id
                ),
            )));
        }

        // Verify zero conflicted commits and zero merge commits in `base..tip`.
        let range_conflicts_revset = format!(
            "commit_id({expected_base_sha})..commit_id({}) & conflicts()",
            tip.commit_id
        );
        let range_conflicts = self.query_commits(&range_conflicts_revset, false)?;
        if !range_conflicts.is_empty() {
            return Err(PortFailure::Domain(diagnostic(
                "conflicted_stack_commit",
                "merge_train.stack",
                "refusing to push stack containing an intermediate conflicted commit",
            )));
        }

        let range_merges_revset = format!(
            "commit_id({expected_base_sha})..commit_id({}) & merges()",
            tip.commit_id
        );
        let range_merges = self.query_commits(&range_merges_revset, false)?;
        if !range_merges.is_empty() {
            return Err(PortFailure::Domain(diagnostic(
                "non_linear_stack",
                "merge_train.stack",
                "refusing to push non-linear stack containing a merge commit",
            )));
        }

        let push_args = build_fast_forward_push_args(
            &self.config.workspace_path,
            &self.config.remote_name,
            &self.config.target_branch,
            self.config.allow_protected_target_override,
            &tip.commit_id,
            expected_base_sha,
        )?;
        let path_env = join_parent_dirs(&[&self.config.git_executable, &self.config.jj_executable]);
        let request = RunRequest {
            command: CommandSpec {
                program: self.config.git_executable.clone(),
                args: push_args,
                current_dir: self.config.workspace_path.clone(),
                environment_mode: EnvironmentMode::Clear,
                environment: vec![
                    ("PATH".into(), path_env),
                    ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                    ("GIT_CONFIG_GLOBAL".into(), JJ_CONFIG_NONE.into()),
                    ("GIT_TERMINAL_PROMPT".into(), "0".into()),
                ],
                input: Input::Null,
            },
            limits: self.execution_limits(self.config.command_timeout_ms),
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: OutcomePolicy::new(vec![0], true, false)
                .map_err(|_| infra("outcome_policy_invalid", "invalid git outcome policy"))?,
        };
        let output = bounded_exec::run(request)
            .map_err(|err| infra("git_push_spawn_failed", format!("git push failed: {err}")))?;
        match output.disposition {
            Disposition::Succeeded => Ok(tip.commit_id),
            Disposition::TimedOut => Err(timed_out("git_push_timed_out", "git push timed out")),
            Disposition::Cancelled => Err(PortFailure::Cancelled(InfrastructureFailure {
                code: "git_push_cancelled".to_owned(),
                message: "git push was cancelled".to_owned(),
            })),
            Disposition::OutputLimitExceeded(_) => Err(infra(
                "git_push_output_truncated",
                "git push output exceeded bounded capture limit",
            )),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                if is_cas_drift_stderr(&stderr) {
                    Err(PortFailure::Domain(diagnostic(
                        "cas_base_drift",
                        "merge_train.base_sha",
                        format!(
                            "remote `{}` moved away from expected base {expected_base_sha}; CAS push refused",
                            self.config.target_branch
                        ),
                    )))
                } else {
                    Err(infra(
                        "git_push_failed",
                        format!(
                            "git push exited with {:?}: {}",
                            output.exit_code,
                            stderr.trim()
                        ),
                    ))
                }
            }
        }
    }

    fn current_operation_id(&self) -> PortResult<String> {
        let output = self.run_jj(&["op", "log", "--no-graph", "-n", "1", "-T", r#"id ++ "\n""#])?;
        parse_single_line_hex(
            &output.stdout.bytes,
            OPERATION_ID_HEX,
            "operation_id_invalid",
        )
        .map_err(PortFailure::Domain)
    }

    fn rollback_to_operation(&self, op_id: &str) -> PortResult<()> {
        validate_operation_id(op_id)?;
        // Snapshot any dirty working-copy files created by a failed regenerator first so
        // `jj op restore` removes/reverts them cleanly on disk.
        let _ = self.run_jj(&["status"]);
        self.run_jj(&["op", "restore", op_id])?;
        Ok(())
    }

    fn query_commits(&self, revset: &str, reversed: bool) -> PortResult<Vec<ResolvedRevision>> {
        let mut args = vec!["log", "--no-graph"];
        if reversed {
            args.push("--reversed");
        }
        args.extend(["-r", revset, "-T", COMMIT_ROW_TEMPLATE]);
        let output = self.run_jj(&args)?;
        parse_commit_rows(&output.stdout.bytes).map_err(PortFailure::Domain)
    }

    fn execution_limits(&self, timeout_ms: u64) -> ExecutionLimits {
        ExecutionLimits {
            timeout_ms,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_STDOUT_BYTES,
            stderr_max_bytes: MAX_STDERR_BYTES,
            poll_interval_ms: COMMAND_POLL_INTERVAL_MS.min(timeout_ms),
            teardown_timeout_ms: COMMAND_TEARDOWN_TIMEOUT_MS,
        }
    }

    fn run_jj(&self, subcommand_args: &[&str]) -> PortResult<ExecutionOutput> {
        self.run_jj_with_codes(subcommand_args, vec![0])
    }

    fn run_jj_with_codes(
        &self,
        subcommand_args: &[&str],
        accepted_exit_codes: Vec<i32>,
    ) -> PortResult<ExecutionOutput> {
        let mut args: Vec<OsString> = Vec::with_capacity(subcommand_args.len().saturating_add(6));
        args.extend([
            "--repository".into(),
            self.config.workspace_path.as_os_str().to_owned(),
            "--no-pager".into(),
            "--color".into(),
            "never".into(),
        ]);
        args.extend(subcommand_args.iter().map(OsString::from));

        let path_env = join_parent_dirs(&[&self.config.jj_executable, &self.config.git_executable]);
        let request = RunRequest {
            command: CommandSpec {
                program: self.config.jj_executable.clone(),
                args,
                current_dir: self.config.workspace_path.clone(),
                environment_mode: EnvironmentMode::Clear,
                environment: vec![
                    ("PATH".into(), path_env),
                    ("JJ_CONFIG".into(), JJ_CONFIG_NONE.into()),
                    ("JJ_USER".into(), DEFAULT_INTEGRATOR_USER.into()),
                    ("JJ_EMAIL".into(), DEFAULT_INTEGRATOR_EMAIL.into()),
                ],
                input: Input::Null,
            },
            limits: self.execution_limits(self.config.command_timeout_ms),
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: OutcomePolicy::new(accepted_exit_codes, true, false)
                .map_err(|_| infra("outcome_policy_invalid", "invalid jj outcome policy"))?,
        };
        let output = bounded_exec::run(request)
            .map_err(|err| infra("jj_spawn_failed", format!("jj invocation failed: {err}")))?;
        match output.disposition {
            Disposition::Succeeded => Ok(output),
            Disposition::TimedOut => Err(timed_out("jj_timed_out", "jj command timed out")),
            Disposition::Cancelled => Err(PortFailure::Cancelled(InfrastructureFailure {
                code: "jj_cancelled".to_owned(),
                message: "jj command was cancelled".to_owned(),
            })),
            Disposition::OutputLimitExceeded(_) => Err(infra(
                "jj_output_truncated",
                "jj command stdout exceeded bounded capture limit",
            )),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                Err(infra(
                    "jj_command_failed",
                    format!(
                        "jj {:?} failed with {:?}: {}",
                        subcommand_args.first().copied().unwrap_or(""),
                        output.exit_code,
                        stderr.trim()
                    ),
                ))
            }
        }
    }

    fn run_regenerator(&self, id: &str, command: &RegeneratorCommand) -> PortResult<()> {
        let timeout_ms = command.timeout_ms.unwrap_or(self.config.command_timeout_ms);
        let mut env_pairs: Vec<(OsString, OsString)> =
            Vec::with_capacity(command.env.len().saturating_add(1));
        if !command.env.contains_key("PATH") {
            let path_env = join_parent_dirs(&[
                &command.program,
                &self.config.jj_executable,
                &self.config.git_executable,
            ]);
            env_pairs.push(("PATH".into(), path_env));
        }
        for (key, value) in &command.env {
            env_pairs.push((key.into(), value.into()));
        }
        let request = RunRequest {
            command: CommandSpec {
                program: command.program.clone(),
                args: command.args.iter().map(OsString::from).collect(),
                current_dir: self.config.workspace_path.clone(),
                environment_mode: EnvironmentMode::Clear,
                environment: env_pairs,
                input: Input::Null,
            },
            limits: self.execution_limits(timeout_ms),
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: OutcomePolicy::new(vec![0], false, false)
                .map_err(|_| infra("outcome_policy_invalid", "invalid regenerator policy"))?,
        };
        let output = bounded_exec::run(request).map_err(|err| {
            infra(
                "regenerator_spawn_failed",
                format!("regenerator `{id}` failed to execute: {err}"),
            )
        })?;
        match output.disposition {
            Disposition::Succeeded => Ok(()),
            Disposition::TimedOut => Err(timed_out(
                "regenerator_timed_out",
                format!("regenerator `{id}` exceeded timeout ({timeout_ms}ms)"),
            )),
            Disposition::Cancelled => Err(PortFailure::Cancelled(InfrastructureFailure {
                code: "regenerator_cancelled".to_owned(),
                message: format!("regenerator `{id}` was cancelled"),
            })),
            Disposition::OutputLimitExceeded(_) => Err(infra(
                "regenerator_output_truncated",
                format!("regenerator `{id}` output exceeded capture limit"),
            )),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                Err(infra(
                    "regenerator_failed",
                    format!(
                        "regenerator `{id}` exited with {:?}: {}",
                        output.exit_code,
                        stderr.trim()
                    ),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SHA: &str = "123bf0fdc967918ba6dabb3d077b92e6580e2149";
    const SAMPLE_SHA_B: &str = "29894e5fef59ed8e96fb17c53d0f6d8f24c8a111";
    const SAMPLE_CHANGE: &str = "wnloytsvxwxwxtpqyuwxutmotlmslszv";

    fn sample_config() -> JjMergeTrainConfig {
        JjMergeTrainConfig::new(
            PathBuf::from("/tmp/integrator"),
            PathBuf::from("/usr/bin/jj"),
            PathBuf::from("/usr/bin/git"),
        )
    }

    #[test]
    fn config_defaults_to_dev_and_refuses_protected_branches() {
        let mut cfg = sample_config();
        assert_eq!(cfg.target_branch, "dev");
        assert!(cfg.validate().is_ok());

        for protected in ["main", "master"] {
            cfg.target_branch = protected.to_owned();
            cfg.allow_protected_target_override = false;
            let err = cfg.validate().err();
            assert_eq!(
                err.as_ref().map(|d| d.code.as_str()),
                Some("protected_target_branch")
            );
            assert!(JjMergeTrainShell::new(cfg.clone()).is_err());

            cfg.allow_protected_target_override = true;
            assert!(cfg.validate().is_ok());
        }
    }

    #[test]
    fn config_rejects_shell_regenerators_and_invalid_bounds() {
        let mut cfg = sample_config();
        for shell in ["/bin/sh", "/usr/bin/bash", "/usr/bin/zsh", "/bin/dash"] {
            cfg.regenerators.clear();
            cfg.regenerators.insert(
                "cargo-lock".to_owned(),
                RegeneratorCommand {
                    program: PathBuf::from(shell),
                    args: vec!["-c".to_owned(), "echo hi".to_owned()],
                    timeout_ms: None,
                    env: BTreeMap::new(),
                },
            );
            assert_eq!(
                cfg.validate().err().map(|d| d.code),
                Some("regenerator_shell_forbidden".to_owned()),
                "shell `{shell}` must be rejected"
            );
        }

        cfg.regenerators.clear();
        cfg.regenerators.insert(
            "cargo-lock".to_owned(),
            RegeneratorCommand {
                program: PathBuf::from("relative/bin"),
                args: vec![],
                timeout_ms: None,
                env: BTreeMap::new(),
            },
        );
        assert_eq!(
            cfg.validate().err().map(|d| d.code),
            Some("regenerator_program_not_absolute".to_owned())
        );

        let mut bad_timeout = sample_config();
        bad_timeout.command_timeout_ms = 0;
        assert_eq!(
            bad_timeout.validate().err().map(|d| d.code),
            Some("timeout_out_of_bounds".to_owned())
        );
    }

    #[test]
    fn validates_exact_revisions_and_rejects_revset_injection() {
        assert_eq!(
            revset_for_exact_revision(SAMPLE_SHA).ok().as_deref(),
            Some("commit_id(123bf0fdc967918ba6dabb3d077b92e6580e2149)")
        );
        assert_eq!(
            revset_for_exact_revision(SAMPLE_CHANGE).ok().as_deref(),
            Some("change_id(wnloytsvxwxwxtpqyuwxutmotlmslszv)")
        );
        for bad in [
            "",
            "HEAD",
            "@",
            "main",
            "all()",
            "123bf0fd",
            "123BF0FDC967918BA6DABB3D077B92E6580E2149",
            "--help",
            "change_id(a) | all()",
        ] {
            assert!(
                revset_for_exact_revision(bad).is_err(),
                "must reject `{bad}`"
            );
        }
    }

    #[test]
    fn parses_resolve_list_including_spaces_and_deletions() {
        let stdout = concat!(
            "del.txt                2-sided conflict including 1 deletion\n",
            "sub dir/my file.txt    2-sided conflict\n",
            "Cargo.lock             2-sided conflict\n",
        );
        let parsed = parse_resolve_list_output(stdout.as_bytes()).unwrap_or_else(|_| Vec::new());
        assert_eq!(
            parsed,
            vec![
                ResolvedConflictPath {
                    path: "Cargo.lock".to_owned(),
                    summary: "2-sided conflict".to_owned(),
                },
                ResolvedConflictPath {
                    path: "del.txt".to_owned(),
                    summary: "2-sided conflict including 1 deletion".to_owned(),
                },
                ResolvedConflictPath {
                    path: "sub dir/my file.txt".to_owned(),
                    summary: "2-sided conflict".to_owned(),
                },
            ]
        );
        assert!(parse_resolve_list_output(b"../escape    2-sided conflict\n").is_err());
    }

    #[test]
    fn extracts_exact_1_based_conflict_lines_for_lowercase_and_uppercase_markers() {
        let jj_047_sample = concat!(
            "line1\n",
            "<<<<<<< conflict 1 of 2\n",
            "%%%%%%% diff from: base\n",
            "-old\n",
            "+left\n",
            "+++++++ right\n",
            "right\n",
            ">>>>>>> conflict 1 of 2 ends\n",
            "middle\n",
            "<<<<<<< Conflict 2 of 2\n",
            "+++++++ side\n",
            ">>>>>>> Conflict 2 of 2 ends\n",
        );
        assert_eq!(
            extract_conflict_lines(jj_047_sample.as_bytes()),
            vec![2, 10]
        );

        let body_only = "a\nb\n%%%%%%% diff\n";
        assert_eq!(extract_conflict_lines(body_only.as_bytes()), vec![3]);

        let binary_or_empty = b"\x00\xff\xfe binary";
        assert_eq!(extract_conflict_lines(binary_or_empty), vec![1]);
    }

    #[test]
    fn checks_allowlist_diff_and_path_traversal() {
        assert_eq!(
            validate_allowed_path("./Cargo.lock").ok().as_deref(),
            Some("Cargo.lock")
        );
        for bad in ["", "/etc/passwd", "../Cargo.lock", "a/../b", "a\\b", "."] {
            assert!(validate_allowed_path(bad).is_err(), "must reject `{bad}`");
        }
        let allowed = BTreeSet::from(["Cargo.lock".to_owned()]);
        let clean = BTreeSet::from(["Cargo.lock".to_owned()]);
        assert!(check_allowlist_diff(&clean, &allowed).is_empty());

        let escaped = BTreeSet::from(["Cargo.lock".to_owned(), "src/lib.rs".to_owned()]);
        assert_eq!(
            check_allowlist_diff(&escaped, &allowed),
            vec!["src/lib.rs".to_owned()]
        );
    }

    #[test]
    fn builds_conditional_cas_push_args_and_detects_cas_drift() {
        let args = build_fast_forward_push_args(
            Path::new("/tmp/integrator"),
            "origin",
            "dev",
            false,
            SAMPLE_SHA_B,
            SAMPLE_SHA,
        )
        .unwrap_or_else(|_| Vec::new());
        let rendered: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            rendered,
            vec![
                "-C",
                "/tmp/integrator",
                "push",
                "--force-with-lease=refs/heads/dev:123bf0fdc967918ba6dabb3d077b92e6580e2149",
                "origin",
                "29894e5fef59ed8e96fb17c53d0f6d8f24c8a111:refs/heads/dev",
            ]
        );
        assert!(
            build_fast_forward_push_args(
                Path::new("/tmp/integrator"),
                "origin",
                "main",
                false,
                SAMPLE_SHA_B,
                SAMPLE_SHA,
            )
            .is_err()
        );
        assert!(is_cas_drift_stderr(
            " ! [rejected]        abc -> dev (stale info)"
        ));
        assert!(is_cas_drift_stderr(
            " ! [rejected]        abc -> dev (fetch first)"
        ));
        assert!(!is_cas_drift_stderr("fatal: unable to access remote"));
    }
}
