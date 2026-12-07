impl super::GuestMoveState {
    pub fn new(plan: super::GuestMovePlan) -> crate::types::CoreResult<Self> {
        if plan.schema != super::GUEST_MOVE_PLAN_SCHEMA
            || plan.steps.len() != super::GuestMoveStepKind::ORDERED.len()
            || !plan
                .steps
                .iter()
                .zip(super::GuestMoveStepKind::ORDERED)
                .all(|(step, expected)| step.kind == expected)
        {
            return Err(crate::support::refusal(
                "guest_move_plan_invalid",
                "guest_move.plan",
                "guest move plan schema or ordered steps are invalid",
            ));
        }
        plan.identity.validate()?;
        plan.request.validate()?;
        Ok(Self {
            plan,
            aspen_grant: None,
            source_fence: None,
            reconnect: None,
            outcome: super::GuestMoveOutcome::Planned,
        })
    }

    #[must_use]
    pub fn step(&self, kind: super::GuestMoveStepKind) -> Option<&super::PlannedGuestMoveStep> {
        self.plan.steps.get(kind.slot())
    }

    pub(super) fn step_mut(
        &mut self,
        kind: super::GuestMoveStepKind,
    ) -> crate::types::CoreResult<&mut super::PlannedGuestMoveStep> {
        self.plan.steps.get_mut(kind.slot()).ok_or_else(|| {
            crate::support::refusal(
                "guest_move_step_missing",
                "guest_move.step",
                "guest move step is missing from plan",
            )
        })
    }

    #[must_use]
    pub fn has_uncertain_step(&self) -> bool {
        self.plan
            .steps
            .iter()
            .any(|step| step.status == super::GuestMoveStepStatus::Uncertain)
    }

    #[must_use]
    pub fn current_step(&self) -> Option<&super::PlannedGuestMoveStep> {
        self.plan
            .steps
            .iter()
            .find(|step| step.status != super::GuestMoveStepStatus::Observed)
    }

    #[must_use]
    pub fn source_retired(&self) -> bool {
        self.step(super::GuestMoveStepKind::RetireSource)
            .is_some_and(|step| step.status == super::GuestMoveStepStatus::Observed)
    }

    #[must_use]
    pub fn next_step(&self) -> Option<super::GuestMoveStepKind> {
        if self.has_uncertain_step()
            || matches!(
                self.outcome,
                super::GuestMoveOutcome::Completed
                    | super::GuestMoveOutcome::Uncertain
                    | super::GuestMoveOutcome::RestoreFailedPaused
                    | super::GuestMoveOutcome::Aborted
            )
            || self.plan.steps.iter().any(|step| {
                matches!(
                    step.status,
                    super::GuestMoveStepStatus::Requested | super::GuestMoveStepStatus::Failed
                )
            })
        {
            return None;
        }
        let next = self
            .plan
            .steps
            .iter()
            .find(|step| step.status == super::GuestMoveStepStatus::Pending)?
            .kind;
        match next {
            super::GuestMoveStepKind::Restore if self.aspen_grant.is_none() => None,
            super::GuestMoveStepKind::RetireSource
                if self.aspen_grant.is_none()
                    || self.source_fence.is_none()
                    || self.reconnect.is_none() =>
            {
                None
            }
            super::GuestMoveStepKind::Pause
            | super::GuestMoveStepKind::Checkpoint
            | super::GuestMoveStepKind::Transfer
            | super::GuestMoveStepKind::Restore
            | super::GuestMoveStepKind::Reconnect
            | super::GuestMoveStepKind::RetireSource => Some(next),
        }
    }

    // r[impl kiln.sdlc.guest_move.scenario.restored]
    pub fn record_aspen_grant(
        &mut self,
        grant: super::DestinationPlacementGrant,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        grant.plan.validate()?;
        grant.attempt.validate()?;
        grant.session.validate()?;
        grant.grant_id.validate()?;
        grant.source_resources_fenced.validate()?;
        if self.has_uncertain_step() {
            return Err(crate::support::refusal(
                "guest_move_uncertain",
                "guest_move.grant",
                "cannot record placement grant while an earlier step is uncertain",
            ));
        }
        if !self
            .step(super::GuestMoveStepKind::Transfer)
            .is_some_and(|step| step.status == super::GuestMoveStepStatus::Observed)
        {
            return Err(crate::support::refusal(
                "guest_move_order",
                "guest_move.grant",
                "placement grant requires observed pause, checkpoint, and transfer",
            ));
        }
        if grant.plan != self.plan.identity
            || grant.attempt != self.plan.request.attempt
            || grant.session != self.plan.request.session
            || grant.fence != self.plan.request.fence
            || grant.source_host != self.plan.source_host
            || grant.source_placement_version != self.plan.request.placement_version
            || grant.destination_host != self.plan.request.destination
            || grant.destination_placement_version != self.plan.target_placement_version
        {
            return Err(crate::support::refusal(
                "guest_move_stale",
                "guest_move.grant",
                "Aspen placement grant does not match exact plan, fence, hosts, or placement version",
            ));
        }
        self.source_fence = Some(grant.source_resources_fenced.clone());
        self.aspen_grant = Some(grant);
        Ok(())
    }

    pub fn record_source_fence(
        &mut self,
        fence_receipt: crate::types::ContentId,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        fence_receipt.validate()?;
        if self.aspen_grant.is_none() {
            return Err(crate::support::refusal(
                "guest_move_missing_grant",
                "guest_move.source_fence",
                "source fence requires an observed destination placement grant",
            ));
        }
        if self.has_uncertain_step() {
            return Err(crate::support::refusal(
                "guest_move_uncertain",
                "guest_move.source_fence",
                "cannot record source fence while a step is uncertain",
            ));
        }
        self.source_fence = Some(fence_receipt);
        Ok(())
    }

    // r[impl kiln.sdlc.guest_move.scenario.restored]
    pub fn record_reconnect(
        &mut self,
        reconnect: super::ReconnectConfirmation,
    ) -> crate::types::CoreResult<()> {
        self.check_not_halted()?;
        reconnect.plan.validate()?;
        reconnect.attempt.validate()?;
        reconnect.session.validate()?;
        reconnect.reconnect_id.validate()?;
        if reconnect.plan != self.plan.identity
            || reconnect.attempt != self.plan.request.attempt
            || reconnect.session != self.plan.request.session
            || reconnect.epoch != self.plan.target_placement_version
        {
            return Err(crate::support::refusal(
                "guest_move_stale",
                "guest_move.reconnect",
                "Lattice reconnect confirmation does not match plan, session, or target epoch",
            ));
        }
        if !self
            .step(super::GuestMoveStepKind::Restore)
            .is_some_and(|step| step.status == super::GuestMoveStepStatus::Observed)
        {
            return Err(crate::support::refusal(
                "guest_move_order",
                "guest_move.reconnect",
                "reconnect requires an observed destination restore",
            ));
        }
        let step = self.step_mut(super::GuestMoveStepKind::Reconnect)?;
        if !matches!(
            step.status,
            super::GuestMoveStepStatus::Requested | super::GuestMoveStepStatus::Uncertain
        ) {
            return Err(crate::support::refusal(
                "guest_move_order",
                "guest_move.reconnect",
                "reconnect confirmation requires an active or uncertain reconnect step",
            ));
        }
        step.status = super::GuestMoveStepStatus::Observed;
        step.evidence = Some(reconnect.reconnect_id.clone());
        step.diagnostic = None;
        self.reconnect = Some(reconnect);
        self.outcome = if self.has_uncertain_step() {
            super::GuestMoveOutcome::Uncertain
        } else {
            super::GuestMoveOutcome::InProgress
        };
        Ok(())
    }
}
