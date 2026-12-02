mod https;

/// A durable reservation, consumed exactly once outside the engine lock.
/// Dropping it leaves the reservation ambiguous on restart, never retryable.
#[derive(Debug)]
#[must_use]
pub struct NotificationWork {
    kind: NotificationWorkKind,
}

#[derive(Debug)]
enum NotificationWorkKind {
    Automation {
        reservation: crate::automation::DeliveryRecord,
        policy_identity: String,
        registration: crate::automation::NotificationProfile,
        request: kiln_provider_api::NotificationRequest,
    },
    RunbookSummary {
        reservation: crate::engine::model::SummaryDeliveryRecord,
        registration: crate::automation::NotificationProfile,
        request: kiln_provider_api::NotificationRequest,
    },
}

/// Opaque, exact-reservation observation produced only by consuming work.
#[derive(Debug)]
pub struct NotificationCompletion {
    kind: NotificationCompletionKind,
}

#[derive(Debug)]
enum NotificationCompletionKind {
    Automation {
        reservation: crate::automation::DeliveryRecord,
        policy_identity: String,
        completed_at_ms: u64,
        status: &'static str,
        http_status: Option<u16>,
        error_code: Option<&'static str>,
    },
    RunbookSummary {
        reservation: crate::engine::model::SummaryDeliveryRecord,
        completed_at_ms: u64,
        status: &'static str,
        http_status: Option<u16>,
        error_code: Option<&'static str>,
    },
}

impl NotificationWork {
    pub(crate) fn from_runbook_summary(
        reservation: crate::engine::model::SummaryDeliveryRecord,
        registration: crate::automation::NotificationProfile,
        request: kiln_provider_api::NotificationRequest,
    ) -> Self {
        Self {
            kind: NotificationWorkKind::RunbookSummary {
                reservation,
                registration,
                request,
            },
        }
    }

    pub(in crate::engine::runbooks::auto) fn from_automation(
        reservation: crate::automation::DeliveryRecord,
        policy_identity: String,
        registration: crate::automation::NotificationProfile,
        request: kiln_provider_api::NotificationRequest,
    ) -> Self {
        Self {
            kind: NotificationWorkKind::Automation {
                reservation,
                policy_identity,
                registration,
                request,
            },
        }
    }

    pub fn deliver(self) -> Result<NotificationCompletion, String> {
        match self.kind {
            NotificationWorkKind::Automation {
                reservation,
                policy_identity,
                registration,
                request,
            } => {
                let (status, http_status, error_code) =
                    https::send_webhook(registration, &request)?;
                Ok(NotificationCompletion {
                    kind: NotificationCompletionKind::Automation {
                        reservation,
                        policy_identity,
                        completed_at_ms: crate::engine::host_time_ms()?,
                        status,
                        http_status,
                        error_code,
                    },
                })
            }
            NotificationWorkKind::RunbookSummary {
                reservation,
                registration,
                request,
            } => {
                let (status, http_status, error_code) =
                    https::send_summary(registration, &request)?;
                Ok(NotificationCompletion {
                    kind: NotificationCompletionKind::RunbookSummary {
                        reservation,
                        completed_at_ms: crate::engine::host_time_ms()?,
                        status,
                        http_status,
                        error_code,
                    },
                })
            }
        }
    }
}

impl crate::engine::Engine {
    pub fn record_notification(
        &mut self,
        completion: NotificationCompletion,
    ) -> Result<(), String> {
        match completion.kind {
            NotificationCompletionKind::Automation {
                reservation,
                policy_identity,
                completed_at_ms,
                status,
                http_status,
                error_code,
            } => {
                if self.storage_failed {
                    return Err("durable state unavailable".into());
                }
                if self.state.automation.policy_identity.as_ref() != Some(&policy_identity)
                    || self.state.automation.deliveries.get(&reservation.id) != Some(&reservation)
                    || reservation.status != "reserved"
                {
                    return Err(
                        "notification observation does not match exact retained reservation".into(),
                    );
                }
                let record = self
                    .state
                    .automation
                    .deliveries
                    .get_mut(&reservation.id)
                    .ok_or("delivery reservation missing")?;
                record.http_status = http_status;
                record.completed_at_ms = Some(completed_at_ms);
                record.status = status.into();
                record.error_code = error_code.map(str::to_string);
                self.state
                    .automation
                    .settings
                    .get_mut(&super::key("notification", &record.registration_id))
                    .ok_or("notification state missing")?
                    .last_status = Some(record.status.clone());
                self.persist()
            }
            NotificationCompletionKind::RunbookSummary {
                reservation,
                completed_at_ms,
                status,
                http_status,
                error_code,
            } => self.record_summary_notification(
                reservation,
                completed_at_ms,
                status,
                http_status,
                error_code,
            ),
        }
    }
}
