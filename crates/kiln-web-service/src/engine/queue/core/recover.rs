/// Failed outcomes eligible for an automatic retry. Cancelled, pending and
/// unknown outcomes are never retried, and success has nothing to retry.
fn failed_outcome(outcome: kiln_ci_core::domain::Outcome) -> bool {
    matches!(
        outcome,
        kiln_ci_core::domain::Outcome::DomainFailure
            | kiln_ci_core::domain::Outcome::Denied
            | kiln_ci_core::domain::Outcome::TimedOut
            | kiln_ci_core::domain::Outcome::ProviderError
    )
}

/// Exact failed/downstream node set for one prior run, mirroring manual
/// `mode = "failed"` admission. Unknown node state is refused, never guessed.
pub(super) fn failed_selection(
    project: &crate::profile::ProjectProfile,
    prior: &crate::engine::model::RunRecord,
) -> Result<std::collections::BTreeSet<String>, &'static str> {
    let Some(observation) = &prior.observation else {
        return Err("failed_nodes_unavailable");
    };
    if observation
        .nodes
        .iter()
        .any(|node| node.state == kiln_ci_core::workflow::WorkflowNodeState::Unknown)
    {
        return Err("failed_nodes_unknown");
    }
    let mut selected: std::collections::BTreeSet<String> = observation
        .nodes
        .iter()
        .filter(|node| node.state == kiln_ci_core::workflow::WorkflowNodeState::Failed)
        .map(|node| node.node_id.as_str().to_owned())
        .collect();
    if selected.is_empty() {
        return Err("failed_nodes_unavailable");
    }
    let max_nodes = project
        .workflow
        .nodes
        .len()
        .max(project.workflow.edges.len());
    for _ in 0..project.workflow.edges.len() {
        let before = selected.len();
        for edge in &project.workflow.edges {
            if selected.contains(&edge.source) && selected.len() < max_nodes {
                selected.insert(edge.target.clone());
            }
        }
        if before == selected.len() {
            break;
        }
    }
    Ok(selected)
}

struct RetryCandidate {
    project: crate::profile::ProjectProfile,
    next: u32,
    source: kiln_ci_core::source::SourceResolution,
    dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
    selected: std::collections::BTreeSet<String>,
    affected: Option<crate::monorepo::RunAffected>,
    untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
    runbook: Option<crate::runbooks::RunbookRunBinding>,
}

impl crate::engine::Engine {
    fn collect_retry_candidate(&self, id: &str) -> Option<RetryCandidate> {
        let run = self.state.runs.get(id)?;
        if run.is_engine_owned_execution() || run.runbook.is_some() || run.fanout_run_id.is_some() {
            return None;
        }
        let project = self
            .profile
            .projects
            .iter()
            .find(|project| project.id == run.project_id)
            .cloned()?;
        if project.retry_failed == 0 {
            return None;
        }
        let outcome = run.outcome();
        if !outcome.is_terminal() || !failed_outcome(outcome) {
            return None;
        }
        let ordinal = run.auto_retry.unwrap_or(0);
        let attempt_count = usize::try_from(ordinal).ok()?;
        if attempt_count >= project.retry_failed {
            return None;
        }
        if run
            .untrusted
            .as_ref()
            .is_some_and(|gate| gate.state() == kiln_ci_core::untrusted::UntrustedState::Superseded)
        {
            return None;
        }
        let selected = failed_selection(&project, run).ok()?;
        let next = ordinal.saturating_add(1);
        if self
            .state
            .runs
            .values()
            .any(|item| item.parent_run_id.as_deref() == Some(id) && item.auto_retry == Some(next))
        {
            return None;
        }
        if let Some(provenance) = &run.dirty_snapshot {
            let record = self.state.snapshots.get(&provenance.manifest_id)?;
            match crate::engine::model::store::snap::resolve_snapshot(&project, record) {
                Ok(resolved) if resolved == run.source => {}
                _ => return None,
            }
        }
        Some(RetryCandidate {
            project,
            next,
            source: run.source.clone(),
            dirty_snapshot: run.dirty_snapshot.clone(),
            selected,
            affected: run.affected.clone(),
            untrusted: run.untrusted.clone(),
            runbook: run.runbook.clone(),
        })
    }

    /// Enqueue at most one automatic failed-node retry per terminal failed run.
    ///
    /// The retry uses the existing `failed` mode: exact source, failed/downstream
    /// subgraph, same untrusted gate and the parent run link. Every existing
    /// refusal (unknown node states, unresolved snapshots, superseded untrusted
    /// runs, retention bounds) leaves the parent unchanged and creates no run.
    // The bounded chain is `retry_failed` automatic attempts per lineage; a
    // partial-node child is never a full clean run, so it cannot satisfy
    // required CI for the exact revision.
    // r[impl kiln.dashboard.complete.reruns] r[impl kiln.web.retry_failed]
    pub(crate) fn auto_retry_failed(&mut self, id: &str) -> Result<(), String> {
        let Some(candidate) = self.collect_retry_candidate(id) else {
            return Ok(());
        };
        let request_id = format!("auto-retry-{}-{id}", candidate.next);
        if !crate::profile::identifier(&request_id) {
            return Ok(());
        }
        let fingerprint = crate::engine::identity(&("auto-retry", id, candidate.next))?;
        if self.request_replay(&request_id, &fingerprint)?.is_some() {
            return Ok(());
        }
        self.pending_untrusted = candidate.untrusted;
        let result = self.enqueue(crate::engine::queue::RunSubmission {
            project: &candidate.project,
            request_id: &request_id,
            fingerprint,
            candidate: crate::engine::queue::CandidateSource {
                resolution: candidate.source,
                dirty_snapshot: candidate.dirty_snapshot,
            },
            parent: Some(id.to_owned()),
            selected: candidate.selected.into_iter().collect(),
            affected: candidate.affected,
            requested_reference: None,
            requested_pull_request: None,
            requested_trigger: None,
            auto_retry: Some(candidate.next),
            runbook: candidate.runbook,
            request_kind: crate::engine::model::RequestKind::Start,
        });
        self.pending_untrusted = None;
        // Retention and other bounded refusals are not poll failures: the
        // parent keeps its failed outcome and the next poll may retry.
        match result {
            Ok(response) => drop(response),
            Err(refusal) => drop(refusal),
        }
        Ok(())
    }
}
