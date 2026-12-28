//! Review CI projection and queue outcome helpers on Engine.

impl crate::engine::Engine {
    pub(crate) fn review_ci_outcome(&self, run_id: &str) -> Option<(bool, bool)> {
        self.state.runs.get(run_id).map(|run| {
            (
                run.outcome().is_terminal(),
                !self.storage_failed
                    && crate::engine::verify::proof::validate_record_provenance(run).is_ok()
                    && run.outcome() == kiln_ci_core::domain::Outcome::Success
                    && run.untrusted.as_ref().is_none_or(|gate| {
                        gate.satisfies_required_ci(run.source.exact_revision.native_id.as_str())
                    }),
            )
        })
    }

    pub(crate) fn validate_canonical_nix_build_record(
        &self,
        run_id: &str,
        run: &crate::engine::model::RunRecord,
    ) -> Result<(), String> {
        super::validate_canonical_nix_build_record(&self.profile, &self.state.runs, run_id, run)
    }

    pub(crate) fn canonical_preview_builds(
        &self,
    ) -> std::collections::BTreeMap<String, crate::engine::PreviewBuildEvidence> {
        self.state
            .runs
            .iter()
            .filter_map(|(run_id, run)| {
                self.validate_canonical_nix_build_record(run_id, run).ok()?;
                Some((run_id.clone(), run.preview_build.as_ref()?.clone()))
            })
            .collect()
    }

    /// Cancel a superseded speculative review candidate run that has not been
    /// dispatched yet. Dispatched runs are left alone: provider cancellation is
    /// an ambiguous external effect, so the review queue ignores their results.
    /// Returns whether the run was cancelled; repeated calls are no-ops.
    // r[impl kiln.review.queue.speculative.failure]
    pub(crate) fn cancel_review_candidate(&mut self, run_id: &str) -> Result<bool, String> {
        if self.storage_failed {
            return Err("durable_state_unavailable".into());
        }
        let Some(run) = self.state.runs.get_mut(run_id) else {
            return Ok(false);
        };
        if run.phase != "queued" {
            return Ok(false);
        }
        run.complete(kiln_ci_core::domain::Outcome::Cancelled, None)?;
        run.phase = "terminal".into();
        run.completed_at_ms = Some(crate::engine::host_time_ms()?);
        self.persist()?;
        Ok(true)
    }

    /// Export retained canonical run facts, not browser assertions or receipt votes.
    ///
    /// Keep failed/non-terminal observations: the newest run for an exact source
    /// supersedes an earlier success. Dirty snapshots and partial-node reruns can
    /// be inspected but never satisfy a full clean revision requirement.
    pub(crate) fn code_review_ci(&self) -> Vec<kiln_review_core::change_review::CiFact> {
        super::code_review_ci_from_state(&self.state, self.storage_failed)
    }
}

pub(super) fn project_ci_from_state(
    state: &crate::engine::model::DurableState,
    has_storage_failed: bool,
) -> Vec<kiln_review_core::change_review::CiFact> {
    state
        .runs
        .values()
        .filter(|run| !run.is_canonical_nix_build())
        .map(|run| project_run_ci(run, has_storage_failed))
        .collect()
}

fn project_run_ci(
    run: &crate::engine::model::RunRecord,
    has_storage_failed: bool,
) -> kiln_review_core::change_review::CiFact {
    let has_trusted_provenance =
        crate::engine::verify::proof::validate_record_provenance(run).is_ok();
    let checks = run
        .plan
        .nodes
        .iter()
        .map(|node| project_node_check(run, node))
        .collect();
    kiln_review_core::change_review::CiFact {
        project: run.project_id.clone(),
        repository: run
            .implementation_verification
            .as_ref()
            .filter(|_| run.is_independent_verification() && has_trusted_provenance)
            .map(|provenance| provenance.repository_alias.clone())
            .unwrap_or_else(|| run.source.repository.native_id.as_str().to_owned()),
        revision: run.source.exact_revision.native_id.as_str().to_owned(),
        run_id: run.id.clone(),
        ordinal: run.ordinal,
        success: !has_storage_failed
            && run.outcome() == kiln_ci_core::domain::Outcome::Success
            && has_trusted_provenance,
        full_run: run.selected_nodes.is_empty(),
        clean: run.dirty_snapshot.is_none(),
        scope_identity: run.scope.as_ref().map(|scope| scope.identity.clone()),
        terminal: run.outcome().is_terminal(),
        untrusted: run
            .untrusted
            .as_ref()
            .map(kiln_ci_core::untrusted::UntrustedGate::summary),
        checks,
    }
}

fn project_node_check(
    run: &crate::engine::model::RunRecord,
    node: &kiln_ci_core::workflow::WorkflowNode,
) -> kiln_review_core::change_review::CiCheck {
    let outcome = run
        .observation
        .as_ref()
        .and_then(|observation| {
            observation
                .nodes
                .iter()
                .find(|observed| observed.node_id == node.id)
        })
        .map(|observed| match observed.state {
            kiln_ci_core::workflow::WorkflowNodeState::Completed => "pass",
            kiln_ci_core::workflow::WorkflowNodeState::Failed => "fail",
            kiln_ci_core::workflow::WorkflowNodeState::Cancelled => "cancelled",
            kiln_ci_core::workflow::WorkflowNodeState::Skipped => "skipped",
            kiln_ci_core::workflow::WorkflowNodeState::Pending
            | kiln_ci_core::workflow::WorkflowNodeState::Running
            | kiln_ci_core::workflow::WorkflowNodeState::Paused
            | kiln_ci_core::workflow::WorkflowNodeState::Unknown => "unknown",
        })
        .unwrap_or("unknown")
        .to_owned();
    let artifact_digest = run
        .reports
        .iter()
        .find(|report| report.node_id == node.id.as_str())
        .and_then(|report| {
            report
                .report
                .as_ref()
                .map(|parsed| parsed.source_blake3.clone())
                .or_else(|| {
                    report
                        .artifact
                        .as_ref()
                        .map(|artifact| artifact.blake3.as_str().to_owned())
                })
        });
    kiln_review_core::change_review::CiCheck {
        name: node.id.as_str().to_owned(),
        kind: node.kind.as_str().to_owned(),
        outcome,
        artifact_digest,
    }
}
