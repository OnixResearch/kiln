const MAX_POLL_BATCH: usize = 16;

enum SubjectCandidate<'a> {
    Fanout(&'a kiln_core::implementation::FanOutRun),
    Dispatch(&'a crate::engine::model::RunRecord),
}

pub(super) struct SubjectInfo<'a> {
    pub(super) kind: &'static str,
    pub(super) id: &'a str,
    pub(super) runbook_id: &'a str,
    pub(super) mode: crate::runbooks::RunbookMode,
    pub(super) phase: &'a str,
    pub(super) overall_outcome: Option<kiln_core::domain::Outcome>,
    pub(super) targets: Vec<crate::rollups::RollupTargetView>,
    pub(super) is_success: bool,
    pub(super) is_failure: bool,
    pub(super) is_unknown: bool,
    pub(super) request_outcome: kiln_core::domain::Outcome,
}

struct PlanState {
    planned: Vec<super::alerts::PendingReservation>,
    rejected: Vec<crate::engine::model::SummaryDeliveryRecord>,
    max_records: usize,
    now_ms: u64,
}

impl crate::engine::Engine {
    pub(crate) fn tick_runbook_summary_notifications(
        &mut self,
    ) -> Result<Vec<crate::engine::NotificationWork>, String> {
        if self.storage_failed {
            return Err("durable state unavailable".into());
        }
        let Some(registry) = self.current_runbooks()? else {
            return Ok(Vec::new());
        };
        if registry.notifications.is_empty() {
            return Ok(Vec::new());
        }
        let mut plan = PlanState {
            planned: Vec::with_capacity(MAX_POLL_BATCH),
            rejected: Vec::new(),
            max_records: self.profile.bounds.max_requests.saturating_mul(4).max(256),
            now_ms: crate::engine::host_time_ms()?,
        };
        let subjects = self.collect_subjects();
        for (_, kind, id, candidate) in subjects {
            if self.is_plan_full(&plan) {
                break;
            }
            let Some(subject) = self.build_subject_info(kind, id, candidate)? else {
                continue;
            };
            self.plan_subject_deliveries(&subject, &registry.notifications, &mut plan)?;
        }
        if plan.planned.is_empty() && plan.rejected.is_empty() {
            return Ok(Vec::new());
        }
        self.commit_deliveries(plan)
    }

    fn is_plan_full(&self, plan: &PlanState) -> bool {
        plan.planned.len() >= MAX_POLL_BATCH
            || self
                .state
                .runbook_notifications
                .len()
                .saturating_add(plan.planned.len())
                .saturating_add(plan.rejected.len())
                >= plan.max_records
    }

    fn collect_subjects(&self) -> Vec<(u64, &'static str, &str, SubjectCandidate<'_>)> {
        let cap = self
            .state
            .fanouts
            .len()
            .saturating_add(self.state.runs.len());
        let mut subjects = Vec::with_capacity(cap);
        for fanout in self.state.fanouts.values() {
            if matches!(
                fanout.phase,
                kiln_core::implementation::FanoutPhase::Completed
                    | kiln_core::implementation::FanoutPhase::Cancelled
            ) {
                subjects.push((
                    fanout.ordinal,
                    "fanout",
                    fanout.id.as_str(),
                    SubjectCandidate::Fanout(fanout),
                ));
            }
        }
        for run in self.state.runs.values() {
            if run.runbook.is_some()
                && run.fanout_run_id.is_none()
                && (run.outcome().is_terminal()
                    || run.outcome() == kiln_core::domain::Outcome::Unknown)
            {
                subjects.push((
                    run.ordinal,
                    "dispatch",
                    run.id.as_str(),
                    SubjectCandidate::Dispatch(run),
                ));
            }
        }
        subjects.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.2.cmp(b.2)));
        subjects
    }

    fn build_subject_info<'a>(
        &self,
        kind: &'static str,
        id: &'a str,
        candidate: SubjectCandidate<'a>,
    ) -> Result<Option<SubjectInfo<'a>>, String> {
        match candidate {
            SubjectCandidate::Fanout(fanout) => {
                let cls =
                    super::alerts::classify_fanout_notification(fanout.counts(), fanout.phase);
                let (mode, phase) = super::detail::fanout_mode_and_phase(fanout);
                let targets = crate::rollups::build_fanout_target_views(
                    fanout,
                    &self.state.runs,
                    &crate::rollups::ImplementationWorkIndex::Unconfigured,
                );
                Ok(Some(SubjectInfo {
                    kind,
                    id,
                    runbook_id: fanout.runbook_id.as_str(),
                    mode,
                    phase,
                    overall_outcome: None,
                    targets,
                    is_success: cls.is_success,
                    is_failure: cls.is_failure,
                    is_unknown: cls.is_unknown,
                    request_outcome: cls.request_outcome,
                }))
            }
            SubjectCandidate::Dispatch(run) => {
                let Some(rb) = &run.runbook else {
                    return Ok(None);
                };
                let outcome = run.outcome();
                let is_success = outcome == kiln_core::domain::Outcome::Success;
                let is_unknown = outcome == kiln_core::domain::Outcome::Unknown;
                let is_failure = outcome.is_terminal() && !is_success;
                let target = crate::rollups::build_dispatch_target_view(
                    run,
                    &self.state.runs,
                    &crate::rollups::ImplementationWorkIndex::Unconfigured,
                )?;
                Ok(Some(SubjectInfo {
                    kind,
                    id,
                    runbook_id: rb.runbook_id.as_str(),
                    mode: rb.mode,
                    phase: run.phase.as_str(),
                    overall_outcome: Some(outcome),
                    targets: vec![target],
                    is_success,
                    is_failure,
                    is_unknown,
                    request_outcome: outcome,
                }))
            }
        }
    }

    fn plan_subject_deliveries(
        &self,
        subject: &SubjectInfo<'_>,
        registrations: &[crate::runbooks::RunbookNotificationProfile],
        plan: &mut PlanState,
    ) -> Result<(), String> {
        for reg in registrations {
            if self.is_plan_full(plan) {
                break;
            }
            if !reg.enabled || !reg.applies_to(subject.runbook_id) {
                continue;
            }
            let is_matched = (subject.is_success && reg.on_success)
                || (subject.is_failure && reg.on_failure)
                || (subject.is_unknown && reg.on_unknown);
            if !is_matched {
                continue;
            }
            let delivery_id = crate::engine::identity(&(
                "kiln.runbook-summary-notification.v1",
                &reg.id,
                subject.kind,
                subject.id,
            ))?
            .as_str()
            .to_owned();
            if self.state.runbook_notifications.contains_key(&delivery_id)
                || plan.planned.iter().any(|p| p.record.id == delivery_id)
                || plan.rejected.iter().any(|r| r.id == delivery_id)
            {
                continue;
            }
            match super::alerts::build_delivery(subject, reg, delivery_id, plan.now_ms)? {
                Ok(pending) => plan.planned.push(pending),
                Err(rejected) => plan.rejected.push(rejected),
            }
        }
        Ok(())
    }

    fn commit_deliveries(
        &mut self,
        plan: PlanState,
    ) -> Result<Vec<crate::engine::NotificationWork>, String> {
        for rejected in plan.rejected {
            self.state
                .runbook_notifications
                .insert(rejected.id.clone(), rejected);
        }
        let mut works = Vec::with_capacity(plan.planned.len());
        for item in plan.planned {
            self.state
                .runbook_notifications
                .insert(item.record.id.clone(), item.record.clone());
            works.push(crate::engine::NotificationWork::from_runbook_summary(
                item.record,
                item.registration,
                item.request,
            ));
        }
        self.persist()?;
        Ok(works)
    }
}
