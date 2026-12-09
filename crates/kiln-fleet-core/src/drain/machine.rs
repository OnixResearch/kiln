use alloc::collections::BTreeSet;
use alloc::string::String;

use crate::types::CoreResult;

use super::types::{
    EvacuationVerification, HostDrainEffect, HostDrainOutcome, HostDrainPlan,
    HostDrainReconcileObservation, HostDrainState, HostDrainStepKind, HostDrainStepObservation,
    HostDrainStepStatus, PlannedDrainStep, RaftLeaderReceipt, ResumeRebalancePlan,
};

impl HostDrainState {
    /// Construct a fresh drain state machine from a validated [`HostDrainPlan`].
    pub fn new(plan: HostDrainPlan) -> CoreResult<Self> {
        if plan.schema != super::HOST_DRAIN_PLAN_SCHEMA
            || plan.steps.len() != HostDrainStepKind::ORDERED.len()
            || !plan
                .steps
                .iter()
                .zip(HostDrainStepKind::ORDERED)
                .all(|(step, expected)| step.kind == expected)
        {
            return Err(crate::support::refusal(
                "host_drain_plan_invalid",
                "drain.plan",
                "host drain plan schema or ordered steps are invalid",
            ));
        }
        plan.identity.validate()?;
        plan.bounds.validate()?;
        if !crate::support::bounded_token(&plan.host, super::MAX_HOST_DRAIN_TOKEN_BYTES) {
            return Err(crate::support::refusal(
                "host_drain_plan_invalid",
                "drain.plan.host",
                "host drain plan host name is invalid",
            ));
        }
        Ok(Self {
            plan,
            outcome: HostDrainOutcome::Planned,
            raft_receipt: None,
            verification: None,
            resume_plan: None,
        })
    }

    #[must_use]
    pub fn step(&self, kind: HostDrainStepKind) -> Option<&PlannedDrainStep> {
        self.plan.steps.get(kind.slot())
    }

    fn step_mut(&mut self, kind: HostDrainStepKind) -> CoreResult<&mut PlannedDrainStep> {
        self.plan.steps.get_mut(kind.slot()).ok_or_else(|| {
            crate::support::refusal(
                "host_drain_step_missing",
                "drain.step",
                "host drain step is missing from plan",
            )
        })
    }

    #[must_use]
    pub fn has_uncertain_step(&self) -> bool {
        self.plan
            .steps
            .iter()
            .any(|step| step.status == HostDrainStepStatus::Uncertain)
    }

    /// True ONLY when all evacuation steps have cleanly completed, zero steps are
    /// uncertain, and `VerifyEvacuation` confirmed zero active workloads on the host.
    #[must_use]
    pub fn is_ready_for_maintenance(&self) -> bool {
        self.outcome == HostDrainOutcome::ReadyForMaintenance
            && !self.has_uncertain_step()
            && self
                .verification
                .as_ref()
                .is_some_and(EvacuationVerification::is_clean)
            && HostDrainStepKind::EVACUATION_ORDERED.into_iter().all(|kind| {
                self.step(kind)
                    .is_some_and(|step| step.status == HostDrainStepStatus::Observed)
            })
    }

    /// True ONLY when it is safe to retire/reboot/deploy the draining host.
    /// Never returns true while any step is uncertain, failed, or unverified.
    #[must_use]
    pub fn source_retire_permitted(&self) -> bool {
        self.is_ready_for_maintenance()
    }

    /// Next evacuation step eligible to run, or `None` if halted, uncertain,
    /// in-flight, or already ready for maintenance.
    #[must_use]
    pub fn next_step(&self) -> Option<HostDrainStepKind> {
        if self.has_uncertain_step()
            || matches!(
                self.outcome,
                HostDrainOutcome::Uncertain
                    | HostDrainOutcome::ReadyForMaintenance
                    | HostDrainOutcome::Resumed
                    | HostDrainOutcome::Aborted
                    | HostDrainOutcome::TimedOut
            )
            || self.plan.steps.iter().any(|step| {
                matches!(
                    step.status,
                    HostDrainStepStatus::Requested | HostDrainStepStatus::Failed
                )
            })
        {
            return None;
        }
        HostDrainStepKind::EVACUATION_ORDERED
            .into_iter()
            .find(|kind| {
                self.step(*kind)
                    .is_some_and(|step| step.status == HostDrainStepStatus::Pending)
            })
    }

    /// Enforce overall drain deadline and per-step timeout bounds at `now_ms`.
    ///
    /// - If `now_ms >= drain_deadline_ms` while evacuation is active, transitions to `TimedOut`.
    /// - If an in-flight `Requested` step exceeded `step_timeout_ms`, marks that step
    ///   `Uncertain` and transitions the drain to `Uncertain` (fail-closed: never assume a
    ///   timed-out remote operation did not mutate remote state).
    pub fn check_timeouts(&mut self, now_ms: u64) -> HostDrainOutcome {
        if matches!(
            self.outcome,
            HostDrainOutcome::ReadyForMaintenance
                | HostDrainOutcome::Resumed
                | HostDrainOutcome::Aborted
                | HostDrainOutcome::TimedOut
        ) {
            return self.outcome;
        }

        if now_ms >= self.plan.drain_deadline_ms {
            for step in &mut self.plan.steps {
                if step.status == HostDrainStepStatus::Requested {
                    step.status = HostDrainStepStatus::Uncertain;
                    step.diagnostic = Some(String::from("drain deadline exceeded while step in flight"));
                }
            }
            self.outcome = HostDrainOutcome::TimedOut;
            return self.outcome;
        }

        let step_timeout = self.plan.bounds.step_timeout_ms;
        let mut timed_out_step = false;
        for step in &mut self.plan.steps {
            if step.status == HostDrainStepStatus::Requested
                && let Some(started_at_ms) = step.started_at_ms
                && now_ms.saturating_sub(started_at_ms) >= step_timeout
            {
                step.status = HostDrainStepStatus::Uncertain;
                step.diagnostic = Some(String::from("step timeout exceeded; outcome uncertain"));
                timed_out_step = true;
            }
        }
        if timed_out_step {
            self.outcome = HostDrainOutcome::Uncertain;
        }
        self.outcome
    }

    /// Begin executing one evacuation step in strict order.
    pub fn begin_step(
        &mut self,
        kind: HostDrainStepKind,
        now_ms: u64,
    ) -> CoreResult<HostDrainEffect> {
        if kind == HostDrainStepKind::ResumeAndRebalance {
            return Err(crate::support::refusal(
                "host_drain_use_resume",
                "drain.step",
                "use resume_and_rebalance() after ReadyForMaintenance to execute ResumeAndRebalance",
            ));
        }
        self.check_can_advance(now_ms)?;
        self.check_prior_steps_observed(kind)?;
        if kind == HostDrainStepKind::DrainReservations
            && !self.plan.raft_transfers.is_empty()
            && self.raft_receipt.is_none()
        {
            return Err(crate::support::refusal(
                "host_drain_missing_raft_receipt",
                "drain.raft_transfer",
                "cannot advance past Raft transfer without a confirmed healthy peer leader receipt",
            ));
        }

        let max_retries = self.plan.bounds.max_step_retries;
        let step_timeout_ms = self.plan.bounds.step_timeout_ms;
        let drain_deadline_ms = self.plan.drain_deadline_ms;
        let plan_id = self.plan.identity.clone();
        let host = self.plan.host.clone();

        let step = self.step_mut(kind)?;
        if step.status != HostDrainStepStatus::Pending {
            return Err(crate::support::refusal(
                "host_drain_step_replay",
                "drain.step",
                "step is not in Pending status and cannot be started",
            ));
        }
        let next_attempt = step.attempts.checked_add(1).ok_or_else(|| {
            crate::support::refusal(
                "host_drain_retry_overflow",
                "drain.step.attempts",
                "step attempt counter overflow",
            )
        })?;
        if next_attempt > max_retries {
            self.outcome = HostDrainOutcome::Aborted;
            return Err(crate::support::refusal(
                "host_drain_retry_budget_exhausted",
                "drain.step.attempts",
                "step retry budget exhausted; aborting drain fail-closed",
            ));
        }

        let step_deadline_ms = now_ms
            .saturating_add(step_timeout_ms)
            .min(drain_deadline_ms);
        step.attempts = next_attempt;
        step.started_at_ms = Some(now_ms);
        step.status = HostDrainStepStatus::Requested;
        let step_identity = step.identity.clone();
        self.outcome = HostDrainOutcome::InProgress;

        Ok(HostDrainEffect {
            plan: plan_id,
            step_identity,
            kind,
            host,
            attempt_number: next_attempt,
            started_at_ms: now_ms,
            step_deadline_ms,
        })
    }

    /// Observe the outcome of an in-flight step (`CordonHost`, `DrainReservations`,
    /// `EvacuateGuests`, `MigrateAgents`).
    ///
    /// For `TransferRaftLeader` with planned leader transfers, use [`Self::observe_raft_transfer`].
    /// For `VerifyEvacuation`, use [`Self::observe_evacuation_verification`].
    pub fn observe_step(
        &mut self,
        kind: HostDrainStepKind,
        observation: HostDrainStepObservation,
    ) -> CoreResult<()> {
        self.check_not_halted()?;
        if matches!(
            observation,
            HostDrainStepObservation::Confirmed { .. }
        ) {
            if kind == HostDrainStepKind::TransferRaftLeader && !self.plan.raft_transfers.is_empty()
            {
                return Err(crate::support::refusal(
                    "host_drain_missing_raft_receipt",
                    "drain.raft_transfer",
                    "TransferRaftLeader with planned leader handoffs requires observe_raft_transfer()",
                ));
            }
            if kind == HostDrainStepKind::VerifyEvacuation {
                return Err(crate::support::refusal(
                    "host_drain_missing_verification",
                    "drain.verify_evacuation",
                    "VerifyEvacuation requires observe_evacuation_verification()",
                ));
            }
        }

        let max_retries = self.plan.bounds.max_step_retries;
        let step = self.step_mut(kind)?;
        if step.status != HostDrainStepStatus::Requested {
            return Err(crate::support::refusal(
                "host_drain_step_phase",
                "drain.step",
                "step observation requires a step in Requested status",
            ));
        }

        match observation {
            HostDrainStepObservation::Confirmed { evidence } => {
                evidence.validate()?;
                step.status = HostDrainStepStatus::Observed;
                step.evidence = Some(evidence);
                step.diagnostic = None;
            }
            HostDrainStepObservation::LostReply { cause } => {
                let clean = sanitize_diagnostic(&cause)?;
                step.status = HostDrainStepStatus::Uncertain;
                step.diagnostic = Some(clean);
                self.outcome = HostDrainOutcome::Uncertain;
            }
            HostDrainStepObservation::Failed { cause, retryable } => {
                let clean = sanitize_diagnostic(&cause)?;
                step.diagnostic = Some(clean);
                if retryable && step.attempts < max_retries {
                    step.status = HostDrainStepStatus::Pending;
                    step.started_at_ms = None;
                } else {
                    step.status = HostDrainStepStatus::Failed;
                    self.outcome = HostDrainOutcome::Aborted;
                }
            }
        }
        Ok(())
    }

    /// Record a verified Raft leadership transfer receipt for [`HostDrainStepKind::TransferRaftLeader`].
    ///
    /// Fails closed unless every planned Raft group reports a healthy peer leader
    /// distinct from `self.plan.host` and `remaining_healthy_voters >= quorum_size`.
    pub fn observe_raft_transfer(&mut self, receipt: RaftLeaderReceipt) -> CoreResult<()> {
        self.check_not_halted()?;
        receipt.evidence.validate()?;
        if self.plan.steps.iter().any(|step| {
            step.kind != HostDrainStepKind::TransferRaftLeader
                && step.status == HostDrainStepStatus::Uncertain
        }) {
            return Err(crate::support::refusal(
                "host_drain_uncertain",
                "drain.raft_transfer",
                "cannot confirm Raft transfer while another step is uncertain",
            ));
        }
        let step_status = self
            .step(HostDrainStepKind::TransferRaftLeader)
            .map(|step| step.status);
        if !matches!(
            step_status,
            Some(HostDrainStepStatus::Requested | HostDrainStepStatus::Uncertain)
        ) {
            return Err(crate::support::refusal(
                "host_drain_step_phase",
                "drain.raft_transfer",
                "TransferRaftLeader must be Requested or Uncertain before confirming leader receipt",
            ));
        }

        let mut seen_groups = BTreeSet::new();
        for group in &receipt.groups {
            if !crate::support::bounded_token(
                &group.group_name,
                super::MAX_HOST_DRAIN_TOKEN_BYTES,
            ) || !crate::support::bounded_token(
                &group.observed_leader,
                super::MAX_HOST_DRAIN_TOKEN_BYTES,
            ) || !seen_groups.insert(group.group_name.as_str())
            {
                return Err(crate::support::refusal(
                    "host_drain_raft_receipt_invalid",
                    "drain.raft_transfer",
                    "Raft leader receipt contains invalid or duplicate group/leader tokens",
                ));
            }
            if group.observed_leader == self.plan.host {
                return Err(crate::support::refusal(
                    "host_drain_leader_still_on_host",
                    "drain.raft_transfer",
                    "draining host still holds Raft leadership; refusing to advance",
                ));
            }
            if !group.leader_healthy {
                return Err(crate::support::refusal(
                    "host_drain_unhealthy_leader",
                    "drain.raft_transfer",
                    "new Raft leader is not confirmed healthy",
                ));
            }
            if group.quorum_size == 0 || group.remaining_healthy_voters < group.quorum_size {
                return Err(crate::support::refusal(
                    "host_drain_quorum_loss",
                    "drain.raft_transfer",
                    "Raft leader receipt shows remaining healthy voters below quorum",
                ));
            }
        }

        for planned in &self.plan.raft_transfers {
            let Some(observed) = receipt
                .groups
                .iter()
                .find(|observed| observed.group_name == planned.group_name)
            else {
                return Err(crate::support::refusal(
                    "host_drain_raft_receipt_incomplete",
                    "drain.raft_transfer",
                    "Raft leader receipt is missing a planned consensus group transfer",
                ));
            };
            if observed.quorum_size != planned.quorum_size
                || observed.remaining_healthy_voters < planned.quorum_size
            {
                return Err(crate::support::refusal(
                    "host_drain_quorum_loss",
                    "drain.raft_transfer",
                    "Raft leader receipt quorum does not match planned consensus quorum",
                ));
            }
        }

        let evidence = receipt.evidence.clone();
        let step = self.step_mut(HostDrainStepKind::TransferRaftLeader)?;
        step.status = HostDrainStepStatus::Observed;
        step.evidence = Some(evidence);
        step.diagnostic = None;
        self.raft_receipt = Some(receipt);
        self.outcome = if self.has_uncertain_step() {
            HostDrainOutcome::Uncertain
        } else {
            HostDrainOutcome::InProgress
        };
        Ok(())
    }

    /// Record the `kiln doctor host` verification observation for [`HostDrainStepKind::VerifyEvacuation`].
    ///
    /// Fails closed unless `verification.is_clean()` (cordoned + zero leaders, reservations,
    /// running guests, bare-metal agents, and host-bound claims). On clean confirmation,
    /// transitions to [`HostDrainOutcome::ReadyForMaintenance`].
    pub fn observe_evacuation_verification(
        &mut self,
        verification: EvacuationVerification,
    ) -> CoreResult<()> {
        self.check_not_halted()?;
        verification.evidence.validate()?;
        if self.plan.steps.iter().any(|step| {
            step.kind != HostDrainStepKind::VerifyEvacuation
                && step.status == HostDrainStepStatus::Uncertain
        }) {
            return Err(crate::support::refusal(
                "host_drain_uncertain",
                "drain.verify_evacuation",
                "cannot verify evacuation while an earlier step is uncertain",
            ));
        }
        self.check_prior_steps_observed(HostDrainStepKind::VerifyEvacuation)?;
        let step_status = self
            .step(HostDrainStepKind::VerifyEvacuation)
            .map(|step| step.status);
        if !matches!(
            step_status,
            Some(HostDrainStepStatus::Requested | HostDrainStepStatus::Uncertain)
        ) {
            return Err(crate::support::refusal(
                "host_drain_step_phase",
                "drain.verify_evacuation",
                "VerifyEvacuation must be in Requested or Uncertain status",
            ));
        }

        if !verification.is_clean() {
            let step = self.step_mut(HostDrainStepKind::VerifyEvacuation)?;
            step.status = HostDrainStepStatus::Failed;
            step.diagnostic = Some(String::from(
                "host still has active workloads, leaders, claims, or is not cordoned",
            ));
            self.verification = Some(verification);
            self.outcome = HostDrainOutcome::Aborted;
            return Err(crate::support::refusal(
                "host_drain_not_empty",
                "drain.verify_evacuation",
                "evacuation verification failed: host still has active workloads or is not cordoned",
            ));
        }

        let evidence = verification.evidence.clone();
        let step = self.step_mut(HostDrainStepKind::VerifyEvacuation)?;
        step.status = HostDrainStepStatus::Observed;
        step.evidence = Some(evidence);
        step.diagnostic = None;
        self.verification = Some(verification);
        self.outcome = HostDrainOutcome::ReadyForMaintenance;
        Ok(())
    }

    /// Reconcile an [`HostDrainStepStatus::Uncertain`] (or in-flight) step after inspecting
    /// authoritative host/cluster state.
    pub fn reconcile_step(
        &mut self,
        kind: HostDrainStepKind,
        observation: HostDrainReconcileObservation,
    ) -> CoreResult<()> {
        self.check_not_halted()?;
        if matches!(observation, HostDrainReconcileObservation::Observed { .. }) {
            if kind == HostDrainStepKind::TransferRaftLeader && !self.plan.raft_transfers.is_empty()
            {
                return Err(crate::support::refusal(
                    "host_drain_missing_raft_receipt",
                    "drain.reconcile",
                    "reconciling TransferRaftLeader requires observe_raft_transfer()",
                ));
            }
            if kind == HostDrainStepKind::VerifyEvacuation {
                return Err(crate::support::refusal(
                    "host_drain_missing_verification",
                    "drain.reconcile",
                    "reconciling VerifyEvacuation requires a clean EvacuationVerification",
                ));
            }
            self.check_prior_steps_observed(kind)?;
        }

        let step = self.step_mut(kind)?;
        if !matches!(
            step.status,
            HostDrainStepStatus::Uncertain | HostDrainStepStatus::Requested
        ) {
            return Err(crate::support::refusal(
                "host_drain_reconcile_phase",
                "drain.reconcile",
                "reconciliation applies only to Uncertain or Requested steps",
            ));
        }

        match observation {
            HostDrainReconcileObservation::Observed { evidence } => {
                evidence.validate()?;
                step.status = HostDrainStepStatus::Observed;
                step.evidence = Some(evidence);
                step.diagnostic = None;
                self.outcome = if self.has_uncertain_step() {
                    HostDrainOutcome::Uncertain
                } else {
                    HostDrainOutcome::InProgress
                };
            }
            HostDrainReconcileObservation::StillUnknown { cause } => {
                let clean = sanitize_diagnostic(&cause)?;
                step.status = HostDrainStepStatus::Uncertain;
                step.diagnostic = Some(clean);
                self.outcome = HostDrainOutcome::Uncertain;
            }
            HostDrainReconcileObservation::Failed { cause } => {
                let clean = sanitize_diagnostic(&cause)?;
                step.status = HostDrainStepStatus::Failed;
                step.diagnostic = Some(clean);
                self.outcome = HostDrainOutcome::Aborted;
            }
        }
        Ok(())
    }

    /// Execute post-maintenance resume & rebalance once maintenance completes cleanly.
    ///
    /// Refuses if the drain never reached [`HostDrainOutcome::ReadyForMaintenance`] or if
    /// the host is currently degraded (`crate::scheduling::can_resume`).
    pub fn resume_and_rebalance(
        &mut self,
        resumed_at_ms: u64,
        is_degraded: bool,
    ) -> CoreResult<ResumeRebalancePlan> {
        if !self.is_ready_for_maintenance() {
            return Err(crate::support::refusal(
                "host_drain_not_ready_for_resume",
                "drain.resume",
                "host can only resume and rebalance after reaching ReadyForMaintenance",
            ));
        }
        let resume_plan = super::plan::plan_host_resume(&self.plan, resumed_at_ms, is_degraded)?;
        let evidence = resume_plan.identity.clone();
        let step = self.step_mut(HostDrainStepKind::ResumeAndRebalance)?;
        step.attempts = step.attempts.saturating_add(1);
        step.started_at_ms = Some(resumed_at_ms);
        step.status = HostDrainStepStatus::Observed;
        step.evidence = Some(evidence);
        step.diagnostic = None;
        self.resume_plan = Some(resume_plan.clone());
        self.outcome = HostDrainOutcome::Resumed;
        Ok(resume_plan)
    }

    fn check_not_halted(&self) -> CoreResult<()> {
        if matches!(
            self.outcome,
            HostDrainOutcome::ReadyForMaintenance
                | HostDrainOutcome::Resumed
                | HostDrainOutcome::Aborted
                | HostDrainOutcome::TimedOut
        ) {
            return Err(crate::support::refusal(
                "host_drain_halted",
                "drain.outcome",
                "host drain has already completed, timed out, or aborted",
            ));
        }
        Ok(())
    }

    fn check_can_advance(&mut self, now_ms: u64) -> CoreResult<()> {
        if self.has_uncertain_step() || self.outcome == HostDrainOutcome::Uncertain {
            return Err(crate::support::refusal(
                "host_drain_uncertain",
                "drain.step",
                "uncertain step blocks subsequent steps until reconciliation completes",
            ));
        }
        self.check_not_halted()?;
        if now_ms >= self.plan.drain_deadline_ms {
            self.outcome = HostDrainOutcome::TimedOut;
            return Err(crate::support::refusal(
                "host_drain_timed_out",
                "drain.deadline",
                "host drain deadline exceeded; refusing further step execution",
            ));
        }
        if self
            .plan
            .steps
            .iter()
            .any(|step| step.status == HostDrainStepStatus::Requested)
        {
            return Err(crate::support::refusal(
                "host_drain_step_in_flight",
                "drain.step",
                "another drain step is already requested and awaiting observation",
            ));
        }
        Ok(())
    }

    fn check_prior_steps_observed(&self, kind: HostDrainStepKind) -> CoreResult<()> {
        for prior in HostDrainStepKind::ORDERED.into_iter().take(kind.slot()) {
            if !self
                .step(prior)
                .is_some_and(|step| step.status == HostDrainStepStatus::Observed)
            {
                return Err(crate::support::refusal(
                    "host_drain_order",
                    "drain.step",
                    "host drain steps must execute strictly in order after prior steps are observed",
                ));
            }
        }
        Ok(())
    }
}

fn sanitize_diagnostic(cause: &str) -> CoreResult<String> {
    let trimmed = cause.trim();
    if trimmed.is_empty() {
        return Err(crate::support::refusal(
            "host_drain_diagnostic",
            "drain.diagnostic",
            "diagnostic cause must not be empty",
        ));
    }
    let mut clean = String::new();
    for ch in trimmed
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
    {
        if clean.len().saturating_add(ch.len_utf8()) > super::MAX_HOST_DRAIN_DIAGNOSTIC_BYTES {
            break;
        }
        clean.push(ch);
    }
    Ok(clean)
}
