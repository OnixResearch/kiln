impl crate::waves::batch::model::FanoutChild {
    pub fn validate(
        &self,
        mode: crate::waves::batch::model::FanoutMode,
        expected_index: impl crate::types::ByteBound,
    ) -> crate::types::CoreResult<()> {
        if !crate::types::bound_equals_u16(expected_index, self.index) {
            return Err(crate::refusal(
                "fanout_child_index",
                "children.index",
                "fan-out child index is out of order",
            ));
        }
        if self.target.is_empty()
            || self.repository.is_empty()
            || self.project_id.is_empty()
            || self.resolved_reference.is_empty()
            || !is_hex40(&self.source_revision)
        {
            return Err(crate::refusal(
                "fanout_child_invalid",
                "children",
                "fan-out child target or revision metadata is invalid",
            ));
        }
        crate::source::validate_resolution(&self.source)?;
        if self.source.exact_revision.native_id.as_str() != self.source_revision {
            return Err(crate::refusal(
                "fanout_child_revision",
                "children.source_revision",
                "fan-out child source_revision differs from frozen source resolution",
            ));
        }
        self.validate_scope_and_status(mode)
    }

    fn validate_scope_and_status(
        &self,
        mode: crate::waves::batch::model::FanoutMode,
    ) -> crate::types::CoreResult<()> {
        match (mode, &self.write_scope) {
            (crate::waves::batch::model::FanoutMode::Mutating, Some(scope)) => scope.validate()?,
            (crate::waves::batch::model::FanoutMode::ReadOnly, None) => {}
            _ => {
                return Err(crate::refusal(
                    "fanout_child_scope",
                    "children.write_scope",
                    "fan-out child write scope conflicts with runbook mode",
                ));
            }
        }
        match self.status {
            crate::waves::batch::model::FanoutChildStatus::Pending => {
                if self.run_id.is_some() {
                    return Err(crate::refusal(
                        "fanout_child_state",
                        "children.run_id",
                        "pending fan-out child must not reference a run_id",
                    ));
                }
            }
            crate::waves::batch::model::FanoutChildStatus::Active
            | crate::waves::batch::model::FanoutChildStatus::Success
            | crate::waves::batch::model::FanoutChildStatus::Failure
            | crate::waves::batch::model::FanoutChildStatus::Unknown => {
                if self.run_id.as_deref().is_none_or(str::is_empty) {
                    return Err(crate::refusal(
                        "fanout_child_state",
                        "children.run_id",
                        "admitted fan-out child requires a run_id",
                    ));
                }
            }
            crate::waves::batch::model::FanoutChildStatus::Skipped => {
                if self.run_id.is_some() {
                    return Err(crate::refusal(
                        "fanout_child_state",
                        "children.run_id",
                        "skipped fan-out child must not reference a run_id",
                    ));
                }
                if self.reason.as_deref().is_none_or(|r| {
                    r.is_empty() || r.len() > crate::waves::batch::model::MAX_FANOUT_REASON_BYTES
                }) {
                    return Err(crate::refusal(
                        "fanout_child_state",
                        "children.reason",
                        "skipped fan-out child requires a bounded reason",
                    ));
                }
            }
        }
        if let Some(reason) = &self.reason
            && (reason.len() > crate::waves::batch::model::MAX_FANOUT_REASON_BYTES
                || reason.chars().any(char::is_control))
        {
            return Err(crate::refusal(
                "fanout_child_reason",
                "children.reason",
                "fan-out child reason exceeds bound or contains control characters",
            ));
        }
        Ok(())
    }
}

impl crate::waves::batch::model::FanOutRun {
    fn count_children(
        &self,
        predicate: impl Fn(crate::waves::batch::model::FanoutChildStatus) -> bool,
    ) -> u32 {
        let mut count = 0_u32;
        for child in &self.children {
            if predicate(child.status) {
                count = count.saturating_add(1);
            }
        }
        count
    }

    #[must_use]
    pub fn active_count(&self) -> u32 {
        self.count_children(crate::waves::batch::model::FanoutChildStatus::is_active)
    }

    #[must_use]
    pub fn pending_count(&self) -> u32 {
        self.count_children(crate::waves::batch::model::FanoutChildStatus::is_pending)
    }

    #[must_use]
    pub fn counts(&self) -> crate::waves::batch::model::FanoutCounts {
        let mut counts = crate::waves::batch::model::FanoutCounts {
            total: self.children.len(),
            pending: 0,
            active: 0,
            success: 0,
            failure: 0,
            unknown: 0,
            skipped: 0,
        };
        for child in &self.children {
            match child.status {
                crate::waves::batch::model::FanoutChildStatus::Pending => {
                    counts.pending = counts.pending.saturating_add(1);
                }
                crate::waves::batch::model::FanoutChildStatus::Active => {
                    counts.active = counts.active.saturating_add(1);
                }
                crate::waves::batch::model::FanoutChildStatus::Success => {
                    counts.success = counts.success.saturating_add(1);
                }
                crate::waves::batch::model::FanoutChildStatus::Failure => {
                    counts.failure = counts.failure.saturating_add(1);
                }
                crate::waves::batch::model::FanoutChildStatus::Unknown => {
                    counts.unknown = counts.unknown.saturating_add(1);
                }
                crate::waves::batch::model::FanoutChildStatus::Skipped => {
                    counts.skipped = counts.skipped.saturating_add(1);
                }
            }
        }
        counts
    }

    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.validate_header()?;
        let mut seen_projects = alloc::collections::BTreeSet::new();
        for (idx, child) in self.children.iter().enumerate() {
            child.validate(self.mode, idx)?;
            if !seen_projects.insert(child.project_id.as_str()) {
                return Err(crate::refusal(
                    "fanout_duplicate_target",
                    "children.project_id",
                    "fan-out children must name distinct project_ids",
                ));
            }
        }
        if self.active_count() > u32::from(self.max_concurrency) {
            return Err(crate::refusal(
                "fanout_concurrency_exceeded",
                "children",
                "active fan-out children exceed max_concurrency",
            ));
        }
        if let Some(reason) = &self.stop_reason
            && (reason.is_empty()
                || reason.len() > crate::waves::batch::model::MAX_FANOUT_REASON_BYTES
                || reason.chars().any(char::is_control))
        {
            return Err(crate::refusal(
                "fanout_stop_reason",
                "stop_reason",
                "fan-out stop_reason is empty, oversized, or contains control characters",
            ));
        }
        Ok(())
    }

    fn validate_header(&self) -> crate::types::CoreResult<()> {
        if self.schema != crate::waves::batch::model::FANOUT_RUN_SCHEMA {
            return Err(crate::refusal(
                "fanout_schema",
                "schema",
                "fan-out schema is unsupported",
            ));
        }
        if self.id.is_empty() || self.runbook_id.is_empty() || self.principal_id.is_empty() {
            return Err(crate::refusal(
                "fanout_identity",
                "id",
                "fan-out identity fields must be non-empty",
            ));
        }
        if self.max_concurrency == 0
            || self.max_concurrency > crate::waves::batch::model::MAX_FANOUT_CONCURRENCY
        {
            return Err(crate::refusal(
                "fanout_concurrency_invalid",
                "max_concurrency",
                "fan-out max_concurrency is outside allowed bounds",
            ));
        }
        self.budget.validate()?;
        if self.children.is_empty()
            || self.children.len() > crate::waves::batch::model::MAX_FANOUT_TARGETS
        {
            return Err(crate::refusal(
                "fanout_targets_bound",
                "children",
                "fan-out child count is outside allowed bounds",
            ));
        }
        if self.target_selectors.is_empty()
            || self.target_selectors.len() > crate::waves::batch::model::MAX_FANOUT_TARGETS
        {
            return Err(crate::refusal(
                "fanout_targets_bound",
                "target_selectors",
                "fan-out target selectors are outside allowed bounds",
            ));
        }
        Ok(())
    }

    pub fn recompute_phase(&mut self, now_ms: u64) {
        let has_pending = self.pending_count() > 0;
        let has_active = self.active_count() > 0;
        self.phase = if !has_pending && !has_active {
            if self.completed_at_ms.is_none() {
                self.completed_at_ms = Some(now_ms);
            }
            if self.admission == crate::waves::batch::model::FanoutAdmissionState::Cancelled {
                crate::waves::batch::model::FanoutPhase::Cancelled
            } else {
                crate::waves::batch::model::FanoutPhase::Completed
            }
        } else {
            self.completed_at_ms = None;
            match self.admission {
                crate::waves::batch::model::FanoutAdmissionState::Open
                | crate::waves::batch::model::FanoutAdmissionState::Cancelled => {
                    crate::waves::batch::model::FanoutPhase::Active
                }
                crate::waves::batch::model::FanoutAdmissionState::Paused => {
                    crate::waves::batch::model::FanoutPhase::Paused
                }
            }
        };
    }
}

fn is_hex40(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
