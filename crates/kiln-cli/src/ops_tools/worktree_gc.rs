//! Canonical OnixResearch repository & git worktree hygiene CLI (`onix-worktree-gc`).
//!
//! Pure core classification and claim-matching logic paired with a thin imperative shell
//! over `git`, filesystem discovery, and the Kiln HTTP claims API.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs;
use std::io::Write;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

fn write_fmt_best_effort(writer: &mut dyn Write, args: fmt::Arguments<'_>) {
    if let Err(err) = writer.write_fmt(args) {
        drop(err);
    }
}

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::common::{expand_tilde, resolve_path_lossy, shell_quote, which_on_path};

pub const DEFAULT_ROOTS: &[&str] = &["~/git/onix-core", "~/git/OnixResearch"];
pub const DEFAULT_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";
pub const DEFAULT_RUST_CACHE_POLICY: &str = "/etc/kiln/mantle-rust-cache-policy.json";
pub const RUSTC_WRAPPER_BIN: &str = "mantle-rustc-wrapper";

/// Resolve the user's home directory from `$HOME`.
#[must_use]
pub fn resolve_home_dir() -> Option<PathBuf> {
    resolve_home_dir_from(env::var_os("HOME"))
}

use crate::gc_tools::util::resolve_home_dir_from;

/// Resolve canonical repository roots using `ONIX_CORE_DIR`, `ONIX_RESEARCH_DIR`,
/// and `$HOME`-relative discovery (`$HOME/git/onix-core`, `$HOME/git/OnixResearch`).
#[must_use]
pub fn resolve_default_roots() -> Vec<PathBuf> {
    resolve_default_roots_with(|key| env::var_os(key))
}

fn resolve_default_roots_with<F>(get_env: F) -> Vec<PathBuf>
where
    F: Fn(&str) -> Option<std::ffi::OsString>,
{
    let home = resolve_home_dir_from(get_env("HOME"));
    let onix_core = get_env("ONIX_CORE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| match &home {
            Some(h) => h.join("git").join("onix-core"),
            None => PathBuf::from("~/git/onix-core"),
        });
    let onix_research = get_env("ONIX_RESEARCH_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| match &home {
            Some(h) => h.join("git").join("OnixResearch"),
            None => PathBuf::from("~/git/OnixResearch"),
        });
    vec![onix_core, onix_research]
}
pub const DEFAULT_CLAIMS_URL: &str = "http://127.0.0.1:8096/v1/claims";
pub const DEFAULT_WORKTREE_ROOT: &str = "~/.local/state/worktrees";
const CLAIMS_HTTP_TIMEOUT_SECS: u64 = 3;

pub const BUCKET_CLAIMED_SKIP: &str = "CLAIMED_SKIP";
pub const BUCKET_BROKEN_ADMIN: &str = "BROKEN_ADMIN";
pub const BUCKET_STALE_DIRTY: &str = "STALE_DIRTY";
pub const BUCKET_UNPUSHED: &str = "UNPUSHED";
pub const BUCKET_SAFE_PRUNE: &str = "SAFE_PRUNE";

pub const ALL_BUCKETS: &[&str] = &[
    BUCKET_CLAIMED_SKIP,
    BUCKET_BROKEN_ADMIN,
    BUCKET_STALE_DIRTY,
    BUCKET_UNPUSHED,
    BUCKET_SAFE_PRUNE,
];

/// Single entry parsed from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
    pub prunable_reason: Option<String>,
    pub is_main: bool,
}

/// Normalized open Kiln claim targeting a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimInfo {
    pub repository: String,
    pub fence: Option<i64>,
    pub holder_tool: Option<String>,
    pub holder_host: Option<String>,
    pub holder_session: Option<String>,
    pub scope_path: Option<String>,
}

/// Validated `owner/repo` slug parsed at the worktree audit boundary.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Hash, Serialize)]
#[serde(transparent)]
pub struct WorktreeRepoSlug(String);

impl WorktreeRepoSlug {
    /// Validate and normalize a repository `owner/repo` slug using `kiln_types`.
    ///
    /// # Errors
    /// Returns an error string when `raw` is not a valid `owner/repo` slug.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let normalized = raw.trim().to_ascii_lowercase();
        kiln_types::validate_repository_slug(
            &normalized,
            kiln_types::DEFAULT_MAX_REPOSITORY_BYTES,
            "repo_slug",
        )
        .map_err(|diag| diag.message)?;
        Ok(Self(normalized))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for WorktreeRepoSlug {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for WorktreeRepoSlug {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorktreeRepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WorktreeRepoSlug {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Classified secondary worktree record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeAuditItem {
    pub bucket: String,
    pub reason: String,
    pub worktree_path: String,
    pub canonical_repo: String,
    pub repo_slug: Option<WorktreeRepoSlug>,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
    pub stray_in_root: bool,
    pub claims: Vec<ClaimInfo>,
    pub applied_action: Option<String>,
    pub apply_error: Option<String>,
}

/// Structured report emitted by `scan` (JSON or formatted human report).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub apply: bool,
    pub roots: Vec<String>,
    pub claims_url: String,
    pub claims_status: String,
    pub claims_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub claimed_repos: Vec<String>,
    pub canonical_repo_count: usize,
    pub total_worktrees: usize,
    pub counts: BTreeMap<String, usize>,
    pub worktrees: Vec<WorktreeAuditItem>,
    pub stray_non_git_dirs: Vec<String>,
}

// ---------------------------------------------------------------------------
// Pure core functions
// ---------------------------------------------------------------------------

/// Extract normalized lowercase `owner/repo` from a Git remote URL.
///
/// Returns `None` for non-repository-slug transports (`aspen://`, `rad://`, `rad::`,
/// or bare local filesystem paths).
#[must_use]
pub fn parse_remote_repo_slug(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("aspen://")
        || trimmed.starts_with("rad://")
        || trimmed.starts_with("rad::")
    {
        return None;
    }

    // URL transport: (http|https|ssh|git)://[user@]host/owner/repo[.git][/]
    let url_rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"));
    if let Some(after_scheme) = url_rest {
        let (host_part, path_part) = after_scheme.split_once('/')?;
        if host_part.is_empty() || host_part.chars().any(char::is_whitespace) {
            return None;
        }
        return parse_owner_repo_path(path_part);
    }

    // SCP-like syntax: [user@]host:owner/repo[.git][/]
    if let Some((left, right)) = trimmed.split_once(':') {
        if left.is_empty()
            || left.contains('/')
            || left.chars().any(char::is_whitespace)
            || right.is_empty()
        {
            return None;
        }
        return parse_owner_repo_path(right);
    }

    None
}

fn parse_owner_repo_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_end_matches('/');
    let (owner, repo_raw) = trimmed.split_once('/')?;
    if owner.is_empty()
        || repo_raw.is_empty()
        || owner.chars().any(char::is_whitespace)
        || repo_raw.contains('/')
        || repo_raw.chars().any(char::is_whitespace)
    {
        return None;
    }
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    if repo.is_empty() {
        return None;
    }
    Some(format!("{}/{}", owner.to_lowercase(), repo.to_lowercase()))
}

fn parse_kiln2_scope_target(raw_scope: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw_scope.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let target = parts.next()?;
    let slug = WorktreeRepoSlug::parse(target).ok()?;
    let scope_path = parts
        .next()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned);
    Some((slug.as_str().to_owned(), scope_path))
}

fn extract_claim_holder(
    obj: &serde_json::Map<String, Value>,
) -> (Option<String>, Option<String>, Option<String>) {
    let holder = obj.get("holder").and_then(Value::as_object);
    let holder_tool = holder
        .and_then(|h| h.get("tool"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let holder_host = holder
        .and_then(|h| h.get("host"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("host").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    let holder_session = holder
        .and_then(|h| h.get("session"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("session_id").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    (holder_tool, holder_host, holder_session)
}

fn collect_claim_repo_entries(
    obj: &serde_json::Map<String, Value>,
    by_repo: &mut BTreeMap<String, Vec<ClaimInfo>>,
) {
    let fence = obj.get("fence").and_then(Value::as_i64);
    let (holder_tool, holder_host, holder_session) = extract_claim_holder(obj);

    // kiln2.claims-summary.v1 flat `scopes: ["Org/repo path", ...]`
    if let Some(scopes) = obj.get("scopes").and_then(Value::as_array) {
        for raw_scope in scopes {
            if let Some(scope_str) = raw_scope.as_str()
                && let Some((norm_repo, scope_path)) = parse_kiln2_scope_target(scope_str)
            {
                by_repo
                    .entry(norm_repo.clone())
                    .or_default()
                    .push(ClaimInfo {
                        repository: norm_repo,
                        fence,
                        holder_tool: holder_tool.clone(),
                        holder_host: holder_host.clone(),
                        holder_session: holder_session.clone(),
                        scope_path,
                    });
            }
        }
    }

    // Legacy nested `scope.target.repository`
    if let Some(scope) = obj.get("scope").and_then(Value::as_object)
        && let Some(target) = scope.get("target").and_then(Value::as_object)
        && let Some(repo) = target.get("repository").and_then(Value::as_str)
        && let Ok(slug) = WorktreeRepoSlug::parse(repo)
    {
        let norm_repo = slug.as_str().to_owned();
        let scope_path = match scope.get("path") {
            Some(Value::Object(pmap)) => pmap
                .get("path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        by_repo
            .entry(norm_repo.clone())
            .or_default()
            .push(ClaimInfo {
                repository: norm_repo,
                fence,
                holder_tool,
                holder_host,
                holder_session,
                scope_path,
            });
    }
}

/// Parse `/v1/claims` JSON into `{lowercase_owner_repo: [ClaimInfo, ...]}`.
///
/// Supports both `kiln2.claims-summary.v1` flat `scopes: ["Org/repo path"]` and legacy
/// nested `scope.target.repository` payloads. Fails closed when the payload reports
/// active claims (`total_active > 0` or non-empty active `claims`) yet zero repository
/// scopes are recognized.
pub fn parse_open_claim_repos(payload: &Value) -> Result<BTreeMap<String, Vec<ClaimInfo>>, String> {
    let (raw_claims, total_active) = match payload {
        Value::Object(map) => {
            let total_active = match map.get("total_active") {
                None => 0u64,
                Some(v) => v.as_u64().ok_or_else(|| {
                    String::from(
                        "Claims payload 'total_active' field must be a non-negative integer",
                    )
                })?,
            };
            let claims = match map.get("claims") {
                Some(Value::Array(arr)) => arr.as_slice(),
                None => &[],
                Some(_) => {
                    return Err(String::from("Claims payload 'claims' field must be a list"));
                }
            };
            (claims, total_active)
        }
        Value::Array(arr) => (arr.as_slice(), 0u64),
        _ => return Err(String::from("Claims payload must be a JSON object or list")),
    };

    let mut by_repo: BTreeMap<String, Vec<ClaimInfo>> = BTreeMap::new();
    let mut active_entries = 0usize;
    for entry in raw_claims {
        let Some(obj) = entry.as_object() else {
            return Err(String::from(
                "Claims payload contains a non-object entry; failing closed",
            ));
        };
        let state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("open")
            .to_ascii_lowercase();
        if state != "open" && state != "active" {
            continue;
        }
        active_entries = active_entries.saturating_add(1);
        collect_claim_repo_entries(obj, &mut by_repo);
    }

    if (total_active > 0 || active_entries > 0) && by_repo.is_empty() {
        return Err(format!(
            "Claims payload reports active claims (total_active={total_active}, active_entries={active_entries}) but zero repository scopes were recognized; failing closed"
        ));
    }
    Ok(by_repo)
}

/// Parse `git worktree list --porcelain` output into `WorktreeEntry` records.
#[must_use]
pub fn parse_worktree_porcelain(output: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut path: Option<String> = None;
    let mut head: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut detached = false;
    let mut bare = false;
    let mut locked = false;
    let mut prunable = false;
    let mut prunable_reason: Option<String> = None;

    let flush = |entries: &mut Vec<WorktreeEntry>,
                 path: &mut Option<String>,
                 head: &mut Option<String>,
                 branch: &mut Option<String>,
                 detached: &mut bool,
                 bare: &mut bool,
                 locked: &mut bool,
                 prunable: &mut bool,
                 prunable_reason: &mut Option<String>| {
        if let Some(p) = path.take() {
            let is_main = entries.is_empty();
            entries.push(WorktreeEntry {
                path: p,
                head: head.take(),
                branch: branch.take(),
                detached: *detached,
                bare: *bare,
                locked: *locked,
                prunable: *prunable,
                prunable_reason: prunable_reason.take(),
                is_main,
            });
        }
        *head = None;
        *branch = None;
        *detached = false;
        *bare = false;
        *locked = false;
        *prunable = false;
        *prunable_reason = None;
    };

    for raw_line in output.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            flush(
                &mut entries,
                &mut path,
                &mut head,
                &mut branch,
                &mut detached,
                &mut bare,
                &mut locked,
                &mut prunable,
                &mut prunable_reason,
            );
            continue;
        }
        if let Some(rest) = line.strip_prefix("worktree ") {
            flush(
                &mut entries,
                &mut path,
                &mut head,
                &mut branch,
                &mut detached,
                &mut bare,
                &mut locked,
                &mut prunable,
                &mut prunable_reason,
            );
            path = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("HEAD ") {
            head = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("branch ") {
            branch = Some(rest.to_owned());
        } else if line == "detached" {
            detached = true;
        } else if line == "bare" {
            bare = true;
        } else if line == "locked" || line.starts_with("locked ") {
            locked = true;
        } else if line == "prunable" {
            prunable = true;
            prunable_reason = None;
        } else if let Some(rest) = line.strip_prefix("prunable ") {
            prunable = true;
            prunable_reason = Some(rest.to_owned());
        }
    }

    flush(
        &mut entries,
        &mut path,
        &mut head,
        &mut branch,
        &mut detached,
        &mut bare,
        &mut locked,
        &mut prunable,
        &mut prunable_reason,
    );
    entries
}

/// Whether a repository currently holds an open Kiln claim.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WorktreeClaimStatus {
    Unclaimed,
    Claimed,
}

/// Whether a secondary worktree's admin metadata and directory are healthy.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WorktreeAdminHealth {
    Healthy,
    MissingOrPrunable,
}

/// Whether `scan_and_maybe_apply` enforces live Kiln claims or ignores them.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ClaimCheckPolicy {
    Enforce,
    Ignore,
}

/// Whether `scan_and_maybe_apply` runs in read-only dry-run mode or mutates worktrees.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PruneExecutionMode {
    DryRun,
    Apply,
}

/// Whether `configure_worktree_rust_cache_with` attempts LAN cache auto-configuration.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RustCacheMode {
    AutoConfigure,
    Disabled,
}

/// Classify a secondary worktree into one of the five canonical buckets.
#[must_use]
pub fn classify_worktree(
    claim_status: WorktreeClaimStatus,
    admin_health: WorktreeAdminHealth,
    is_clean: Option<bool>,
    is_pushed_to_remote: Option<bool>,
    dirty_error: Option<&str>,
) -> (&'static str, String) {
    if claim_status == WorktreeClaimStatus::Claimed {
        return (
            BUCKET_CLAIMED_SKIP,
            String::from("repo has an active Kiln claim"),
        );
    }
    if admin_health == WorktreeAdminHealth::MissingOrPrunable {
        return (
            BUCKET_BROKEN_ADMIN,
            String::from("worktree directory missing or prunable in git admin"),
        );
    }
    if let Some(err) = dirty_error {
        return (
            BUCKET_STALE_DIRTY,
            format!("failed to inspect working tree ({err})"),
        );
    }
    if is_clean != Some(true) {
        return (
            BUCKET_STALE_DIRTY,
            String::from("working tree has staged, unstaged, or untracked changes"),
        );
    }
    if is_pushed_to_remote != Some(true) {
        return (
            BUCKET_UNPUSHED,
            String::from("HEAD is not an ancestor of any refs/remotes/* ref"),
        );
    }
    (
        BUCKET_SAFE_PRUNE,
        String::from("unclaimed, clean tree, HEAD is an ancestor of a remote-tracking ref"),
    )
}

/// Return `true` if a top-level root entry name matches known stray patterns.
#[must_use]
pub fn is_stray_worktree_name(name: &str) -> bool {
    if name.starts_with("chaoscontrol-") || name.starts_with("octet-") || name.contains("-wt-") {
        return true;
    }
    if let Some(rest) = name.strip_prefix("aspen-w")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    if ends_with_dash_eight_digits(name) {
        return true;
    }
    false
}

fn ends_with_dash_eight_digits(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 9 {
        return false;
    }
    let split_idx = bytes.len().saturating_sub(9);
    let Some(tail) = bytes.get(split_idx..) else {
        return false;
    };
    tail.first() == Some(&b'-')
        && tail
            .get(1..)
            .is_some_and(|digits| digits.len() == 8 && digits.iter().all(u8::is_ascii_digit))
}

/// Validate `<org/repo>` and `<slug>` for `onix-worktree-gc new`.
pub fn validate_new_args(repo_arg: &str, slug: &str) -> Result<(String, String, String), String> {
    let parts: Vec<&str> = repo_arg.trim().split('/').collect();
    let (Some(&org), Some(&repo)) = (parts.first(), parts.get(1)) else {
        return Err(format!("Expected <org/repo>, got {repo_arg:?}"));
    };
    if parts.len() != 2 || org.is_empty() || repo.is_empty() {
        return Err(format!("Expected <org/repo>, got {repo_arg:?}"));
    }
    let clean_slug = slug.trim();
    if clean_slug.is_empty() {
        return Err(String::from("Slug must not be empty"));
    }
    for part in [org, repo, clean_slug] {
        if part == "."
            || part == ".."
            || part.contains('/')
            || part.contains('\\')
            || part.starts_with('-')
        {
            return Err(format!("Unsafe path component: {part:?}"));
        }
    }
    Ok((org.to_owned(), repo.to_owned(), clean_slug.to_owned()))
}

/// Format scan/apply results for human operators.
#[must_use]
pub fn format_human_report(report: &ScanReport) -> String {
    let mut lines = Vec::with_capacity(
        report
            .worktrees
            .len()
            .saturating_mul(4)
            .saturating_add(ALL_BUCKETS.len().saturating_mul(2))
            .saturating_add(16),
    );
    let mode = if report.apply { "APPLY" } else { "DRY-RUN" };
    lines.push(format!("onix-worktree-gc ({mode})"));
    lines.push(format!("Roots: {}", report.roots.join(", ")));
    lines.push(format!(
        "Canonical repos: {} | Secondary worktrees: {}",
        report.canonical_repo_count, report.total_worktrees
    ));

    match report.claims_status.as_str() {
        "loaded" => lines.push(format!(
            "Kiln claims: loaded {} claimed repo(s) from {}",
            report.claimed_repos.len(),
            report.claims_url
        )),
        "ignored" => lines.push(String::from("Kiln claims: IGNORED (--ignore-claims)")),
        _ => lines.push(format!(
            "Kiln claims: WARNING unreachable ({})",
            report.claims_error.as_deref().unwrap_or("unknown error")
        )),
    }

    let summary_parts: Vec<String> = ALL_BUCKETS
        .iter()
        .map(|b| format!("{b}={}", report.counts.get(*b).copied().unwrap_or(0)))
        .collect();
    lines.push(format!("Buckets: {}", summary_parts.join(" | ")));

    let stray_count = report.worktrees.iter().filter(|w| w.stray_in_root).count();
    if stray_count > 0 {
        lines.push(format!(
            "Stray top-level worktrees under root(s): {stray_count}"
        ));
    }

    for &bucket in ALL_BUCKETS {
        let items: Vec<&WorktreeAuditItem> = report
            .worktrees
            .iter()
            .filter(|w| w.bucket == bucket)
            .collect();
        if items.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(format!("[{bucket}] ({})", items.len()));
        for item in items {
            let repo_label = item
                .repo_slug
                .as_deref()
                .or_else(|| {
                    Path::new(&item.canonical_repo)
                        .file_name()
                        .and_then(|s| s.to_str())
                })
                .unwrap_or(&item.canonical_repo);
            let mut flags = Vec::new();
            if item.stray_in_root {
                flags.push(String::from("stray-root"));
            }
            if item.locked {
                flags.push(String::from("locked"));
            }
            if let Some(ref br) = item.branch {
                flags.push(br.strip_prefix("refs/heads/").unwrap_or(br).to_owned());
            } else if item.detached {
                flags.push(String::from("detached"));
            }
            if let Some(ref action) = item.applied_action {
                flags.push(format!("action={action}"));
            }
            if let Some(ref err) = item.apply_error {
                flags.push(format!("error={err}"));
            }
            let flag_str = if flags.is_empty() {
                String::new()
            } else {
                format!(" ({})", flags.join(", "))
            };
            lines.push(format!(
                "  - {} [{repo_label}]{flag_str}",
                item.worktree_path
            ));
        }
    }

    if !report.stray_non_git_dirs.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "[STRAY_NON_GIT_DIRS] ({}) (informational only; never auto-deleted)",
            report.stray_non_git_dirs.len()
        ));
        for p in &report.stray_non_git_dirs {
            lines.push(format!("  - {p}"));
        }
    }

    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Thin imperative shell
// ---------------------------------------------------------------------------

struct GitOutput {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_git(repo_or_wt: &Path, args: &[&str]) -> GitOutput {
    match Command::new("git")
        .arg("-C")
        .arg(repo_or_wt)
        .args(args)
        .output()
    {
        Ok(out) => GitOutput {
            code: out.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        },
        Err(err) => GitOutput {
            code: 1,
            stdout: String::new(),
            stderr: format!("failed to spawn git: {err}"),
        },
    }
}

/// Fetch and parse open claims from the Kiln HTTP API.
pub fn fetch_open_claims(claims_url: &str) -> Result<BTreeMap<String, Vec<ClaimInfo>>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(CLAIMS_HTTP_TIMEOUT_SECS))
        .build();
    let resp = agent
        .get(claims_url)
        .set("Accept", "application/json")
        .call()
        .map_err(|err| err.to_string())?;
    let status = resp.status();
    if status != 200 {
        return Err(format!("HTTP {status} from {claims_url}"));
    }
    let body = resp
        .into_string()
        .map_err(|err| format!("failed reading response from {claims_url}: {err}"))?;
    let payload: Value = serde_json::from_str(&body)
        .map_err(|err| format!("invalid JSON from {claims_url}: {err}"))?;
    parse_open_claim_repos(&payload)
}

fn resolve_canonical_repo_from_git_file(git_file: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git_file).ok()?;
    for line in text.lines() {
        if let Some(raw_gitdir) = line.strip_prefix("gitdir:") {
            let trimmed = raw_gitdir.trim();
            let candidate = Path::new(trimmed);
            let full = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                git_file.parent()?.join(candidate)
            };
            let resolved = resolve_path_lossy(&full);
            let parent = resolved.parent()?;
            let grandparent = parent.parent()?;
            if parent.file_name().and_then(|s| s.to_str()) == Some("worktrees")
                && grandparent.file_name().and_then(|s| s.to_str()) == Some(".git")
            {
                return grandparent.parent().map(resolve_path_lossy);
            }
        }
    }
    None
}

/// Discover canonical repos, top-level stray linked worktrees, and stray non-git dirs.
#[must_use]
pub fn discover_roots(roots: &[PathBuf]) -> (Vec<PathBuf>, BTreeSet<PathBuf>, Vec<String>) {
    let mut canonical_repos = Vec::new();
    let mut seen_repos = BTreeSet::new();
    let mut stray_top_level_worktrees = BTreeSet::new();
    let mut stray_non_git_dirs = Vec::new();

    let mut add_repo = |repo_path: &Path| {
        let resolved = resolve_path_lossy(repo_path);
        if !seen_repos.contains(&resolved) && resolved.join(".git").is_dir() {
            seen_repos.insert(resolved.clone());
            canonical_repos.push(resolved);
        }
    };

    for raw_root in roots {
        let root = expand_tilde(&raw_root.to_string_lossy());
        if !root.exists() {
            continue;
        }
        let resolved_root = resolve_path_lossy(&root);
        if resolved_root.join(".git").is_dir() {
            add_repo(&resolved_root);
        }
        if !resolved_root.is_dir() {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&resolved_root) else {
            continue;
        };
        let mut children: Vec<PathBuf> =
            read_dir.filter_map(|e| e.ok().map(|x| x.path())).collect();
        children.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        stray_non_git_dirs.reserve(children.len());

        for child in children {
            let Some(name) = child.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !child.is_dir() || name.starts_with('.') {
                continue;
            }
            let child_git = child.join(".git");
            if child_git.is_dir() {
                add_repo(&child);
            } else if child_git.is_file() {
                stray_top_level_worktrees.insert(resolve_path_lossy(&child));
                if let Some(parent_repo) = resolve_canonical_repo_from_git_file(&child_git) {
                    add_repo(&parent_repo);
                }
            } else if is_stray_worktree_name(name) {
                stray_non_git_dirs.push(resolve_path_lossy(&child).to_string_lossy().into_owned());
            }
        }
    }

    (
        canonical_repos,
        stray_top_level_worktrees,
        stray_non_git_dirs,
    )
}

/// Return normalized `owner/repo` slugs from `origin` and `github` remotes.
#[must_use]
pub fn get_repo_remote_slugs(repo_path: &Path) -> Vec<String> {
    let res = run_git(repo_path, &["remote", "-v"]);
    if res.code != 0 {
        return Vec::new();
    }
    let lines: Vec<&str> = res.stdout.lines().collect();
    let mut slugs = Vec::with_capacity(lines.len());
    let mut seen = BTreeSet::new();
    for line in lines {
        let mut parts = line.split_whitespace();
        let (Some(remote_name), Some(remote_url)) = (parts.next(), parts.next()) else {
            continue;
        };
        if remote_name != "origin" && remote_name != "github" {
            continue;
        }
        if let Some(slug) = parse_remote_repo_slug(remote_url)
            && seen.insert(slug.clone())
        {
            slugs.push(slug);
        }
    }
    slugs
}

fn is_head_ancestor_of_remote(
    repo_path: &Path,
    head_sha: Option<&str>,
    cache: &mut BTreeMap<(PathBuf, String), bool>,
) -> bool {
    let Some(sha) = head_sha.filter(|s| !s.is_empty()) else {
        return false;
    };
    let key = (repo_path.to_path_buf(), sha.to_owned());
    if let Some(&cached) = cache.get(&key) {
        return cached;
    }
    let res = run_git(
        repo_path,
        &["for-each-ref", "--contains", sha, "refs/remotes/"],
    );
    let pushed = res.code == 0 && !res.stdout.trim().is_empty();
    cache.insert(key, pushed);
    pushed
}

fn check_worktree_clean(wt_path: &Path) -> (Option<bool>, Option<String>) {
    let res = run_git(wt_path, &["status", "--porcelain=v1", "-uall"]);
    if res.code != 0 {
        let err = if res.stderr.trim().is_empty() {
            format!("git status exited {}", res.code)
        } else {
            res.stderr.trim().to_owned()
        };
        return (None, Some(err));
    }
    (Some(res.stdout.trim().is_empty()), None)
}

fn is_under_root_top_level(wt_path: &Path, roots: &[PathBuf]) -> bool {
    let resolved = resolve_path_lossy(wt_path);
    let Some(resolved_parent) = resolved.parent() else {
        return false;
    };
    for root in roots {
        let expanded = expand_tilde(&root.to_string_lossy());
        if expanded.exists() && resolve_path_lossy(&expanded) == resolved_parent {
            return true;
        }
    }
    false
}

/// Scan worktrees across `roots`, classify them, and optionally prune safe entries.
#[must_use]
pub fn scan_and_maybe_apply(
    roots: &[PathBuf],
    claims_url: &str,
    claim_policy: ClaimCheckPolicy,
    execution_mode: PruneExecutionMode,
) -> (i32, ScanReport) {
    let ignore_claims = claim_policy == ClaimCheckPolicy::Ignore;
    let apply = execution_mode == PruneExecutionMode::Apply;
    let expanded_root_strings: Vec<String> = roots
        .iter()
        .map(|r| {
            expand_tilde(&r.to_string_lossy())
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    let mut claims_by_repo: BTreeMap<String, Vec<ClaimInfo>> = BTreeMap::new();
    let claims_status: String;
    let mut claims_error: Option<String> = None;

    if ignore_claims {
        claims_status = String::from("ignored");
    } else {
        match fetch_open_claims(claims_url) {
            Ok(map) => {
                claims_by_repo = map;
                claims_status = String::from("loaded");
            }
            Err(err) => {
                claims_status = String::from("unreachable");
                claims_error = Some(err);
            }
        }
    }

    if apply && claims_status != "loaded" && !ignore_claims {
        let counts: BTreeMap<String, usize> =
            ALL_BUCKETS.iter().map(|&b| (b.to_owned(), 0)).collect();
        let err_detail = claims_error.as_deref().unwrap_or("unreachable");
        let report = ScanReport {
            apply,
            roots: expanded_root_strings,
            claims_url: claims_url.to_owned(),
            claims_status,
            claims_error: claims_error.clone(),
            error: Some(format!(
                "Refusing --apply because Kiln claims endpoint {claims_url:?} is unreachable ({err_detail}). Pass --ignore-claims to override."
            )),
            claimed_repos: Vec::new(),
            canonical_repo_count: 0,
            total_worktrees: 0,
            counts,
            worktrees: Vec::new(),
            stray_non_git_dirs: Vec::new(),
        };
        return (2, report);
    }

    let (canonical_repos, stray_top_level_set, stray_non_git_dirs) = discover_roots(roots);
    let mut ancestor_cache = BTreeMap::new();
    let mut seen_worktrees = BTreeSet::new();
    let mut items = Vec::new();
    let mut repos_with_broken_admin_unclaimed = BTreeSet::new();

    for repo in &canonical_repos {
        let remote_slugs = get_repo_remote_slugs(repo);
        let claim_capacity: usize = remote_slugs
            .iter()
            .filter_map(|slug| claims_by_repo.get(slug))
            .map(Vec::len)
            .sum();
        let mut matched_claims = Vec::with_capacity(claim_capacity);
        let mut matched_slug = remote_slugs.first().cloned();
        for slug in &remote_slugs {
            if let Some(repo_claims) = claims_by_repo.get(slug) {
                matched_claims.extend(repo_claims.iter().cloned());
                matched_slug = Some(slug.clone());
            }
        }
        let is_claimed = !matched_claims.is_empty();

        let wt_res = run_git(repo, &["worktree", "list", "--porcelain"]);
        if wt_res.code != 0 {
            continue;
        }
        let entries = parse_worktree_porcelain(&wt_res.stdout);
        items.reserve(entries.len());

        for entry in entries {
            if entry.is_main {
                continue;
            }
            let wt_path = PathBuf::from(&entry.path);
            let resolved_wt = if wt_path.exists() {
                resolve_path_lossy(&wt_path)
            } else {
                wt_path.clone()
            };
            if !seen_worktrees.insert(resolved_wt.clone()) {
                continue;
            }

            let missing_or_prunable = entry.prunable || !wt_path.exists();
            let mut is_clean: Option<bool> = None;
            let mut dirty_err: Option<String> = None;
            let mut is_pushed: Option<bool> = None;

            if !is_claimed && !missing_or_prunable {
                let (clean, err) = check_worktree_clean(&wt_path);
                is_clean = clean;
                dirty_err = err;
                if is_clean == Some(true) {
                    let head_sha = if let Some(ref h) = entry.head {
                        Some(h.clone())
                    } else {
                        let rev_res = run_git(&wt_path, &["rev-parse", "--verify", "HEAD"]);
                        (rev_res.code == 0).then(|| rev_res.stdout.trim().to_owned())
                    };
                    is_pushed = Some(is_head_ancestor_of_remote(
                        repo,
                        head_sha.as_deref(),
                        &mut ancestor_cache,
                    ));
                }
            }

            let claim_status = if is_claimed {
                WorktreeClaimStatus::Claimed
            } else {
                WorktreeClaimStatus::Unclaimed
            };
            let admin_health = if missing_or_prunable {
                WorktreeAdminHealth::MissingOrPrunable
            } else {
                WorktreeAdminHealth::Healthy
            };
            let (bucket, reason) = classify_worktree(
                claim_status,
                admin_health,
                is_clean,
                is_pushed,
                dirty_err.as_deref(),
            );

            let stray_in_root = stray_top_level_set.contains(&resolved_wt)
                || is_under_root_top_level(&wt_path, roots);

            let mut applied_action = None;
            let mut apply_error = None;

            if apply && bucket == BUCKET_SAFE_PRUNE {
                if entry.locked {
                    apply_error = Some(String::from("skipped locked worktree"));
                } else {
                    let wt_str = wt_path.to_string_lossy().into_owned();
                    let rm_res = run_git(repo, &["worktree", "remove", &wt_str]);
                    if rm_res.code == 0 {
                        applied_action = Some(String::from("removed"));
                    } else {
                        let msg = if rm_res.stderr.trim().is_empty() {
                            format!("exit {}", rm_res.code)
                        } else {
                            rm_res.stderr.trim().to_owned()
                        };
                        apply_error = Some(msg);
                    }
                }
            } else if apply && bucket == BUCKET_BROKEN_ADMIN && !is_claimed {
                repos_with_broken_admin_unclaimed.insert(repo.clone());
                applied_action = Some(String::from("pruned_admin"));
            }

            items.push(WorktreeAuditItem {
                bucket: bucket.to_owned(),
                reason,
                worktree_path: entry.path,
                canonical_repo: repo.to_string_lossy().into_owned(),
                repo_slug: matched_slug
                    .as_deref()
                    .and_then(|slug| WorktreeRepoSlug::parse(slug).ok()),
                branch: entry.branch,
                head: entry.head,
                detached: entry.detached,
                locked: entry.locked,
                prunable: missing_or_prunable,
                stray_in_root,
                claims: matched_claims.clone(),
                applied_action,
                apply_error,
            });
        }
    }

    if apply {
        let prune_errors: BTreeMap<String, String> = repos_with_broken_admin_unclaimed
            .iter()
            .filter_map(|repo| {
                let prune_res = run_git(repo, &["worktree", "prune"]);
                if prune_res.code == 0 {
                    return None;
                }
                let msg = if prune_res.stderr.trim().is_empty() {
                    format!("exit {}", prune_res.code)
                } else {
                    prune_res.stderr.trim().to_owned()
                };
                Some((repo.to_string_lossy().into_owned(), msg))
            })
            .collect();
        if !prune_errors.is_empty() {
            for item in &mut items {
                if item.bucket == BUCKET_BROKEN_ADMIN
                    && let Some(err) = prune_errors.get(&item.canonical_repo)
                {
                    item.applied_action = None;
                    item.apply_error = Some(err.clone());
                }
            }
        }
    }

    let mut counts: BTreeMap<String, usize> =
        ALL_BUCKETS.iter().map(|&b| (b.to_owned(), 0)).collect();
    for item in &items {
        let entry = counts.entry(item.bucket.clone()).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    let had_apply_error = items.iter().any(|i| i.apply_error.is_some());
    let report = ScanReport {
        apply,
        roots: expanded_root_strings,
        claims_url: claims_url.to_owned(),
        claims_status,
        claims_error,
        error: None,
        claimed_repos: claims_by_repo.keys().cloned().collect(),
        canonical_repo_count: canonical_repos.len(),
        total_worktrees: items.len(),
        counts,
        worktrees: items,
        stray_non_git_dirs,
    };
    (if had_apply_error { 1 } else { 0 }, report)
}

fn find_canonical_repo(org: &str, repo: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    let target_slug = format!("{}/{}", org.to_lowercase(), repo.to_lowercase());
    let (canonical_repos, _, _) = discover_roots(roots);
    for candidate in &canonical_repos {
        if get_repo_remote_slugs(candidate)
            .iter()
            .any(|s| s == &target_slug)
        {
            return Some(candidate.clone());
        }
    }
    for candidate in &canonical_repos {
        if candidate
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(repo))
        {
            return Some(candidate.clone());
        }
    }
    if let Some(home_path) = resolve_home_dir() {
        for fb in [
            home_path.join("git").join(org).join(repo),
            home_path.join("git").join(repo),
        ] {
            if fb.join(".git").is_dir() {
                return Some(resolve_path_lossy(&fb));
            }
        }
    }
    None
}

fn infer_repo_from_cwd() -> Option<String> {
    let cwd = env::current_dir().ok()?;
    let slugs = get_repo_remote_slugs(&cwd);
    if let Some(first) = slugs.into_iter().next() {
        return Some(first);
    }
    None
}

/// Detected local `mantle-rust-cache` wrapper binary, daemon socket, and policy file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustCacheDetection {
    pub wrapper: Option<PathBuf>,
    pub socket: Option<PathBuf>,
    pub policy: Option<PathBuf>,
}

/// Structured result of automatic LAN Rust compiler cache setup for a new worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RustCacheSetup {
    pub enabled: bool,
    pub status: String,
    pub wrapper: Option<String>,
    pub socket: Option<String>,
    pub policy: Option<String>,
    pub config_path: Option<String>,
    pub exclude_path: Option<String>,
    pub env_hints: BTreeMap<String, String>,
}

impl RustCacheSetup {
    fn inactive(
        status: impl Into<String>,
        wrapper: Option<String>,
        socket: Option<String>,
        policy: Option<String>,
    ) -> Self {
        Self {
            enabled: false,
            status: status.into(),
            wrapper,
            socket,
            policy,
            config_path: None,
            exclude_path: None,
            env_hints: BTreeMap::new(),
        }
    }

    /// Format exportable shell environment hints when `env_hints` is populated.
    #[must_use]
    pub fn export_hint_command(&self) -> Option<String> {
        if self.env_hints.is_empty() {
            return None;
        }
        let assignments: Vec<String> = self
            .env_hints
            .iter()
            .map(|(k, v)| format!("{k}={}", shell_quote(v)))
            .collect();
        Some(format!("export {}", assignments.join(" ")))
    }
}

/// Detect `mantle-rustc-wrapper`, an active local `mantle-rust-cache` daemon socket,
/// and the `MANTLE_RUST_CACHE_POLICY` file using injectable env and `PATH` lookup
/// hooks for deterministic testing.
#[must_use]
pub fn detect_rust_cache_with<E, W>(get_env: E, which_fn: W) -> RustCacheDetection
where
    E: Fn(&str) -> Option<std::ffi::OsString>,
    W: Fn(&str) -> Option<PathBuf>,
{
    let wrapper = which_fn(RUSTC_WRAPPER_BIN);
    let socket_candidates: Vec<PathBuf> = [
        get_env("KILN_MANTLE_RUST_CACHE_SOCKET"),
        get_env("MANTLE_RUST_CACHE_SOCKET"),
        get_env("MANTLE_RUST_CACHE_SOCK"),
    ]
    .into_iter()
    .flatten()
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .collect();
    let socket = if socket_candidates.is_empty() {
        let default_sock = PathBuf::from(DEFAULT_RUST_CACHE_SOCKET);
        default_sock.exists().then_some(default_sock)
    } else {
        socket_candidates.into_iter().find(|p| p.exists())
    };
    let policy_env = get_env("MANTLE_RUST_CACHE_POLICY")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let policy = match policy_env {
        Some(p) => p.is_file().then_some(p),
        None => {
            let default_policy = PathBuf::from(DEFAULT_RUST_CACHE_POLICY);
            default_policy.is_file().then_some(default_policy)
        }
    };
    RustCacheDetection {
        wrapper,
        socket,
        policy,
    }
}

/// Detect `mantle-rustc-wrapper` on `PATH`, an active local `mantle-rust-cache` socket,
/// and the `mantle-rust-cache` policy JSON file.
#[must_use]
pub fn detect_rust_cache() -> RustCacheDetection {
    detect_rust_cache_with(|k| env::var_os(k), which_on_path)
}

/// Format a TOML basic string, escaping quotes, backslashes, and all ASCII control
/// characters (`0x00..=0x1F`, `0x7F`).
#[must_use]
pub fn format_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().saturating_add(2));
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\x08' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\x0C' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) <= 0x1F || c == '\x7F' => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Render minimal `.cargo/config.toml` wiring `mantle-rustc-wrapper`,
/// `MANTLE_RUST_CACHE_POLICY`, and `MANTLE_RUST_CACHE_SOCKET`.
#[must_use]
pub fn render_cargo_rust_cache_config(wrapper: &Path, socket: &Path, policy: &Path) -> String {
    let wrapper_str = format_toml_basic_string(&wrapper.to_string_lossy());
    let policy_str = format_toml_basic_string(&policy.to_string_lossy());
    let socket_str = format_toml_basic_string(&socket.to_string_lossy());
    format!(
        "# Auto-configured by onix-worktree-gc new for local mantle-rust-cache.\n\
         # Excluded via git info/exclude so working tree status remains clean.\n\
         [build]\n\
         rustc-wrapper = {wrapper_str}\n\n\
         [env]\n\
         MANTLE_RUST_CACHE_POLICY = {policy_str}\n\
         MANTLE_RUST_CACHE_SOCKET = {socket_str}\n"
    )
}

/// Ensure `entry` is present in the repository's git `info/exclude` file.
///
/// Note: Git resolves `info/exclude` to the common git directory shared across
/// linked worktrees (`git rev-parse --git-path info/exclude`). Because Git never
/// ignores tracked files, excluding `/.cargo/config.toml` affects only untracked
/// local configs; callers must still verify `.cargo` and `.cargo/config*` are
/// safe to write before mutating `info/exclude`.
fn ensure_git_info_exclude_entry(worktree_path: &Path, entry: &str) -> Result<PathBuf, String> {
    let res = run_git(worktree_path, &["rev-parse", "--git-path", "info/exclude"]);
    if res.code != 0 {
        let detail = if res.stderr.trim().is_empty() {
            format!("git rev-parse --git-path info/exclude exited {}", res.code)
        } else {
            res.stderr.trim().to_owned()
        };
        return Err(detail);
    }
    let raw_exclude = res.stdout.trim();
    if raw_exclude.is_empty() {
        return Err(String::from(
            "git rev-parse --git-path info/exclude returned empty path",
        ));
    }
    let candidate = PathBuf::from(raw_exclude);
    let exclude_path = if candidate.is_absolute() {
        candidate
    } else {
        worktree_path.join(candidate)
    };
    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create exclude parent directory {}: {e}",
                parent.display()
            )
        })?;
    }
    let existing = match fs::read_to_string(&exclude_path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(format!(
                "failed to read git exclude file {}: {err}",
                exclude_path.display()
            ));
        }
    };
    let trimmed_entry = entry.trim();
    let alt_entry = trimmed_entry.trim_start_matches('/');
    let already_present = existing.lines().any(|line| {
        let l = line.trim();
        l == trimmed_entry || l == alt_entry
    });
    if !already_present {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(trimmed_entry);
        updated.push('\n');
        fs::write(&exclude_path, updated).map_err(|e| {
            format!(
                "failed to update git exclude file {}: {e}",
                exclude_path.display()
            )
        })?;
    }
    Ok(resolve_path_lossy(&exclude_path))
}

/// Configure local LAN Rust compiler cache inside a newly created worktree
/// without dirtying `git status`, following symlinks, or overwriting any existing
/// `.cargo/config.toml` / `.cargo/config`.
pub fn configure_worktree_rust_cache_with<E, W>(
    worktree_path: &Path,
    rust_cache_mode: RustCacheMode,
    get_env: E,
    which_fn: W,
) -> RustCacheSetup
where
    E: Fn(&str) -> Option<std::ffi::OsString>,
    W: Fn(&str) -> Option<PathBuf>,
{
    if rust_cache_mode == RustCacheMode::Disabled {
        return RustCacheSetup::inactive("disabled_by_flag", None, None, None);
    }
    if !worktree_path.join("Cargo.toml").is_file() {
        return RustCacheSetup::inactive("skipped_not_rust_repo", None, None, None);
    }

    let detected = detect_rust_cache_with(get_env, which_fn);
    let wrapper_str = detected
        .wrapper
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let socket_str = detected
        .socket
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let policy_str = detected
        .policy
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let (Some(wrapper_path), Some(socket_path), Some(policy_path)) =
        (detected.wrapper, detected.socket, detected.policy)
    else {
        let status = match (
            wrapper_str.is_some(),
            socket_str.is_some(),
            policy_str.is_some(),
        ) {
            (false, false, false) => "skipped_unavailable",
            (false, _, _) => "skipped_missing_wrapper",
            (true, false, _) => "skipped_missing_socket",
            (true, true, false) => "skipped_missing_policy",
            (true, true, true) => "skipped_unavailable",
        };
        return RustCacheSetup::inactive(status, wrapper_str, socket_str, policy_str);
    };

    let mut env_hints = BTreeMap::new();
    if let Some(ref w) = wrapper_str {
        env_hints.insert(String::from("RUSTC_WRAPPER"), w.clone());
    }
    if let Some(ref p) = policy_str {
        env_hints.insert(String::from("MANTLE_RUST_CACHE_POLICY"), p.clone());
    }
    if let Some(ref s) = socket_str {
        env_hints.insert(String::from("MANTLE_RUST_CACHE_SOCKET"), s.clone());
    }

    let cargo_dir = worktree_path.join(".cargo");
    let config_toml = cargo_dir.join("config.toml");
    let legacy_config = cargo_dir.join("config");

    // Inspect `.cargo`, `.cargo/config.toml`, and `.cargo/config` via `symlink_metadata`
    // BEFORE mutating `info/exclude` so symlinks, broken symlinks, or non-dir `.cargo`
    // never cause unintended writes or exclude mutations.
    let cargo_dir_existed = match fs::symlink_metadata(&cargo_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return RustCacheSetup {
                    enabled: false,
                    status: String::from("skipped_unsafe_cargo_dir"),
                    wrapper: wrapper_str,
                    socket: socket_str,
                    policy: policy_str,
                    config_path: Some(cargo_dir.to_string_lossy().into_owned()),
                    exclude_path: None,
                    env_hints,
                };
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            return RustCacheSetup {
                enabled: false,
                status: format!("error_stat_cargo_dir: {err}"),
                wrapper: wrapper_str,
                socket: socket_str,
                policy: policy_str,
                config_path: None,
                exclude_path: None,
                env_hints,
            };
        }
    };

    let config_toml_present = fs::symlink_metadata(&config_toml).is_ok();
    let legacy_config_present = fs::symlink_metadata(&legacy_config).is_ok();
    if config_toml_present || legacy_config_present {
        let existing_path = if config_toml_present {
            config_toml
        } else {
            legacy_config
        };
        return RustCacheSetup {
            enabled: false,
            status: String::from("skipped_existing_cargo_config"),
            wrapper: wrapper_str,
            socket: socket_str,
            policy: policy_str,
            config_path: Some(existing_path.to_string_lossy().into_owned()),
            exclude_path: None,
            env_hints,
        };
    }

    // Create `.cargo` before mutating `info/exclude` (empty dir is never shown by git status)
    // so a mkdir failure never mutates repo-shared `info/exclude`.
    if !cargo_dir_existed && let Err(err) = fs::create_dir(&cargo_dir) {
        return RustCacheSetup {
            enabled: false,
            status: format!("error_mkdir: {err}"),
            wrapper: wrapper_str,
            socket: socket_str,
            policy: policy_str,
            config_path: None,
            exclude_path: None,
            env_hints,
        };
    }

    // Add exclude entry before writing `.cargo/config.toml` so git status never sees it untracked.
    let exclude_path = match ensure_git_info_exclude_entry(worktree_path, "/.cargo/config.toml") {
        Ok(p) => p,
        Err(err) => {
            if !cargo_dir_existed && let Err(rm_err) = fs::remove_dir(&cargo_dir) {
                drop(rm_err);
            }
            return RustCacheSetup {
                enabled: false,
                status: format!("error_exclude: {err}"),
                wrapper: wrapper_str,
                socket: socket_str,
                policy: policy_str,
                config_path: None,
                exclude_path: None,
                env_hints,
            };
        }
    };

    let rendered = render_cargo_rust_cache_config(&wrapper_path, &socket_path, &policy_path);
    let write_res = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&config_toml)
        .and_then(|mut f| f.write_all(rendered.as_bytes()));
    if let Err(err) = write_res {
        if !cargo_dir_existed && let Err(rm_err) = fs::remove_dir(&cargo_dir) {
            drop(rm_err);
        }
        return RustCacheSetup {
            enabled: false,
            status: format!("error_write: {err}"),
            wrapper: wrapper_str,
            socket: socket_str,
            policy: policy_str,
            config_path: None,
            exclude_path: Some(exclude_path.to_string_lossy().into_owned()),
            env_hints,
        };
    }

    RustCacheSetup {
        enabled: true,
        status: String::from("configured"),
        wrapper: wrapper_str,
        socket: socket_str,
        policy: policy_str,
        config_path: Some(config_toml.to_string_lossy().into_owned()),
        exclude_path: Some(exclude_path.to_string_lossy().into_owned()),
        env_hints,
    }
}

/// Arguments for creating a new ephemeral worktree via `onix-worktree-gc new`.
#[derive(Debug, Clone)]
pub struct NewWorktreeArgs<'a> {
    pub repo_arg: &'a str,
    pub slug: &'a str,
    pub base_ref: Option<&'a str>,
    pub worktree_root: Option<&'a str>,
    pub roots: &'a [PathBuf],
    pub json_output: bool,
    pub no_rust_cache: bool,
}

/// Create a clean ephemeral worktree at `<worktree_root>/<org>/<repo>/<slug>`.
pub fn cmd_new(opts: &NewWorktreeArgs<'_>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    cmd_new_with(opts, |k| env::var_os(k), which_on_path, out, err)
}

/// Create a clean ephemeral worktree with injectable environment and PATH lookups for testing.
pub fn cmd_new_with<E, W>(
    opts: &NewWorktreeArgs<'_>,
    get_env: E,
    which_fn: W,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    E: Fn(&str) -> Option<std::ffi::OsString>,
    W: Fn(&str) -> Option<PathBuf>,
{
    let (org, repo, clean_slug) = match validate_new_args(opts.repo_arg, opts.slug) {
        Ok(parts) => parts,
        Err(msg) => {
            write_fmt_best_effort(err, format_args!("error: {msg}\n"));
            return 2;
        }
    };

    let Some(canonical) = find_canonical_repo(&org, &repo, opts.roots) else {
        let root_strs: Vec<String> = opts
            .roots
            .iter()
            .map(|r| r.to_string_lossy().into_owned())
            .collect();
        write_fmt_best_effort(
            err,
            format_args!(
                "error: canonical checkout for {org}/{repo} not found under {root_strs:?}\n"
            ),
        );
        return 1;
    };

    let raw_wt_root = opts
        .worktree_root
        .map(ToOwned::to_owned)
        .or_else(|| {
            get_env("ONIX_WORKTREE_ROOT")
                .map(|v| v.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| String::from(DEFAULT_WORKTREE_ROOT));
    let wt_root_expanded = expand_tilde(&raw_wt_root);
    let wt_root = if wt_root_expanded.exists() {
        resolve_path_lossy(&wt_root_expanded)
    } else {
        wt_root_expanded
    };
    let dest = wt_root.join(&org).join(&repo).join(&clean_slug);
    if dest.exists() {
        write_fmt_best_effort(
            err,
            format_args!("error: destination already exists: {}\n", dest.display()),
        );
        return 1;
    }

    if let Some(parent) = dest.parent()
        && let Err(e) = fs::create_dir_all(parent)
    {
        write_fmt_best_effort(
            err,
            format_args!(
                "error: failed to create parent directory {}: {e}\n",
                parent.display()
            ),
        );
        return 1;
    }

    let git_ref = opts.base_ref.unwrap_or("HEAD");
    let dest_str = dest.to_string_lossy().into_owned();
    let res = run_git(
        &canonical,
        &["worktree", "add", "--detach", &dest_str, git_ref],
    );
    if res.code != 0 {
        let msg = if !res.stderr.trim().is_empty() {
            res.stderr.trim().to_owned()
        } else if !res.stdout.trim().is_empty() {
            res.stdout.trim().to_owned()
        } else {
            format!("git worktree add exited {}", res.code)
        };
        write_fmt_best_effort(err, format_args!("error: {msg}\n"));
        return 1;
    }

    let rust_cache_mode = if opts.no_rust_cache {
        RustCacheMode::Disabled
    } else {
        RustCacheMode::AutoConfigure
    };
    let rust_cache =
        configure_worktree_rust_cache_with(&dest, rust_cache_mode, &get_env, &which_fn);

    if opts.json_output {
        let payload = serde_json::json!({
            "status": "created",
            "canonical_repo": canonical.to_string_lossy(),
            "worktree_path": dest.to_string_lossy(),
            "base_ref": git_ref,
            "rust_cache_status": rust_cache.status,
            "rust_cache": rust_cache,
        });
        if let Ok(text) = serde_json::to_string_pretty(&payload) {
            write_fmt_best_effort(out, format_args!("{text}\n"));
        }
    } else {
        write_fmt_best_effort(out, format_args!("{}\n", dest.display()));
        if rust_cache.status == "skipped_existing_cargo_config" {
            if let Some(hint) = rust_cache.export_hint_command() {
                write_fmt_best_effort(
                    err,
                    format_args!(
                        "note: rust_cache_status=skipped_existing_cargo_config (existing .cargo/config.toml preserved); to use LAN cache run: {hint}\n"
                    ),
                );
            } else {
                write_fmt_best_effort(
                    err,
                    format_args!(
                        "note: rust_cache_status=skipped_existing_cargo_config (existing .cargo/config.toml preserved)\n"
                    ),
                );
            }
        } else if rust_cache.status.starts_with("error_")
            || rust_cache.status == "skipped_unsafe_cargo_dir"
        {
            write_fmt_best_effort(
                err,
                format_args!("warning: rust_cache_status={}\n", rust_cache.status),
            );
        }
    }
    0
}

#[derive(Debug)]
enum ParsedCli {
    Help(String),
    Scan {
        apply: bool,
        json: bool,
        roots: Vec<PathBuf>,
        claims_url: String,
        ignore_claims: bool,
    },
    New {
        repo: String,
        slug: String,
        base_ref: Option<String>,
        worktree_root: Option<String>,
        roots: Vec<PathBuf>,
        json: bool,
        no_rust_cache: bool,
    },
}

const HELP_TEXT: &str = "\
usage: onix-worktree-gc [scan|new] [OPTIONS]

Subcommands:
  scan [--apply] [--json] [--roots DIR... | --root DIR] [--claims-url URL] [--ignore-claims]
      Audit (dry-run by default) and optionally prune safe worktrees.
  new <org/repo> <slug> [base_ref] [--worktree-root DIR] [--roots DIR...] [--no-rust-cache] [--json]
  new <slug> [--repo <org/repo>] [--base REF] [--root DIR] [--roots DIR...] [--no-rust-cache] [--json]
      Create an ephemeral worktree under $ONIX_WORKTREE_ROOT/<org>/<repo>/<slug>.
      Auto-wires mantle-rustc-wrapper + mantle-rust-cache in Rust repos without dirtying git status.
";

fn default_roots_vec() -> Vec<PathBuf> {
    resolve_default_roots()
}

fn parse_cli(raw_argv: &[String]) -> Result<ParsedCli, String> {
    let mut argv: Vec<&str> = raw_argv.iter().map(String::as_str).collect();
    if let Some(&first) = argv.first()
        && (first == "-h" || first == "--help")
    {
        return Ok(ParsedCli::Help(String::from(HELP_TEXT)));
    }
    if argv.is_empty()
        || (argv.first() != Some(&"scan")
            && argv.first() != Some(&"new")
            && argv.first().is_some_and(|s| s.starts_with('-')))
    {
        argv.insert(0, "scan");
    }

    let Some(&subcmd) = argv.first() else {
        return Err(String::from("missing subcommand"));
    };
    let rest = argv.get(1..).unwrap_or(&[]);

    match subcmd {
        "scan" => parse_scan_args(rest),
        "new" => parse_new_args(rest),
        other => Err(format!(
            "unknown subcommand {other:?} (expected 'scan' or 'new')"
        )),
    }
}

fn parse_scan_args(args: &[&str]) -> Result<ParsedCli, String> {
    parse_scan_args_with_resolver(args, |explicit| {
        super::common::resolve_kiln_claims_url(explicit)
    })
}

fn parse_scan_args_with_resolver<R>(args: &[&str], resolve_claims: R) -> Result<ParsedCli, String>
where
    R: Fn(Option<&str>) -> String,
{
    let mut apply = false;
    let mut json = false;
    let mut roots: Vec<PathBuf> = Vec::with_capacity(args.len());
    let mut explicit_claims_url: Option<String> = None;
    let mut ignore_claims = false;
    let mut idx = 0usize;

    while let Some(&arg) = args.get(idx) {
        match arg {
            "-h" | "--help" => return Ok(ParsedCli::Help(String::from(HELP_TEXT))),
            "--apply" => {
                apply = true;
                idx = idx.saturating_add(1);
            }
            "--json" => {
                json = true;
                idx = idx.saturating_add(1);
            }
            "--ignore-claims" => {
                ignore_claims = true;
                idx = idx.saturating_add(1);
            }
            "--claims-url" => {
                let Some(&val) = args.get(idx.saturating_add(1)) else {
                    return Err(String::from("--claims-url requires a value"));
                };
                explicit_claims_url = Some(val.to_owned());
                idx = idx.saturating_add(2);
            }
            "--root" => {
                let Some(&val) = args.get(idx.saturating_add(1)) else {
                    return Err(String::from("--root requires a path"));
                };
                roots.push(PathBuf::from(val));
                idx = idx.saturating_add(2);
            }
            "--roots" => {
                idx = idx.saturating_add(1);
                let mut added = 0usize;
                while let Some(&val) = args.get(idx) {
                    if val.starts_with('-') {
                        break;
                    }
                    roots.push(PathBuf::from(val));
                    added = added.saturating_add(1);
                    idx = idx.saturating_add(1);
                }
                if added == 0 {
                    return Err(String::from("--roots requires at least one path"));
                }
            }
            other => {
                if let Some(val) = other.strip_prefix("--claims-url=") {
                    explicit_claims_url = Some(val.to_owned());
                    idx = idx.saturating_add(1);
                } else if let Some(val) = other.strip_prefix("--root=") {
                    roots.push(PathBuf::from(val));
                    idx = idx.saturating_add(1);
                } else {
                    return Err(format!("unrecognized argument for scan: {other}"));
                }
            }
        }
    }

    if roots.is_empty() {
        roots = default_roots_vec();
    }
    let claims_url = resolve_claims(explicit_claims_url.as_deref());
    Ok(ParsedCli::Scan {
        apply,
        json,
        roots,
        claims_url,
        ignore_claims,
    })
}

fn parse_new_args(args: &[&str]) -> Result<ParsedCli, String> {
    let mut repo_flag: Option<String> = None;
    let mut base_flag: Option<String> = None;
    let mut worktree_root: Option<String> = None;
    let mut roots: Vec<PathBuf> = Vec::with_capacity(args.len());
    let mut json = false;
    let mut rust_cache_enabled = true;
    let mut positionals: Vec<String> = Vec::with_capacity(args.len());
    let mut idx = 0usize;

    while let Some(&arg) = args.get(idx) {
        match arg {
            "-h" | "--help" => return Ok(ParsedCli::Help(String::from(HELP_TEXT))),
            "--json" => {
                json = true;
                idx = idx.saturating_add(1);
            }
            "--no-rust-cache" => {
                rust_cache_enabled = false;
                idx = idx.saturating_add(1);
            }
            "--repo" => {
                let Some(&val) = args.get(idx.saturating_add(1)) else {
                    return Err(String::from("--repo requires <org/repo>"));
                };
                repo_flag = Some(val.to_owned());
                idx = idx.saturating_add(2);
            }
            "--base" => {
                let Some(&val) = args.get(idx.saturating_add(1)) else {
                    return Err(String::from("--base requires a git ref"));
                };
                base_flag = Some(val.to_owned());
                idx = idx.saturating_add(2);
            }
            "--worktree-root" | "--root" => {
                let Some(&val) = args.get(idx.saturating_add(1)) else {
                    return Err(format!("{arg} requires a directory path"));
                };
                worktree_root = Some(val.to_owned());
                idx = idx.saturating_add(2);
            }
            "--roots" => {
                idx = idx.saturating_add(1);
                let mut added = 0usize;
                while let Some(&val) = args.get(idx) {
                    if val.starts_with('-') {
                        break;
                    }
                    roots.push(PathBuf::from(val));
                    added = added.saturating_add(1);
                    idx = idx.saturating_add(1);
                }
                if added == 0 {
                    return Err(String::from("--roots requires at least one path"));
                }
            }
            "--" => {
                if let Some(rest) = args.get(idx.saturating_add(1)..) {
                    positionals.extend(rest.iter().map(|val| (*val).to_owned()));
                }
                break;
            }
            other => {
                if let Some(val) = other.strip_prefix("--repo=") {
                    repo_flag = Some(val.to_owned());
                    idx = idx.saturating_add(1);
                } else if let Some(val) = other.strip_prefix("--base=") {
                    base_flag = Some(val.to_owned());
                    idx = idx.saturating_add(1);
                } else if let Some(val) = other
                    .strip_prefix("--worktree-root=")
                    .or_else(|| other.strip_prefix("--root="))
                {
                    worktree_root = Some(val.to_owned());
                    idx = idx.saturating_add(1);
                } else if other.starts_with("--") {
                    return Err(format!("unrecognized argument for new: {other}"));
                } else {
                    positionals.push(other.to_owned());
                    idx = idx.saturating_add(1);
                }
            }
        }
    }

    if roots.is_empty() {
        roots = default_roots_vec();
    }

    // Support both:
    //   new <org/repo> <slug> [base_ref]
    //   new <slug> [--repo <org/repo>] [--base <ref>]
    let (repo, slug, base_ref) = if let Some(r) = repo_flag {
        let max_pos = if base_flag.is_some() { 1 } else { 2 };
        if positionals.len() > max_pos {
            let extra = positionals.get(max_pos..).unwrap_or(&[]).join(" ");
            return Err(format!(
                "unexpected positional argument(s) for new: {extra}"
            ));
        }
        let Some(s) = positionals.first().cloned() else {
            return Err(String::from("new requires <slug>"));
        };
        let b = base_flag.or_else(|| positionals.get(1).cloned());
        (r, s, b)
    } else if positionals.len() >= 2 {
        let max_pos = if base_flag.is_some() { 2 } else { 3 };
        if positionals.len() > max_pos {
            let extra = positionals.get(max_pos..).unwrap_or(&[]).join(" ");
            return Err(format!(
                "unexpected positional argument(s) for new: {extra}"
            ));
        }
        let r = positionals.first().cloned().unwrap_or_default();
        let s = positionals.get(1).cloned().unwrap_or_default();
        let b = base_flag.or_else(|| positionals.get(2).cloned());
        (r, s, b)
    } else if let Some(s) = positionals.first().cloned() {
        let Some(r) = infer_repo_from_cwd() else {
            return Err(String::from(
                "new requires <org/repo> <slug> (or --repo <org/repo>)",
            ));
        };
        (r, s, base_flag)
    } else {
        return Err(String::from("new requires <org/repo> <slug>"));
    };

    Ok(ParsedCli::New {
        repo,
        slug,
        base_ref,
        worktree_root,
        roots,
        json,
        no_rust_cache: !rust_cache_enabled,
    })
}

/// Entrypoint testable with explicit args and output streams.
pub fn run_with_io(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_with_io_and_env(argv, |k| env::var_os(k), which_on_path, out, err)
}

/// Entrypoint testable with explicit args, injectable env/PATH lookups, and output streams.
pub fn run_with_io_and_env<E, W>(
    argv: &[String],
    get_env: E,
    which_fn: W,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32
where
    E: Fn(&str) -> Option<std::ffi::OsString>,
    W: Fn(&str) -> Option<PathBuf>,
{
    let parsed = match parse_cli(argv) {
        Ok(p) => p,
        Err(msg) => {
            write_fmt_best_effort(err, format_args!("error: {msg}\n"));
            return 2;
        }
    };

    match parsed {
        ParsedCli::Help(text) => {
            write_fmt_best_effort(out, format_args!("{text}"));
            0
        }
        ParsedCli::New {
            repo,
            slug,
            base_ref,
            worktree_root,
            roots,
            json,
            no_rust_cache,
        } => cmd_new_with(
            &NewWorktreeArgs {
                repo_arg: &repo,
                slug: &slug,
                base_ref: base_ref.as_deref(),
                worktree_root: worktree_root.as_deref(),
                roots: &roots,
                json_output: json,
                no_rust_cache,
            },
            get_env,
            which_fn,
            out,
            err,
        ),
        ParsedCli::Scan {
            apply,
            json,
            roots,
            claims_url,
            ignore_claims,
        } => {
            let claim_policy = if ignore_claims {
                ClaimCheckPolicy::Ignore
            } else {
                ClaimCheckPolicy::Enforce
            };
            let execution_mode = if apply {
                PruneExecutionMode::Apply
            } else {
                PruneExecutionMode::DryRun
            };
            let (code, report) =
                scan_and_maybe_apply(&roots, &claims_url, claim_policy, execution_mode);
            if code == 2 {
                if json {
                    if let Ok(text) = serde_json::to_string_pretty(&report) {
                        write_fmt_best_effort(out, format_args!("{text}\n"));
                    }
                } else if let Some(ref e) = report.error {
                    write_fmt_best_effort(err, format_args!("error: {e}\n"));
                }
                return 2;
            }
            if report.claims_status == "unreachable" && !json {
                write_fmt_best_effort(
                    err,
                    format_args!(
                        "warning: Kiln claims endpoint {:?} unreachable ({}); dry-run proceeding without live claims.\n",
                        claims_url,
                        report.claims_error.as_deref().unwrap_or("unknown")
                    ),
                );
            }
            if json {
                if let Ok(text) = serde_json::to_string_pretty(&report) {
                    write_fmt_best_effort(out, format_args!("{text}\n"));
                }
            } else {
                write_fmt_best_effort(out, format_args!("{}\n", format_human_report(&report)));
            }
            code
        }
    }
}

/// Process entrypoint for the `onix-worktree-gc` binary.
#[must_use]
pub fn main_entry() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let code = run_with_io(&args, &mut stdout, &mut stderr);
    ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1))
}

#[cfg(test)]
#[path = "worktree_gc_tests.rs"]
mod tests;

#[cfg(test)]
mod portable_path_tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn resolve_default_roots_uses_home_relative_defaults() {
        let roots = resolve_default_roots_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            _ => None,
        });
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/tmp/alice-home/git/onix-core"),
                PathBuf::from("/tmp/alice-home/git/OnixResearch"),
            ]
        );
    }

    #[test]
    fn resolve_default_roots_honors_env_overrides() {
        let roots = resolve_default_roots_with(|key| match key {
            "HOME" => Some(OsString::from("/tmp/alice-home")),
            "ONIX_CORE_DIR" => Some(OsString::from("/srv/repos/onix-core")),
            "ONIX_RESEARCH_DIR" => Some(OsString::from("/srv/repos/OnixResearch")),
            _ => None,
        });
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/srv/repos/onix-core"),
                PathBuf::from("/srv/repos/OnixResearch"),
            ]
        );
    }

    #[test]
    fn parse_new_args_accepts_double_dash_separator() -> Result<(), String> {
        let parsed = parse_new_args(&[
            "--json",
            "--no-rust-cache",
            "--worktree-root",
            "/tmp/wt",
            "--",
            "onixcomputer/onix-core",
            "speculative-abc",
            "cad5e819",
        ]);
        match parsed {
            Ok(ParsedCli::New {
                repo,
                slug,
                base_ref,
                worktree_root,
                json,
                no_rust_cache,
                ..
            }) => {
                assert_eq!(repo, "onixcomputer/onix-core");
                assert_eq!(slug, "speculative-abc");
                assert_eq!(base_ref.as_deref(), Some("cad5e819"));
                assert_eq!(worktree_root.as_deref(), Some("/tmp/wt"));
                assert!(json);
                assert!(no_rust_cache);
                Ok(())
            }
            other => Err(format!("expected ParsedCli::New, got {other:?}")),
        }
    }

    #[test]
    fn parse_scan_args_respects_kiln_url_env_instead_of_localhost_8095() -> Result<(), String> {
        let parsed = parse_scan_args_with_resolver(&["--json"], |explicit| {
            crate::ops_tools::common::resolve_kiln_claims_url_with(
                explicit,
                |key| {
                    if key == "KILN_URL" {
                        Some("http://100.110.43.11:8095".to_owned())
                    } else {
                        None
                    }
                },
                |_| None,
            )
        })?;
        match parsed {
            ParsedCli::Scan { claims_url, .. } => {
                assert_eq!(claims_url, "http://100.110.43.11:8095/v1/claims");
                Ok(())
            }
            other => Err(format!("expected ParsedCli::Scan, got {other:?}")),
        }
    }
}
