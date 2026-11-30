//! Binding Kiln implementation claims and fences to scoped, $O(1)$
//! copy-on-write workspace branches (`WorkspaceMountPort`).
//!
//! This module stays strictly outside `impl Implementer` so `authority_coverage`
//! remains exact while providing reusable claim-to-workspace policy derivation
//! and speculative attempt lifecycle orchestration.

use std::path::PathBuf;

use kiln_core::implementation::{ImplementationAttempt, ImplementationWork};
use kiln_core::types::Diagnostic;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, BranchSummary, DEFAULT_DENIED_PREFIXES,
    GitViewProjection, PijulComposeObservation, PijulComposeRequest, PijulDeltaPort,
    PijulRecordedChange, SplitViewPolicy, WorkspaceMountPort, WriteScopePolicySpec,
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

/// Target 1-way Git split-view mirror updated when a staging batch passes
/// verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SplitViewMirrorTarget {
    pub policy: SplitViewPolicy,
    pub target_git_repo: PathBuf,
    pub target_ref: String,
}

/// Candidate workspace delta submitted to a commutative staging batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchCandidateDelta {
    pub candidate_channel: String,
    pub manifest: BranchDeltaManifest,
    pub message: String,
}

/// Receipt of a verified commutative Pijul staging batch and its projected
/// 1-way Git split-view mirrors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchMergeReceipt {
    pub recorded_changes: Vec<PijulRecordedChange>,
    pub staging_observation: PijulComposeObservation,
    pub projected_mirrors: Vec<GitViewProjection>,
}

/// Provider-neutral orchestrator for recording speculative attempt deltas into
/// Pijul, composing parallel candidates commutatively on an ephemeral staging
/// channel, gating on caller-owned verification, and projecting 1-way Git
/// split-view mirrors only on verification success.
#[derive(Debug)]
pub struct CommutativeBatchOrchestrator<'a, P: PijulDeltaPort> {
    pijul: &'a P,
    base_channel: String,
}

impl<'a, P: PijulDeltaPort> CommutativeBatchOrchestrator<'a, P> {
    /// Bind an orchestrator to `pijul` and `base_channel` (typically `"main"`).
    #[must_use]
    pub const fn new(pijul: &'a P, base_channel: String) -> Self {
        Self {
            pijul,
            base_channel,
        }
    }

    /// Execute one commutative staging batch:
    /// 1. Record each candidate's `BranchDeltaManifest` as a native Pijul change.
    /// 2. Compose all candidate changes on `staging_channel`.
    /// 3. Run `verify_staging(&staging_observation)`.
    /// 4. If and only if verification returns `Ok(())`, project all configured
    ///    1-way Git split-view mirrors.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] with code `"workspace_batch_empty"` if
    /// `candidates` is empty, `"workspace_batch_verification_failed"` if
    /// `verify_staging` fails, or any underlying [`PijulDeltaPort`] error.
    pub fn execute_batch<F>(
        &self,
        staging_channel: &str,
        candidates: &[BatchCandidateDelta],
        mirrors: &[SplitViewMirrorTarget],
        verify_staging: F,
    ) -> PortResult<BatchMergeReceipt>
    where
        F: FnOnce(&PijulComposeObservation) -> Result<(), String>,
    {
        if candidates.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_batch_empty",
                "workspace.batch",
                "commutative staging batch requires at least one candidate delta",
            )));
        }

        let mut recorded_changes = Vec::with_capacity(candidates.len());
        let mut change_hashes = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let recorded = self.pijul.record_branch_delta(
                &self.base_channel,
                &candidate.candidate_channel,
                &candidate.manifest,
                &candidate.message,
            )?;
            change_hashes.push(recorded.change_hash.native_id.as_str().to_string());
            recorded_changes.push(recorded);
        }

        let staging_observation = self.pijul.compose_staging_channel(&PijulComposeRequest {
            base_channel: self.base_channel.clone(),
            staging_channel: staging_channel.to_string(),
            change_hashes,
        })?;

        if let Err(reason) = verify_staging(&staging_observation) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_batch_verification_failed",
                "workspace.batch.verify",
                &reason,
            )));
        }

        let mut projected_mirrors = Vec::with_capacity(mirrors.len());
        for mirror in mirrors {
            let projection = self.pijul.project_git_view(
                staging_channel,
                &mirror.policy,
                &mirror.target_git_repo,
                &mirror.target_ref,
            )?;
            projected_mirrors.push(projection);
        }

        Ok(BatchMergeReceipt {
            recorded_changes,
            staging_observation,
            projected_mirrors,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use kiln_core::types::ExternalRef;

    use super::*;

    #[derive(Debug, Default)]
    struct StubPijulDeltaPort {
        projected_calls: Cell<usize>,
    }

    impl PijulDeltaPort for StubPijulDeltaPort {
        fn record_branch_delta(
            &self,
            _base_channel: &str,
            target_channel: &str,
            manifest: &BranchDeltaManifest,
            _message: &str,
        ) -> PortResult<PijulRecordedChange> {
            Ok(PijulRecordedChange {
                change_hash: ExternalRef::new(
                    "pijul",
                    "change",
                    &format!("chg-{}", manifest.branch_id),
                )?,
                channel: ExternalRef::new("pijul", "channel", target_channel)?,
                state_before: ExternalRef::new("pijul", "state", "before")?,
                state_after: ExternalRef::new("pijul", "state", "after")?,
                touched_paths: Vec::new(),
                claim_fence: manifest.claim_fence,
                branch_id: manifest.branch_id.clone(),
            })
        }

        fn compose_staging_channel(
            &self,
            request: &PijulComposeRequest,
        ) -> PortResult<PijulComposeObservation> {
            let mut applied = Vec::with_capacity(request.change_hashes.len());
            for hash in &request.change_hashes {
                applied.push(ExternalRef::new("pijul", "change", hash)?);
            }
            Ok(PijulComposeObservation {
                staging_channel: ExternalRef::new("pijul", "channel", &request.staging_channel)?,
                state_hash: ExternalRef::new("pijul", "state", "composed-state")?,
                applied_changes: applied,
                entries: Vec::new(),
            })
        }

        fn project_git_view(
            &self,
            source_channel: &str,
            policy: &SplitViewPolicy,
            _target_git_repo: &Path,
            _target_ref: &str,
        ) -> PortResult<GitViewProjection> {
            self.projected_calls.set(self.projected_calls.get() + 1);
            Ok(GitViewProjection {
                view_name: policy.name.clone(),
                source_channel: ExternalRef::new("pijul", "channel", source_channel)?,
                source_state_hash: ExternalRef::new("pijul", "state", "composed-state")?,
                git_commit_oid: "0123456789abcdef0123456789abcdef01234567".to_string(),
                projected_files: Vec::new(),
                included_changes: Vec::new(),
            })
        }
    }

    fn sample_candidate(id: &str, fence: u64) -> BatchCandidateDelta {
        BatchCandidateDelta {
            candidate_channel: format!("cand-{id}"),
            manifest: BranchDeltaManifest {
                branch_id: id.to_string(),
                base_snapshot_blake3: "base".to_string(),
                claim_fence: fence,
                added_or_modified: Vec::new(),
                deleted: Vec::new(),
                scope_violations: Vec::new(),
            },
            message: format!("candidate {id}"),
        }
    }

    #[test]
    fn commutative_batch_orchestrator_blocks_mirror_projection_on_failed_verification() {
        let port = StubPijulDeltaPort::default();
        let orchestrator = CommutativeBatchOrchestrator::new(&port, "main".to_string());
        let candidates = vec![sample_candidate("a", 1), sample_candidate("b", 2)];
        let mirrors = vec![SplitViewMirrorTarget {
            policy: SplitViewPolicy {
                name: "public".to_string(),
                allowed_prefixes: vec!["crates/a".to_string()],
                denied_prefixes: vec!["private".to_string()],
                strip_prefix: Some("crates/a".to_string()),
            },
            target_git_repo: PathBuf::from("/tmp/unused"),
            target_ref: "refs/heads/main".to_string(),
        }];

        let failed = orchestrator.execute_batch("staging-1", &candidates, &mirrors, |_| {
            Err("tests failed".to_string())
        });
        assert!(matches!(
            failed,
            Err(PortFailure::Domain(ref d)) if d.code == "workspace_batch_verification_failed"
        ));
        assert_eq!(port.projected_calls.get(), 0);

        let passed = orchestrator
            .execute_batch("staging-2", &candidates, &mirrors, |obs| {
                if obs.applied_changes.len() == 2 {
                    Ok(())
                } else {
                    Err("unexpected applied count".to_string())
                }
            })
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(passed.recorded_changes.len(), 2);
        assert_eq!(passed.projected_mirrors.len(), 1);
        assert_eq!(port.projected_calls.get(), 1);
    }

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
