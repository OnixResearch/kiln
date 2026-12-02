pub(super) struct PendingReservation {
    pub(super) record: crate::engine::model::SummaryDeliveryRecord,
    pub(super) registration: crate::automation::NotificationProfile,
    pub(super) request: kiln_provider_api::NotificationRequest,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FanoutClassification {
    pub(super) is_success: bool,
    pub(super) is_failure: bool,
    pub(super) is_unknown: bool,
    pub(super) request_outcome: kiln_core::domain::Outcome,
}

fn rejected_delivery_record(
    subject: &super::sweep::SubjectInfo<'_>,
    registration_id: &str,
    delivery_id: String,
    now_ms: u64,
) -> crate::engine::model::SummaryDeliveryRecord {
    crate::engine::model::SummaryDeliveryRecord {
        id: delivery_id,
        registration_id: registration_id.to_owned(),
        subject_kind: subject.kind.to_owned(),
        subject_id: subject.id.to_owned(),
        runbook_id: subject.runbook_id.to_owned(),
        reserved_at_ms: now_ms,
        completed_at_ms: Some(now_ms),
        status: "rejected".to_owned(),
        http_status: None,
        error_code: Some("notification_request_bound".to_owned()),
    }
}

pub(super) fn build_delivery(
    subject: &super::sweep::SubjectInfo<'_>,
    reg: &crate::runbooks::RunbookNotificationProfile,
    delivery_id: String,
    now_ms: u64,
) -> Result<Result<PendingReservation, crate::engine::model::SummaryDeliveryRecord>, String> {
    let automation_profile = reg.to_automation_profile();
    let webhook = automation_profile.webhook()?;
    let input = crate::rollups::SummaryNotificationInput {
        idempotency_key: &delivery_id,
        registration_id: &reg.id,
        subject_kind: subject.kind,
        subject_id: subject.id,
        runbook_id: subject.runbook_id,
        mode: subject.mode,
        phase: subject.phase,
        overall_outcome: subject.overall_outcome,
        targets: &subject.targets,
        max_request_bytes: reg.max_request_bytes,
    };
    let Ok(body) = crate::rollups::build_summary_notification_body(&input) else {
        return Ok(Err(rejected_delivery_record(
            subject,
            &reg.id,
            delivery_id,
            now_ms,
        )));
    };
    let body_identity = kiln_codec::identity_from_bytes(&body)
        .map_err(|_| "summary notification body identity failed".to_owned())?;
    let request = kiln_provider_api::NotificationRequest {
        effect_id: kiln_core::types::EffectId::new(delivery_id.clone())
            .map_err(|_| "summary notification effect identity invalid")?,
        run_id: kiln_core::types::RunId::new(subject.id)
            .map_err(|_| "summary notification subject identity invalid")?,
        outcome: subject.request_outcome,
        notification_policy: crate::automod::external("runbook-notification-policy", &reg.id)?,
        endpoint_profile: webhook.profile_id,
        body_identity,
        idempotency_key: crate::automod::external("idempotency", &delivery_id)?,
        body,
    };
    let record = crate::engine::model::SummaryDeliveryRecord {
        id: delivery_id,
        registration_id: reg.id.clone(),
        subject_kind: subject.kind.to_owned(),
        subject_id: subject.id.to_owned(),
        runbook_id: subject.runbook_id.to_owned(),
        reserved_at_ms: now_ms,
        completed_at_ms: None,
        status: "reserved".to_owned(),
        http_status: None,
        error_code: None,
    };
    Ok(Ok(PendingReservation {
        record,
        registration: automation_profile,
        request,
    }))
}

pub(super) fn classify_fanout_notification(
    counts: kiln_core::implementation::FanoutCounts,
    phase: kiln_core::implementation::FanoutPhase,
) -> FanoutClassification {
    let is_unknown = counts.unknown > 0;
    let is_failure = counts.failure > 0
        || counts.skipped > 0
        || phase == kiln_core::implementation::FanoutPhase::Cancelled;
    let is_success = !is_failure && !is_unknown && counts.pending == 0 && counts.active == 0;
    let request_outcome = if is_unknown {
        kiln_core::domain::Outcome::Unknown
    } else if is_failure {
        kiln_core::domain::Outcome::DomainFailure
    } else {
        kiln_core::domain::Outcome::Success
    };
    FanoutClassification {
        is_success,
        is_failure,
        is_unknown,
        request_outcome,
    }
}

impl crate::engine::Engine {
    pub(crate) fn recover_stale_summary_notifications(&mut self) -> Result<(), String> {
        let mut has_changed = false;
        for record in self
            .state
            .runbook_notifications
            .values_mut()
            .filter(|r| r.status == "reserved")
        {
            record.status = "ambiguous".to_owned();
            record.error_code = Some("restart_after_reservation".to_owned());
            has_changed = true;
        }
        if has_changed {
            self.persist()?;
        }
        Ok(())
    }

    pub(crate) fn record_summary_notification(
        &mut self,
        reservation: crate::engine::model::SummaryDeliveryRecord,
        completed_at_ms: u64,
        status: &'static str,
        http_status: Option<u16>,
        error_code: Option<&'static str>,
    ) -> Result<(), String> {
        if self.storage_failed {
            return Err("durable state unavailable".into());
        }
        if self.state.runbook_notifications.get(&reservation.id) != Some(&reservation)
            || reservation.status != "reserved"
        {
            return Err(
                "summary notification observation does not match exact retained reservation".into(),
            );
        }
        let record = self
            .state
            .runbook_notifications
            .get_mut(&reservation.id)
            .ok_or("summary delivery reservation missing")?;
        record.http_status = http_status;
        record.completed_at_ms = Some(completed_at_ms);
        record.status = status.into();
        record.error_code = error_code.map(str::to_string);
        self.persist()
    }
}

#[cfg(test)]
mod tests {
    fn sample_counts(
        success: usize,
        failure: usize,
        unknown: usize,
        skipped: usize,
    ) -> kiln_core::implementation::FanoutCounts {
        kiln_core::implementation::FanoutCounts {
            total: success + failure + unknown + skipped,
            pending: 0,
            active: 0,
            success,
            failure,
            unknown,
            skipped,
        }
    }

    fn assert_case(
        counts: kiln_core::implementation::FanoutCounts,
        phase: kiln_core::implementation::FanoutPhase,
        expected: (bool, bool, bool, kiln_core::domain::Outcome),
    ) {
        let actual = super::classify_fanout_notification(counts, phase);
        assert_eq!(actual.is_success, expected.0);
        assert_eq!(actual.is_failure, expected.1);
        assert_eq!(actual.is_unknown, expected.2);
        assert_eq!(actual.request_outcome, expected.3);
    }

    #[test]
    fn fanout_notification_classification_handles_skipped_and_preserves_unknown() {
        let completed = kiln_core::implementation::FanoutPhase::Completed;
        let cancelled = kiln_core::implementation::FanoutPhase::Cancelled;
        assert_case(
            sample_counts(2, 0, 0, 0),
            completed,
            (true, false, false, kiln_core::domain::Outcome::Success),
        );
        // Completed fan-out with skipped child (e.g., budget exhausted or claim conflict)
        assert_case(
            sample_counts(1, 0, 0, 1),
            completed,
            (
                false,
                true,
                false,
                kiln_core::domain::Outcome::DomainFailure,
            ),
        );
        // Pure Unknown fan-out must NOT be coerced to failure
        assert_case(
            sample_counts(1, 0, 1, 0),
            completed,
            (false, false, true, kiln_core::domain::Outcome::Unknown),
        );
        // Mixed Unknown + Skipped triggers both unknown and failure, preserving Outcome::Unknown
        assert_case(
            sample_counts(0, 0, 1, 1),
            completed,
            (false, true, true, kiln_core::domain::Outcome::Unknown),
        );
        // Cancelled fan-out
        assert_case(
            sample_counts(1, 0, 0, 1),
            cancelled,
            (
                false,
                true,
                false,
                kiln_core::domain::Outcome::DomainFailure,
            ),
        );
    }
}
