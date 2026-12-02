use alloc::string::ToString;

impl crate::waves::batch::model::FanOutRun {
    pub fn pause(&mut self, now_ms: u64) -> crate::types::CoreResult<()> {
        if self.admission == crate::waves::batch::model::FanoutAdmissionState::Cancelled
            || self.phase == crate::waves::batch::model::FanoutPhase::Cancelled
        {
            return Err(crate::refusal(
                "fanout_cancelled",
                "admission",
                "cancelled fan-out run cannot be paused",
            ));
        }
        if self.phase == crate::waves::batch::model::FanoutPhase::Completed {
            return Err(crate::refusal(
                "fanout_completed",
                "phase",
                "completed fan-out run cannot be paused",
            ));
        }
        self.admission = crate::waves::batch::model::FanoutAdmissionState::Paused;
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(())
    }

    pub fn continue_admission(&mut self, now_ms: u64) -> crate::types::CoreResult<()> {
        if self.admission == crate::waves::batch::model::FanoutAdmissionState::Cancelled
            || self.phase == crate::waves::batch::model::FanoutPhase::Cancelled
        {
            return Err(crate::refusal(
                "fanout_cancelled",
                "admission",
                "cancelled fan-out run cannot be continued",
            ));
        }
        if self.phase == crate::waves::batch::model::FanoutPhase::Completed {
            return Err(crate::refusal(
                "fanout_completed",
                "phase",
                "completed fan-out run cannot be continued",
            ));
        }
        self.admission = crate::waves::batch::model::FanoutAdmissionState::Open;
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(())
    }

    pub fn cancel(&mut self, now_ms: u64) -> crate::types::CoreResult<()> {
        if self.phase == crate::waves::batch::model::FanoutPhase::Completed {
            return Err(crate::refusal(
                "fanout_completed",
                "phase",
                "completed fan-out run cannot be cancelled",
            ));
        }
        if self.admission == crate::waves::batch::model::FanoutAdmissionState::Cancelled
            || self.phase == crate::waves::batch::model::FanoutPhase::Cancelled
        {
            return Err(crate::refusal(
                "fanout_cancelled",
                "admission",
                "fan-out run is already cancelled",
            ));
        }
        self.admission = crate::waves::batch::model::FanoutAdmissionState::Cancelled;
        if self.stop_reason.is_none() {
            self.stop_reason = Some(crate::waves::batch::model::STOP_REASON_CANCELLED.to_string());
        }
        for child in &mut self.children {
            if child.status == crate::waves::batch::model::FanoutChildStatus::Pending {
                child.status = crate::waves::batch::model::FanoutChildStatus::Skipped;
                child.reason = Some(crate::waves::batch::model::STOP_REASON_CANCELLED.to_string());
            }
        }
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(())
    }

    pub fn exhaust_budget(&mut self, now_ms: u64) {
        let mut has_changed = false;
        for child in &mut self.children {
            if child.status == crate::waves::batch::model::FanoutChildStatus::Pending {
                child.status = crate::waves::batch::model::FanoutChildStatus::Skipped;
                child.reason =
                    Some(crate::waves::batch::model::STOP_REASON_BUDGET_EXHAUSTED.to_string());
                has_changed = true;
            }
        }
        if self.stop_reason.is_none() {
            self.stop_reason =
                Some(crate::waves::batch::model::STOP_REASON_BUDGET_EXHAUSTED.to_string());
            has_changed = true;
        }
        if has_changed {
            self.updated_at_ms = now_ms;
            self.recompute_phase(now_ms);
        }
    }

    pub fn skip_child(
        &mut self,
        index: impl crate::types::ByteBound,
        reason: &str,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        if reason.is_empty()
            || reason.len() > crate::waves::batch::model::MAX_FANOUT_REASON_BYTES
            || reason.chars().any(char::is_control)
        {
            return Err(crate::refusal(
                "fanout_child_reason",
                "children.reason",
                "skip reason is empty, oversized, or contains control characters",
            ));
        }
        let child = crate::types::slice_get_mut(&mut self.children, index).ok_or_else(|| {
            crate::refusal(
                "fanout_child_missing",
                "children",
                "fan-out child index missing",
            )
        })?;
        if child.status != crate::waves::batch::model::FanoutChildStatus::Pending {
            return Err(crate::refusal(
                "fanout_child_state",
                "children.status",
                "only pending fan-out children can be skipped",
            ));
        }
        child.status = crate::waves::batch::model::FanoutChildStatus::Skipped;
        child.reason = Some(reason.to_string());
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(())
    }

    pub fn admit_child(
        &mut self,
        index: impl crate::types::ByteBound,
        run_id: alloc::string::String,
        now_ms: u64,
    ) -> crate::types::CoreResult<()> {
        if self.admission != crate::waves::batch::model::FanoutAdmissionState::Open {
            return Err(crate::refusal(
                "fanout_not_open",
                "admission",
                "fan-out admission is not open",
            ));
        }
        if self.active_count() >= u32::from(self.max_concurrency) {
            return Err(crate::refusal(
                "fanout_concurrency_exceeded",
                "max_concurrency",
                "fan-out active children already at max_concurrency",
            ));
        }
        if run_id.is_empty() {
            return Err(crate::refusal(
                "fanout_child_state",
                "children.run_id",
                "admitted child requires non-empty run_id",
            ));
        }
        let is_pending = crate::types::slice_get(&self.children, index)
            .is_some_and(|c| c.status == crate::waves::batch::model::FanoutChildStatus::Pending);
        if !is_pending {
            return Err(crate::refusal(
                "fanout_child_state",
                "children.status",
                "only pending fan-out children can be admitted",
            ));
        }
        self.budget.record_admit()?;
        let child = crate::types::slice_get_mut(&mut self.children, index).ok_or_else(|| {
            crate::refusal(
                "fanout_child_missing",
                "children",
                "fan-out child index missing",
            )
        })?;
        child.status = crate::waves::batch::model::FanoutChildStatus::Active;
        child.run_id = Some(run_id);
        child.admitted_at_ms = Some(now_ms);
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(())
    }

    pub fn record_child_outcome(
        &mut self,
        index: impl crate::types::ByteBound,
        status: crate::waves::batch::model::FanoutChildStatus,
        outcome_detail: Option<alloc::string::String>,
        reason: Option<alloc::string::String>,
        now_ms: u64,
    ) -> crate::types::CoreResult<bool> {
        if !matches!(
            status,
            crate::waves::batch::model::FanoutChildStatus::Active
                | crate::waves::batch::model::FanoutChildStatus::Success
                | crate::waves::batch::model::FanoutChildStatus::Failure
                | crate::waves::batch::model::FanoutChildStatus::Unknown
        ) {
            return Err(crate::refusal(
                "fanout_child_state",
                "children.status",
                "invalid observed child status transition",
            ));
        }
        let child = crate::types::slice_get_mut(&mut self.children, index).ok_or_else(|| {
            crate::refusal(
                "fanout_child_missing",
                "children",
                "fan-out child index missing",
            )
        })?;
        if child.status == crate::waves::batch::model::FanoutChildStatus::Pending
            || child.status == crate::waves::batch::model::FanoutChildStatus::Skipped
        {
            return Err(crate::refusal(
                "fanout_child_state",
                "children.status",
                "unadmitted fan-out child cannot receive execution outcomes",
            ));
        }
        if let Some(r) = &reason
            && (r.len() > crate::waves::batch::model::MAX_FANOUT_REASON_BYTES
                || r.chars().any(char::is_control))
        {
            return Err(crate::refusal(
                "fanout_child_reason",
                "children.reason",
                "child reason exceeds bound or contains control characters",
            ));
        }
        let completed_at = if matches!(
            status,
            crate::waves::batch::model::FanoutChildStatus::Success
                | crate::waves::batch::model::FanoutChildStatus::Failure
        ) {
            child.completed_at_ms.or(Some(now_ms))
        } else {
            None
        };
        if child.status == status
            && child.outcome_detail == outcome_detail
            && child.reason == reason
            && child.completed_at_ms == completed_at
        {
            return Ok(false);
        }
        child.status = status;
        child.outcome_detail = outcome_detail;
        child.reason = reason;
        child.completed_at_ms = completed_at;
        self.updated_at_ms = now_ms;
        self.recompute_phase(now_ms);
        Ok(true)
    }
}
