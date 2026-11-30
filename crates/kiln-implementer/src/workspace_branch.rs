//! Binding Kiln implementation claims and fences to scoped, $O(1)$
//! copy-on-write workspace branches (`WorkspaceMountPort`).
//!
//! This module stays strictly outside `impl Implementer` so `authority_coverage`
//! remains exact while providing reusable claim-to-workspace policy derivation
//! and speculative attempt lifecycle orchestration.

use kiln_core::implementation::{ImplementationAttempt, ImplementationWork};
use kiln_core::types::Diagnostic;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, BranchSummary, DEFAULT_DENIED_PREFIXES,
    WorkspaceMountPort, WriteScopePolicySpec,
};
use kiln_provider_api::{PortFailure, PortResult};

/// Normalize and derive a [`WriteScopePolicySpec`] from an admitted
/// [`ImplementationWork`]'s `permitted_paths`.
///
/// Always includes `.git`, `.pijul`, and `.kiln` in `denied_prefixes`.
/// Rejects empty `permitted_paths` so a work item can never accidentally widen
/// into an unguarded scope; callers wanting whole-repository write access must
/// pass an explicit `"."` scope.
///
/// # Errors
/// Returns [`PortFailure::Domain`] if `permitted_paths` is empty or contains an
/// empty/unsafe prefix.
pub fn write_scope_policy_from_work(work: &ImplementationWork) -> PortResult<WriteScopePolicySpec> {
    write_scope_policy_from_claim_scopes(&work.permitted_paths, true)
}

/// Derive a [`WriteScopePolicySpec`] from explicit Kiln claim scopes (such as
/// `["crates/kiln-core"]` or `["."]`).
///
/// # Errors
/// Returns [`PortFailure::Domain`] if `scopes` is empty or contains an empty or
/// parent-traversing (`..`) path.
pub fn write_scope_policy_from_claim_scopes(
    scopes: &[String],
    allow_internal_symlinks: bool,
) -> PortResult<WriteScopePolicySpec> {
    if scopes.is_empty() {
        return Err(PortFailure::Domain(Diagnostic::new(
            "workspace_claim_scope_empty",
            "workspace.claim_scopes",
            "claim must name at least one explicit permitted path or '.'",
        )));
    }

    let mut allowed_prefixes = Vec::with_capacity(scopes.len());
    for raw in scopes {
        let trimmed = raw.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_claim_scope_invalid",
                "workspace.claim_scopes",
                "claim scope contains an empty path",
            )));
        }
        if trimmed == "." {
            allowed_prefixes.clear();
            break;
        }
        if trimmed.starts_with('/')
            || trimmed
                .split('/')
                .any(|segment| segment == ".." || segment.is_empty())
        {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_claim_scope_invalid",
                "workspace.claim_scopes",
                &format!("claim scope '{trimmed}' is not a valid root-relative prefix"),
            )));
        }
        // Strip trailing wildcard globs like `crates/foo/**` or `crates/foo/*`
        // into their root-relative directory prefix.
        let normalized = trimmed
            .trim_end_matches("/**")
            .trim_end_matches("/*")
            .trim_end_matches('/');
        if normalized.is_empty() || normalized == "*" || normalized == "**" {
            allowed_prefixes.clear();
            break;
        }
        if !allowed_prefixes
            .iter()
            .any(|existing| existing == normalized)
        {
            allowed_prefixes.push(normalized.to_string());
        }
    }

    Ok(WriteScopePolicySpec {
        allowed_prefixes,
        denied_prefixes: DEFAULT_DENIED_PREFIXES
            .iter()
            .map(|prefix| (*prefix).to_string())
            .collect(),
        allow_internal_symlinks,
    })
}

/// Active speculative workspace branch bound to a single Kiln
/// [`ImplementationAttempt`] and its monotonic claim fence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpeculativeAttemptWorkspace {
    pub branch_id: String,
    pub claim_fence: u64,
    pub policy: WriteScopePolicySpec,
}

impl SpeculativeAttemptWorkspace {
    /// Provision an isolated copy-on-write workspace branch for `attempt`
    /// fenced to `work.permitted_paths`.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if policy derivation fails or the workspace
    /// mount port refuses branch creation.
    pub fn provision<W: WorkspaceMountPort>(
        mount: &mut W,
        work: &ImplementationWork,
        attempt: &ImplementationAttempt,
        quota_bytes: Option<u64>,
    ) -> PortResult<(Self, BranchSummary)> {
        let policy = write_scope_policy_from_work(work)?;
        let branch_id = format!(
            "attempt-{}-f{}",
            attempt
                .identity
                .as_str()
                .chars()
                .take(12)
                .collect::<String>(),
            attempt.fence
        );
        let summary = mount.create_branch(BranchCreateRequest {
            branch_id: Some(branch_id.clone()),
            claim_fence: attempt.fence,
            policy: policy.clone(),
            quota_bytes,
        })?;
        Ok((
            Self {
                branch_id,
                claim_fence: attempt.fence,
                policy,
            },
            summary,
        ))
    }

    /// Export this attempt's delta manifest, verifying that the returned
    /// manifest's `claim_fence` still matches the attempt's fence.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if export fails or the fence does not match.
    pub fn export_delta<W: WorkspaceMountPort>(
        &self,
        mount: &W,
    ) -> PortResult<BranchDeltaManifest> {
        let manifest = mount.export_delta(&self.branch_id)?;
        if manifest.claim_fence != self.claim_fence {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_fence_mismatch",
                "workspace.claim_fence",
                "exported workspace delta fence differs from bound attempt fence",
            )));
        }
        Ok(manifest)
    }

    /// Abort and reclaim this attempt's speculative workspace branch.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if abort fails.
    pub fn abort<W: WorkspaceMountPort>(self, mount: &mut W) -> PortResult<()> {
        mount.abort_branch(&self.branch_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_scopes_translate_globs_and_reject_escapes() {
        let scoped = write_scope_policy_from_claim_scopes(
            &[
                "crates/kiln-core/**".to_string(),
                "crates/kiln-provider-api/*".to_string(),
            ],
            true,
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            scoped.allowed_prefixes,
            vec![
                "crates/kiln-core".to_string(),
                "crates/kiln-provider-api".to_string()
            ]
        );
        assert!(scoped.denied_prefixes.iter().any(|p| p == ".git"));
        assert!(scoped.denied_prefixes.iter().any(|p| p == ".pijul"));
        assert!(scoped.denied_prefixes.iter().any(|p| p == ".kiln"));

        let whole = write_scope_policy_from_claim_scopes(&[".".to_string()], false)
            .unwrap_or_else(|_| unreachable!());
        assert!(whole.allowed_prefixes.is_empty());
        assert!(!whole.allow_internal_symlinks);

        assert!(write_scope_policy_from_claim_scopes(&[], true).is_err());
        assert!(write_scope_policy_from_claim_scopes(&["../escape".to_string()], true).is_err());
        assert!(write_scope_policy_from_claim_scopes(&["/etc".to_string()], true).is_err());
    }
}
