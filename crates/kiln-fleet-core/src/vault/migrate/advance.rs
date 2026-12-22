impl super::GuestMoveState {
    pub(super) fn check_not_halted(&self) -> crate::types::CoreResult<()> {
        if matches!(
            self.outcome,
            super::GuestMoveOutcome::Completed
                | super::GuestMoveOutcome::RestoreFailedPaused
                | super::GuestMoveOutcome::Aborted
        ) {
            return Err(crate::support::refusal(
                "guest_move_halted",
                "guest_move.outcome",
                "guest move has already halted or completed",
            ));
        }
        Ok(())
    }

    fn check_prior_steps_observed(
        &self,
        kind: super::GuestMoveStepKind,
    ) -> crate::types::CoreResult<()> {
        for prior in super::GuestMoveStepKind::ORDERED
            .into_iter()
            .take(kind.slot())
        {
            if !self
                .step(prior)
                .is_some_and(|step| step.status == super::GuestMoveStepStatus::Observed)
            {
                return Err(crate::support::refusal(
                    "guest_move_order",
                    "guest_move.step",
                    "guest move steps must run strictly in order after observed completion of prior steps",
                ));
            }
        }
        Ok(())
    }

    fn check_step_preconditions(
        &self,
        kind: super::GuestMoveStepKind,
        fence: u64,
        placement_version: u64,
    ) -> crate::types::CoreResult<()> {
        if fence != self.plan.request.fence
            || placement_version != self.plan.request.placement_version
        {
            return Err(crate::support::refusal(
                "guest_move_stale",
                "guest_move.fence",
                "fence or placement version changed before step execution",
            ));
        }
        if self.has_uncertain_step() || self.outcome == super::GuestMoveOutcome::Uncertain {
            return Err(crate::support::refusal(
                "guest_move_uncertain",
                "guest_move.step",
                "uncertain step blocks subsequent steps until native reconciliation completes",
            ));
        }
        self.check_not_halted()?;
        if self
            .plan
            .steps
            .iter()
            .any(|step| step.status == super::GuestMoveStepStatus::Requested)
        {
            return Err(crate::support::refusal(
                "guest_move_step_in_flight",
                "guest_move.step",
                "another step is already requested and awaiting observation",
            ));
        }
        self.check_prior_steps_observed(kind)?;
        self.check_step_authority(kind)
    }

    fn check_step_authority(&self, kind: super::GuestMoveStepKind) -> crate::types::CoreResult<()> {
        if kind == super::GuestMoveStepKind::Restore && self.aspen_grant.is_none() {
            return Err(crate::support::refusal(
                "guest_move_missing_grant",
                "guest_move.restore",
                "destination restore requires an observed Aspen placement grant",
            ));
        }
        if kind == super::GuestMoveStepKind::RetireSource
            && (self.aspen_grant.is_none()
                || self.source_fence.is_none()
                || self.reconnect.is_none())
        {
            return Err(crate::support::refusal(
                "guest_move_retire_precondition",
                "guest_move.retire_source",
                "source retirement requires observed Aspen destination grant, source fence, and Lattice epoch reconnect",
            ));
        }
        Ok(())
    }

    // r[impl kiln.sdlc.guest_move]
    pub fn begin_step(
        &mut self,
        kind: super::GuestMoveStepKind,
        fence: u64,
        placement_version: u64,
    ) -> crate::types::CoreResult<super::GuestMoveEffect> {
        self.check_step_preconditions(kind, fence, placement_version)?;
        let step = self.step_mut(kind)?;
        if step.status != super::GuestMoveStepStatus::Pending {
            return Err(crate::support::refusal(
                "guest_move_replay",
                "guest_move.step",
                "step was already requested or completed and cannot be re-executed",
            ));
        }
        step.status = super::GuestMoveStepStatus::Requested;
        let step_identity = step.identity.clone();
        self.outcome = super::GuestMoveOutcome::InProgress;
        Ok(super::GuestMoveEffect {
            plan: self.plan.identity.clone(),
            step_identity,
            kind,
            attempt: self.plan.request.attempt.clone(),
            session: self.plan.request.session.clone(),
            fence: self.plan.request.fence,
            source_host: self.plan.source_host.clone(),
            destination_host: self.plan.request.destination.clone(),
            target_placement_version: self.plan.target_placement_version,
        })
    }

    // r[impl kiln.sdlc.guest_move.scenario.uncertain]
    pub fn observe_step(
        &mut self,
        kind: super::GuestMoveStepKind,
        observation: super::GuestMoveStepObservation,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        if kind == super::GuestMoveStepKind::Reconnect
            && matches!(
                observation,
                super::GuestMoveStepObservation::Confirmed { .. }
            )
            && self.reconnect.is_none()
        {
            return Err(crate::support::refusal(
                "guest_move_missing_reconnect",
                "guest_move.reconnect",
                "reconnect step cannot be confirmed without an epoch-scoped ReconnectConfirmation",
            ));
        }
        let step = self.step_mut(kind)?;
        if step.status != super::GuestMoveStepStatus::Requested {
            return Err(crate::support::refusal(
                "guest_move_step_phase",
                "guest_move.step",
                "step observation requires a step in Requested status",
            ));
        }
        match observation {
            super::GuestMoveStepObservation::Confirmed { evidence } => {
                evidence.validate()?;
                step.status = super::GuestMoveStepStatus::Observed;
                step.evidence = Some(evidence);
                step.diagnostic = None;
                if kind == super::GuestMoveStepKind::RetireSource {
                    self.outcome = super::GuestMoveOutcome::Completed;
                }
            }
            super::GuestMoveStepObservation::LostReply { cause } => {
                let cause = sanitize_diagnostic(&cause)?;
                step.status = super::GuestMoveStepStatus::Uncertain;
                step.diagnostic = Some(cause);
                self.outcome = super::GuestMoveOutcome::Uncertain;
            }
            super::GuestMoveStepObservation::Failed { cause } => {
                let cause = sanitize_diagnostic(&cause)?;
                step.status = super::GuestMoveStepStatus::Failed;
                step.diagnostic = Some(cause);
                self.outcome = if kind == super::GuestMoveStepKind::Restore {
                    super::GuestMoveOutcome::RestoreFailedPaused
                } else {
                    super::GuestMoveOutcome::Aborted
                };
            }
        }
        Ok(())
    }

    pub fn mark_step_uncertain(
        &mut self,
        kind: super::GuestMoveStepKind,
        cause: &str,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        self.check_prior_steps_observed(kind)?;
        if self.plan.steps.iter().any(|other| {
            other.kind != kind
                && matches!(
                    other.status,
                    super::GuestMoveStepStatus::Requested | super::GuestMoveStepStatus::Uncertain
                )
        }) {
            return Err(crate::support::refusal(
                "guest_move_step_in_flight",
                "guest_move.step",
                "another step is already requested or uncertain",
            ));
        }
        let cause = sanitize_diagnostic(cause)?;
        let step = self.step_mut(kind)?;
        if !matches!(
            step.status,
            super::GuestMoveStepStatus::Pending
                | super::GuestMoveStepStatus::Requested
                | super::GuestMoveStepStatus::Uncertain
        ) {
            return Err(crate::support::refusal(
                "guest_move_step_phase",
                "guest_move.step",
                "cannot mark completed or failed step as uncertain",
            ));
        }
        step.status = super::GuestMoveStepStatus::Uncertain;
        step.diagnostic = Some(cause);
        self.outcome = super::GuestMoveOutcome::Uncertain;
        Ok(())
    }

    // r[impl kiln.sdlc.guest_move.scenario.uncertain]
    pub fn reconcile_step(
        &mut self,
        kind: super::GuestMoveStepKind,
        observation: super::GuestMoveReconcileObservation,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        if matches!(
            observation,
            super::GuestMoveReconcileObservation::Observed { .. }
        ) {
            self.check_prior_steps_observed(kind)?;
            self.check_step_authority(kind)?;
        }
        if kind == super::GuestMoveStepKind::Reconnect
            && matches!(
                observation,
                super::GuestMoveReconcileObservation::Observed { .. }
            )
            && self.reconnect.is_none()
        {
            return Err(crate::support::refusal(
                "guest_move_missing_reconnect",
                "guest_move.reconnect",
                "reconciling reconnect as observed requires an epoch-scoped ReconnectConfirmation",
            ));
        }
        let step = self.step_mut(kind)?;
        if !matches!(
            step.status,
            super::GuestMoveStepStatus::Uncertain | super::GuestMoveStepStatus::Requested
        ) {
            return Err(crate::support::refusal(
                "guest_move_reconcile_phase",
                "guest_move.reconcile",
                "reconciliation applies only to uncertain or in-flight steps",
            ));
        }
        match observation {
            super::GuestMoveReconcileObservation::Observed { evidence } => {
                evidence.validate()?;
                step.status = super::GuestMoveStepStatus::Observed;
                step.evidence = Some(evidence);
                step.diagnostic = None;
                self.outcome = if self.has_uncertain_step() {
                    super::GuestMoveOutcome::Uncertain
                } else if kind == super::GuestMoveStepKind::RetireSource {
                    super::GuestMoveOutcome::Completed
                } else {
                    super::GuestMoveOutcome::InProgress
                };
            }
            super::GuestMoveReconcileObservation::Failed { cause } => {
                let cause = sanitize_diagnostic(&cause)?;
                step.status = super::GuestMoveStepStatus::Failed;
                step.diagnostic = Some(cause);
                self.outcome = if kind == super::GuestMoveStepKind::Restore {
                    super::GuestMoveOutcome::RestoreFailedPaused
                } else {
                    super::GuestMoveOutcome::Aborted
                };
            }
            super::GuestMoveReconcileObservation::StillUnknown { cause } => {
                let cause = sanitize_diagnostic(&cause)?;
                step.status = super::GuestMoveStepStatus::Uncertain;
                step.diagnostic = Some(cause);
                self.outcome = super::GuestMoveOutcome::Uncertain;
            }
        }
        Ok(())
    }
}

fn sanitize_diagnostic(cause: &str) -> crate::types::CoreResult<alloc::string::String> {
    let trimmed = cause.trim();
    if trimmed.is_empty() {
        return Err(crate::support::refusal(
            "guest_move_diagnostic",
            "guest_move.diagnostic",
            "diagnostic cause must not be empty",
        ));
    }
    let clean: alloc::string::String = trimmed
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(super::MAX_GUEST_MOVE_DIAGNOSTIC_BYTES)
        .collect();
    Ok(clean)
}
