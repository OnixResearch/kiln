//! Durable work admission for CI logical starts.
//!
//! The trigger coordinator hands every newly admitted logical start to a
//! [`CiStartSink`] before it persists its ledger. The work item is keyed only
//! by the logical start id (the id is part of the deterministic title and
//! outcome that the work queue hashes into its identity), so a replayed,
//! redelivered or crash-recovered start converges on the same work item
//! instead of admitting a second one.

use crate::orchestrate::triggers::{StartSink, StartWork, WorkTarget};

/// Actor name offered to the work queue; it falls back to an enrolled actor.
const CI_ACTOR: &str = "ci-trigger";

impl crate::gateway::core::Service {
    /// Admit the work item for one CI logical start.
    ///
    /// Returns the queue's admission outcome (`admitted`, `duplicate`, ...).
    ///
    /// # Errors
    /// Returns the queue's refusal, for example an unenrolled repository.
    pub(in crate::gateway) fn admit_ci_start_work(
        &self,
        work: &StartWork,
        target: &WorkTarget,
        now_ms: u64,
    ) -> Result<&'static str, String> {
        let start_id = work.start.logical_start_id.as_str();
        let title = format!("CI start {} {start_id}", work.scheduler);
        let requested_outcome = format!(
            "Run CI scheduler `{}` for candidate `{}` (logical start {start_id}).",
            work.scheduler,
            work.start.candidate_id.as_str(),
        );
        if self.cluster().is_some() {
            let body = serde_json::to_vec(&serde_json::json!({
                "repository": target.repository,
                "title": title,
                "requested_outcome": requested_outcome,
                "priority": target.priority,
                "permitted_paths": target.permitted_paths,
                "interactive": false,
                "budget_attempts": target.budget_attempts,
            }))
            .map_err(|err| format!("cannot encode CI start work request: {err}"))?;
            if let Some(response) =
                self.replicate_internal("POST", "/v1/work/admit", &body, now_ms)?
            {
                if !(200..300).contains(&response.status) {
                    return Err(format!(
                        "replicated CI work admission failed (HTTP {}): {}",
                        response.status, response.body
                    ));
                }
                let outcome = match response.body.get("outcome").and_then(|v| v.as_str()) {
                    Some("duplicate") => "duplicate",
                    Some("superseded") => "superseded",
                    Some("stale") => "stale",
                    _ => "admitted",
                };
                return Ok(outcome);
            }
        }
        let spec = kiln_implementer::OperatorWorkSpec {
            repository: target.repository.clone(),
            title,
            requested_outcome,
            priority: target.priority,
            permitted_paths: target.permitted_paths.clone(),
            interactive: false,
            budget_attempts: target.budget_attempts,
        };
        let mut pool = self.open("POST /v1/work/admit").map_err(|error| {
            format!(
                "the fleet store refused the route (HTTP {})",
                error.0.status
            )
        })?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)
            .map_err(|error| format!("the fleet store is unavailable (HTTP {})", error.0.status))?;
        let (work_id, decision, _work) = implementer
            .admit_operator_work(&spec, CI_ACTOR, now_ms)
            .map_err(|error| error.to_string())?;
        self.record_work_meta(work_id.as_str(), None, CI_ACTOR.to_owned());
        let outcome = match decision {
            kiln_impl_core::AdmissionDecision::Admitted { .. } => "admitted",
            kiln_impl_core::AdmissionDecision::Duplicate { .. } => "duplicate",
            kiln_impl_core::AdmissionDecision::Superseded { .. } => "superseded",
            kiln_impl_core::AdmissionDecision::Stale { .. } => "stale",
        };
        crate::log::info(
            "ci_trigger.work_admitted",
            serde_json::json!({
                "scheduler": work.scheduler,
                "logical_start_id": start_id,
                "work_id": work_id,
                "repository": target.repository,
                "outcome": outcome,
            }),
        );
        Ok(outcome)
    }

    /// The [`StartSink`] that turns this service's CI starts into queued work.
    ///
    /// `targets` is the configured scheduler → work destination table;
    /// schedulers without an entry fall back to the repository their own
    /// delivery names.
    #[must_use]
    pub(crate) fn ci_start_sink(
        self: &std::sync::Arc<Self>,
        targets: &[WorkTarget],
    ) -> std::sync::Arc<dyn StartSink> {
        std::sync::Arc::new(CiStartSink {
            service: std::sync::Arc::downgrade(self),
            targets: targets
                .iter()
                .map(|target| (target.scheduler.clone(), target.clone()))
                .collect(),
        })
    }
}

/// Work-queue sink holding the service weakly: the actor thread must never
/// keep the service alive past an orderly shutdown.
#[derive(Debug)]
struct CiStartSink {
    service: std::sync::Weak<crate::gateway::core::Service>,
    targets: std::collections::BTreeMap<String, WorkTarget>,
}

impl StartSink for CiStartSink {
    fn admit(&self, work: &StartWork) -> Result<(), String> {
        let service = self
            .service
            .upgrade()
            .ok_or_else(|| "the fleet service has stopped".to_owned())?;
        // A cluster follower must not admit work on its own: the start fails
        // before the trigger ledger persists, so it converges on the next
        // delivery once this plane leads (or at the leader).
        if !service.is_commit_authority() {
            return Err(
                "this plane is not the fenced cluster leader; CI starts are admitted by the leader"
                    .to_owned(),
            );
        }
        let target = match self.targets.get(&work.scheduler) {
            Some(target) => target.clone(),
            None => {
                let repository = work.repository.as_deref().ok_or_else(|| {
                    format!(
                        "scheduler `{}` has no work target and its delivery names no repository",
                        work.scheduler
                    )
                })?;
                WorkTarget::for_repository(&work.scheduler, repository)
            }
        };
        let now_ms = (service.clock)();
        let outcome = service.admit_ci_start_work(work, &target, now_ms)?;
        if outcome == "admitted" {
            // Poller and tick starts bypass `route`, so wake watchers here.
            service.notify_watch();
        }
        Ok(())
    }
}
