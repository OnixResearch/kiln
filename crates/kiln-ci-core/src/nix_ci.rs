//! Pure `no_std + alloc` Nix CI policy admission, declarative effects DAG
//! planning, cross-commit build reuse, and latest-branch GC-root planning.
//!
//! Shells own Nix evaluation/build processes, caches, Kiln claim acquisition,
//! and symlink filesystem updates. This module performs only deterministic,
//! side-effect-free validation and planning over recorded inputs.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::types::{CoreResult, Diagnostic};

/// Current Nix CI repository policy schema version.
pub const CI_POLICY_SCHEMA_VERSION: u32 = 1;
/// Maximum number of declarative effects permitted per repository policy.
pub const MAX_EFFECTS_PER_REPO: usize = 64;
/// Maximum number of dependencies permitted on a single effect.
pub const MAX_EFFECT_DEPS: usize = 16;
/// Maximum number of branch glob patterns permitted in a branch filter list.
pub const MAX_BRANCH_PATTERNS: usize = 32;
/// Maximum number of GC root symlinks retained per branch.
pub const MAX_GC_ROOTS_PER_BRANCH: usize = 64;
/// Default effect execution timeout in seconds (30 minutes).
pub const DEFAULT_EFFECT_TIMEOUT_SECS: u64 = 1_800;
/// Maximum permitted effect execution timeout in seconds (4 hours).
pub const MAX_EFFECT_TIMEOUT_SECS: u64 = 14_400;
/// Minimum permitted effect execution timeout in seconds.
pub const MIN_EFFECT_TIMEOUT_SECS: u64 = 10;
/// Maximum byte length for a Nix attribute path.
pub const MAX_ATTR_PATH_BYTES: usize = 256;
/// Maximum byte length for an effect lock name.
pub const MAX_LOCK_NAME_BYTES: usize = 64;

const BRANCH_REF_PREFIX: &str = "refs/heads/";

/// Source event trigger matching one declarative effect.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectTrigger {
    OnPush,
    OnTag,
    OnPullRequest,
    Scheduled { cron: String },
}

/// Disposition policy when an effect execution fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectFailureAction {
    FailOnly,
    SelfHeal,
    Escalate,
}

/// One declarative post-build effect in a repository's CI policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectSpec {
    pub name: String,
    pub attr_path: String,
    pub triggers: Vec<EffectTrigger>,
    pub depends_on: Vec<String>,
    pub lock_name: Option<String>,
    pub timeout_secs: u64,
    pub skip_if_unchanged: bool,
    pub on_failure: EffectFailureAction,
}

/// Repository-level Nix CI policy loaded by imperative shells.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CiRepoPolicy {
    pub schema_version: u32,
    pub repository: String,
    pub default_branch: String,
    pub attribute: String,
    pub flake_dir: String,
    pub lock_file: String,
    pub build_branches: Vec<String>,
    pub effects_branches: Vec<String>,
    pub effects_on_pull_requests: bool,
    pub trusted_associations: Vec<String>,
    pub id_token_audiences: Vec<String>,
    pub effects: Vec<EffectSpec>,
}

/// Derivation identity observed from evaluating one Nix attribute.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ObservedDerivation {
    pub attr_path: String,
    pub drv_hash: String,
    pub output_paths: Vec<String>,
}

/// Previously realized build output recorded for a derivation hash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CachedBuildHit {
    pub drv_hash: String,
    pub output_paths: Vec<String>,
    pub built_at_ms: u64,
}

/// Build reuse decision for one evaluated derivation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BuildReuseDisposition {
    ReuseCached {
        attr_path: String,
        drv_hash: String,
        output_paths: Vec<String>,
    },
    MustBuild {
        attr_path: String,
        drv_hash: String,
    },
}

/// Trigger context for evaluating a repository's effects DAG.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectTriggerContext {
    pub branch: String,
    pub is_pull_request: bool,
    pub is_tag: bool,
    pub scheduled_cron: Option<String>,
}

/// Planned action for one effect in topological order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectStepDisposition {
    Run {
        name: String,
        attr_path: String,
        lock_scope: Option<String>,
        drv_hash: String,
        on_failure: EffectFailureAction,
    },
    SkipUnchanged {
        name: String,
        drv_hash: String,
    },
    SkipTriggerMismatch {
        name: String,
    },
    SkipBranchNotAllowed {
        name: String,
    },
}

/// Planned GC root symlink updates for a branch's latest outputs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GcRootPlan {
    pub branch_slug: String,
    pub keep_symlinks: Vec<(String, String)>,
    pub prune_symlinks: Vec<String>,
}

fn reject(code: &str, field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, field, message)
}

fn non_empty_trimmed_text(value: &str) -> bool {
    !value.is_empty() && value == value.trim() && !value.chars().any(char::is_control)
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_repository(repository: &str) -> bool {
    repository.split_once('/').is_some_and(|(owner, repo)| {
        valid_repo_part(owner) && valid_repo_part(repo) && !repo.contains('/')
    })
}

fn valid_relative_dir(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "..")
}

fn valid_relative_file(path: &str) -> bool {
    paths::canonical(path)
}

fn valid_lock_name(lock_name: &str) -> bool {
    !lock_name.is_empty()
        && lock_name.len() <= MAX_LOCK_NAME_BYTES
        && lock_name.bytes().all(|byte| byte.is_ascii_graphic())
        && !lock_name.contains('\\')
        && lock_name
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

fn validate_branch_patterns(field: &str, patterns: &[String]) -> CoreResult<()> {
    if patterns.len() > MAX_BRANCH_PATTERNS {
        return Err(reject(
            "ci_policy_branch_patterns_bound",
            field,
            "branch pattern list exceeds MAX_BRANCH_PATTERNS",
        ));
    }
    for pattern in patterns {
        if !paths::valid_pattern(pattern) {
            return Err(reject(
                "ci_policy_branch_pattern_invalid",
                field,
                "branch pattern must be a valid relative glob without control characters or traversal",
            ));
        }
    }
    Ok(())
}

/// Validates a repository Nix CI policy, including bounds, safe relative paths,
/// unique effect names, valid dependencies, and DAG acyclicity via Kahn's sort.
///
/// # Errors
/// Returns a [`Diagnostic`] if any schema field, bound, path, lock name,
/// dependency reference, or DAG invariant fails validation.
pub fn validate_ci_policy(policy: &CiRepoPolicy) -> CoreResult<()> {
    let _ = topo_order_effects(policy)?;
    Ok(())
}

fn topo_order_effects<'a>(policy: &'a CiRepoPolicy) -> CoreResult<Vec<&'a EffectSpec>> {
    if policy.schema_version != CI_POLICY_SCHEMA_VERSION {
        return Err(reject(
            "ci_policy_schema_version",
            "schema_version",
            "unsupported CI policy schema version",
        ));
    }
    if !valid_repository(&policy.repository) {
        return Err(reject(
            "ci_policy_repository",
            "repository",
            "repository must be a valid owner/repo identifier",
        ));
    }
    if !non_empty_trimmed_text(&policy.default_branch) {
        return Err(reject(
            "ci_policy_default_branch",
            "default_branch",
            "default_branch must be non-empty without control characters or surrounding whitespace",
        ));
    }
    if !non_empty_trimmed_text(&policy.attribute) || policy.attribute.len() > MAX_ATTR_PATH_BYTES {
        return Err(reject(
            "ci_policy_attribute",
            "attribute",
            "attribute must be non-empty and within MAX_ATTR_PATH_BYTES",
        ));
    }
    if !valid_relative_dir(&policy.flake_dir) {
        return Err(reject(
            "ci_policy_flake_dir",
            "flake_dir",
            "flake_dir must be a safe relative directory without leading `/` or `..`",
        ));
    }
    if !valid_relative_file(&policy.lock_file) {
        return Err(reject(
            "ci_policy_lock_file",
            "lock_file",
            "lock_file must be a safe relative file path without leading `/` or `..`",
        ));
    }
    validate_branch_patterns("build_branches", &policy.build_branches)?;
    validate_branch_patterns("effects_branches", &policy.effects_branches)?;

    if policy.effects.len() > MAX_EFFECTS_PER_REPO {
        return Err(reject(
            "ci_policy_effects_bound",
            "effects",
            "effects list exceeds MAX_EFFECTS_PER_REPO",
        ));
    }

    let mut by_name: BTreeMap<&str, &'a EffectSpec> = BTreeMap::new();
    for effect in &policy.effects {
        if !non_empty_trimmed_text(&effect.name) {
            return Err(reject(
                "ci_policy_effect_name",
                "effects.name",
                "effect name must be non-empty without control characters or surrounding whitespace",
            ));
        }
        if by_name.insert(effect.name.as_str(), effect).is_some() {
            return Err(reject(
                "ci_policy_duplicate_effect",
                "effects.name",
                "effect names must be unique within a repository policy",
            ));
        }
        if !non_empty_trimmed_text(&effect.attr_path)
            || effect.attr_path.len() > MAX_ATTR_PATH_BYTES
        {
            return Err(reject(
                "ci_policy_effect_attr_path",
                "effects.attr_path",
                "effect attr_path must be non-empty and within MAX_ATTR_PATH_BYTES",
            ));
        }
        if effect.depends_on.len() > MAX_EFFECT_DEPS {
            return Err(reject(
                "ci_policy_effect_deps_bound",
                "effects.depends_on",
                "effect depends_on exceeds MAX_EFFECT_DEPS",
            ));
        }
        if !(MIN_EFFECT_TIMEOUT_SECS..=MAX_EFFECT_TIMEOUT_SECS).contains(&effect.timeout_secs) {
            return Err(reject(
                "ci_policy_effect_timeout",
                "effects.timeout_secs",
                "effect timeout_secs must fall within MIN_EFFECT_TIMEOUT_SECS..=MAX_EFFECT_TIMEOUT_SECS",
            ));
        }
        if let Some(lock_name) = &effect.lock_name
            && !valid_lock_name(lock_name)
        {
            return Err(reject(
                "ci_policy_effect_lock_name",
                "effects.lock_name",
                "effect lock_name must be non-empty ASCII graphic text within MAX_LOCK_NAME_BYTES without `..`",
            ));
        }
        for trigger in &effect.triggers {
            if let EffectTrigger::Scheduled { cron } = trigger
                && !non_empty_trimmed_text(cron)
            {
                return Err(reject(
                    "ci_policy_effect_trigger_cron",
                    "effects.triggers",
                    "scheduled trigger cron expression must be non-empty",
                ));
            }
        }
    }

    let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for effect in &policy.effects {
        indegree.insert(effect.name.as_str(), 0);
    }

    for effect in &policy.effects {
        let mut unique_deps: BTreeSet<&str> = BTreeSet::new();
        for dep in &effect.depends_on {
            if !by_name.contains_key(dep.as_str()) {
                return Err(reject(
                    "ci_policy_unknown_dependency",
                    "effects.depends_on",
                    "effect depends_on references an unknown effect",
                ));
            }
            if unique_deps.insert(dep.as_str()) {
                let Some(count) = indegree.get_mut(effect.name.as_str()) else {
                    return Err(reject(
                        "ci_policy_internal",
                        "effects",
                        "effect missing from indegree table",
                    ));
                };
                *count = count.checked_add(1).ok_or_else(|| {
                    reject(
                        "ci_policy_dependency_overflow",
                        "effects.depends_on",
                        "effect dependency count overflowed",
                    )
                })?;
                dependents
                    .entry(dep.as_str())
                    .or_default()
                    .push(effect.name.as_str());
            }
        }
    }

    let mut ready: BTreeSet<&str> = indegree
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(name, _)| *name)
        .collect();

    let mut ordered = Vec::with_capacity(policy.effects.len());
    while let Some(name) = ready.pop_first() {
        let Some(effect) = by_name.get(name).copied() else {
            return Err(reject(
                "ci_policy_internal",
                "effects",
                "effect missing from lookup map",
            ));
        };
        ordered.push(effect);
        if let Some(children) = dependents.get(name) {
            for child in children {
                let Some(count) = indegree.get_mut(child) else {
                    return Err(reject(
                        "ci_policy_internal",
                        "effects.depends_on",
                        "dependent missing from indegree table",
                    ));
                };
                *count = count.checked_sub(1).ok_or_else(|| {
                    reject(
                        "ci_policy_dependency_underflow",
                        "effects.depends_on",
                        "effect dependency count underflowed",
                    )
                })?;
                if *count == 0 {
                    ready.insert(*child);
                }
            }
        }
    }

    if ordered.len() != policy.effects.len() {
        return Err(reject(
            "ci_policy_effect_cycle",
            "effects.depends_on",
            "effects dependency graph contains a cycle",
        ));
    }

    Ok(ordered)
}

/// Returns `true` when `branch` matches at least one glob pattern in `patterns`.
#[must_use]
pub fn branch_matches_patterns(branch: &str, patterns: &[String]) -> bool {
    let normalized = branch.strip_prefix(BRANCH_REF_PREFIX).unwrap_or(branch);
    if normalized.is_empty() {
        return false;
    }
    patterns
        .iter()
        .any(|pattern| paths::matches(pattern, normalized))
}

/// Plans cross-commit Nix build reuse for each observed derivation against cached build hits.
#[must_use]
pub fn plan_build_reuse(
    observed: &[ObservedDerivation],
    cache: &[CachedBuildHit],
) -> Vec<BuildReuseDisposition> {
    let mut best_by_drv: BTreeMap<&str, &CachedBuildHit> = BTreeMap::new();
    for hit in cache {
        let replace = match best_by_drv.get(hit.drv_hash.as_str()) {
            Some(existing) => hit.built_at_ms >= existing.built_at_ms,
            None => true,
        };
        if replace {
            best_by_drv.insert(hit.drv_hash.as_str(), hit);
        }
    }

    observed
        .iter()
        .map(|entry| {
            if let Some(hit) = best_by_drv.get(entry.drv_hash.as_str()) {
                BuildReuseDisposition::ReuseCached {
                    attr_path: entry.attr_path.clone(),
                    drv_hash: entry.drv_hash.clone(),
                    output_paths: hit.output_paths.clone(),
                }
            } else {
                BuildReuseDisposition::MustBuild {
                    attr_path: entry.attr_path.clone(),
                    drv_hash: entry.drv_hash.clone(),
                }
            }
        })
        .collect()
}

fn trigger_matches(triggers: &[EffectTrigger], ctx: &EffectTriggerContext) -> bool {
    if let Some(scheduled) = &ctx.scheduled_cron {
        return triggers.iter().any(|trigger| match trigger {
            EffectTrigger::Scheduled { cron } => cron == scheduled,
            EffectTrigger::OnPush | EffectTrigger::OnTag | EffectTrigger::OnPullRequest => false,
        });
    }
    if ctx.is_pull_request {
        return triggers
            .iter()
            .any(|trigger| matches!(trigger, EffectTrigger::OnPullRequest));
    }
    if ctx.is_tag {
        return triggers
            .iter()
            .any(|trigger| matches!(trigger, EffectTrigger::OnTag));
    }
    triggers
        .iter()
        .any(|trigger| matches!(trigger, EffectTrigger::OnPush))
}

/// Plans deterministic topological execution dispositions for a policy's effects DAG.
///
/// # Errors
/// Returns a [`Diagnostic`] if `policy` fails validation or an effect that would
/// run or skip-if-unchanged is missing its evaluated derivation hash in `observed_drvs`.
pub fn plan_effects_dag(
    policy: &CiRepoPolicy,
    ctx: &EffectTriggerContext,
    observed_drvs: &BTreeMap<String, String>,
    last_succeeded_drvs: &BTreeMap<String, String>,
) -> CoreResult<Vec<EffectStepDisposition>> {
    let ordered = topo_order_effects(policy)?;
    let branch_allowed = branch_matches_patterns(&ctx.branch, &policy.effects_branches)
        && (!ctx.is_pull_request || policy.effects_on_pull_requests);

    let mut plan = Vec::with_capacity(ordered.len());
    for effect in ordered {
        if !branch_allowed {
            plan.push(EffectStepDisposition::SkipBranchNotAllowed {
                name: effect.name.clone(),
            });
            continue;
        }
        if !trigger_matches(&effect.triggers, ctx) {
            plan.push(EffectStepDisposition::SkipTriggerMismatch {
                name: effect.name.clone(),
            });
            continue;
        }

        let Some(drv_hash) = observed_drvs.get(&effect.attr_path) else {
            return Err(reject(
                "missing_observed_derivation",
                "observed_drvs",
                "missing observed derivation hash for planned effect attribute",
            ));
        };

        if effect.skip_if_unchanged && last_succeeded_drvs.get(&effect.name) == Some(drv_hash) {
            plan.push(EffectStepDisposition::SkipUnchanged {
                name: effect.name.clone(),
                drv_hash: drv_hash.clone(),
            });
        } else {
            let lock_scope = effect
                .lock_name
                .as_ref()
                .map(|lock| format!("{} effect/{}", policy.repository, lock));
            plan.push(EffectStepDisposition::Run {
                name: effect.name.clone(),
                attr_path: effect.attr_path.clone(),
                lock_scope,
                drv_hash: drv_hash.clone(),
                on_failure: effect.on_failure,
            });
        }
    }

    Ok(plan)
}

fn sanitize_slug(raw: &str, field: &str) -> CoreResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(reject(
            "gc_root_invalid_slug",
            field,
            "slug input must not contain control characters",
        ));
    }

    let mut mapped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            mapped.push(ch);
        } else {
            mapped.push('-');
        }
    }

    let mut no_dot_runs = String::with_capacity(mapped.len());
    let mut chars = mapped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '.' && chars.peek() == Some(&'.') {
            while chars.peek() == Some(&'.') {
                chars.next();
            }
            no_dot_runs.push('-');
        } else {
            no_dot_runs.push(ch);
        }
    }

    let mut collapsed = String::with_capacity(no_dot_runs.len());
    let mut prev_dash = false;
    for ch in no_dot_runs.chars() {
        if ch == '-' {
            if !prev_dash {
                collapsed.push('-');
            }
            prev_dash = true;
        } else {
            collapsed.push(ch);
            prev_dash = false;
        }
    }

    let trimmed = collapsed.trim_matches(['-', '.']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(reject(
            "gc_root_empty_slug",
            field,
            "sanitized GC root slug must be non-empty",
        ));
    }

    Ok(trimmed.to_string())
}

/// Plans deterministic `<branch_slug>--<attr_slug>` GC root symlinks for the
/// latest branch outputs and marks stale symlinks on that branch for pruning.
///
/// # Errors
/// Returns a [`Diagnostic`] if `branch` sanitizes to empty, `new_outputs`
/// exceeds `MAX_GC_ROOTS_PER_BRANCH`, an attribute/store path is invalid, or
/// two outputs collide on the same symlink name.
pub fn plan_latest_branch_gc_roots(
    branch: &str,
    new_outputs: &[(String, String)],
    existing_symlink_names: &[String],
) -> CoreResult<GcRootPlan> {
    let branch_slug = sanitize_slug(branch, "branch")?;
    if new_outputs.len() > MAX_GC_ROOTS_PER_BRANCH {
        return Err(reject(
            "gc_root_limit_exceeded",
            "new_outputs",
            "branch GC roots exceed MAX_GC_ROOTS_PER_BRANCH",
        ));
    }

    let mut keep_symlinks = Vec::with_capacity(new_outputs.len());
    let mut keep_names: BTreeSet<String> = BTreeSet::new();

    for (attr_path, store_path) in new_outputs {
        let attr_slug = sanitize_slug(attr_path, "new_outputs.attr_path")?;
        if !non_empty_trimmed_text(store_path) {
            return Err(reject(
                "gc_root_store_path",
                "new_outputs.store_path",
                "GC root target store path must be non-empty without control characters",
            ));
        }
        let symlink_name = format!("{branch_slug}--{attr_slug}");
        if !keep_names.insert(symlink_name.clone()) {
            return Err(reject(
                "gc_root_duplicate_symlink",
                "new_outputs",
                "multiple outputs map to the same GC root symlink name",
            ));
        }
        keep_symlinks.push((symlink_name, store_path.clone()));
    }

    let branch_prefix = format!("{branch_slug}--");
    let mut seen_prune: BTreeSet<&str> = BTreeSet::new();
    let mut prune_symlinks = Vec::new();
    for existing in existing_symlink_names {
        if existing.starts_with(&branch_prefix)
            && !keep_names.contains(existing.as_str())
            && seen_prune.insert(existing.as_str())
        {
            prune_symlinks.push(existing.clone());
        }
    }

    Ok(GcRootPlan {
        branch_slug,
        keep_symlinks,
        prune_symlinks,
    })
}

pub mod effects;
pub mod roots;

pub use effects::{
    AuthorizedEffect, CandidateDependencyEvidence, DependencyOutcome, EffectApprovalEvidence,
    EffectAuthorizationRequest, EffectDenial, EffectLockMode, EffectMetadataSurface,
    EffectSurfaceMetadata, FencedResourceLeaseProof, MAX_EFFECT_TARGET_BYTES,
    MAX_REQUIRED_DEPENDENCIES, MAX_REQUIRED_RESOURCE_LEASES, MAX_SURFACE_METADATA_ENTRIES,
    MAX_WORKLOAD_FIELD_BYTES, RequiredResourceLease, ReviewedPolicyEvidence,
    ScopedWorkloadIdentity, SourceTrustFact, authorize_effect,
};
pub use roots::{
    KILN_ROOT_LINK_PREFIX, MAX_DIAGNOSTICS_REF_BYTES, MAX_RETAINED_PATHS_PER_SLOT,
    MAX_RETENTION_ENTRIES, MAX_RETENTION_KEY_FIELD_BYTES, MAX_STORE_PATH_BYTES, NIX_STORE_PREFIX,
    ReconcileRootEntry, ReconciliationPlan, RetainedArtifactSet, RetentionKey, RetentionPointer,
    RetentionRegistry, RetentionSlot, RootLinkEntry, RootSwapBeginOutcome, RootSwapCommitOutcome,
    RootSwapPhase, RootSwapTransaction, RunGeneration, SlotRetentionState, begin_root_swap,
    commit_root_swap, complete_root_release, plan_root_reconciliation, verify_root_swap,
};

#[cfg(test)]
#[path = "nix_ci_tests.rs"]
mod tests;
