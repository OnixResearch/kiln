#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Mutation {
    request_id: String,
    kind: String,
    id: String,
    #[serde(rename = "enabled")]
    is_enabled: bool,
    #[serde(rename = "push")]
    has_push: Option<bool>,
    #[serde(rename = "pull_request")]
    has_pull_request: Option<bool>,
    interval_ms: Option<u64>,
    next_due_ms: Option<u64>,
    #[serde(rename = "on_success")]
    should_notify_success: Option<bool>,
    #[serde(rename = "on_failure")]
    should_notify_failure: Option<bool>,
}

fn validate_schedule_mutation(
    registration: &crate::automation::ScheduleProfile,
    previous: &crate::automation::RegistrationState,
    updated: &mut crate::automation::RegistrationState,
    request: &Mutation,
) -> Result<bool, String> {
    let now = crate::engine::host_time_ms()?;
    if let Some(cron) = crate::automod::filters::cron(registration)? {
        // Operators only enable or disable a reviewed calendar;
        // enabling resumes at the next occurrence, never a missed one.
        if updated.enabled && !previous.enabled {
            updated.next_due_ms = cron.next_after(now);
        }
        return Ok(request.has_push.is_none()
            && request.has_pull_request.is_none()
            && request.should_notify_success.is_none()
            && request.should_notify_failure.is_none()
            && request.interval_ms.is_none()
            && request.next_due_ms.is_none()
            && (!updated.enabled || updated.next_due_ms.is_some()));
    }
    updated.interval_ms = request.interval_ms.or(updated.interval_ms);
    updated.next_due_ms = request.next_due_ms.or(updated.next_due_ms);
    Ok(request.has_push.is_none()
        && request.has_pull_request.is_none()
        && request.should_notify_success.is_none()
        && request.should_notify_failure.is_none()
        && updated.interval_ms.is_some_and(|v| {
            (registration.min_interval_ms..=registration.max_interval_ms).contains(&v)
        })
        && (!updated.enabled || updated.next_due_ms.is_some())
        && request
            .next_due_ms
            .is_none_or(|v| v >= now && v <= now.saturating_add(31_536_000_000)))
}

fn apply_trigger_mutation(
    registration: &crate::automation::TriggerProfile,
    updated: &mut crate::automation::RegistrationState,
    request: &Mutation,
) -> bool {
    updated.push = request.has_push.unwrap_or(updated.push);
    updated.pull_request = request.has_pull_request.unwrap_or(updated.pull_request);
    request.interval_ms.is_none()
        && request.next_due_ms.is_none()
        && request.should_notify_success.is_none()
        && request.should_notify_failure.is_none()
        && (!updated.push || registration.push)
        && (!updated.pull_request || registration.pull_request)
}

impl crate::engine::Engine {
    fn apply_mutation(
        &self,
        profile: &crate::automation::AutomationProfile,
        previous: &crate::automation::RegistrationState,
        request: &Mutation,
    ) -> Result<Result<crate::automation::RegistrationState, crate::engine::ApiResponse>, String>
    {
        let mut updated = previous.clone();
        updated.enabled = request.is_enabled;
        let is_valid = match request.kind.as_str() {
            "trigger" => {
                let Some(registration) = profile.triggers.iter().find(|p| p.id == request.id)
                else {
                    return crate::engine::api::error(404, "automation_registration_missing")
                        .map(Err);
                };
                apply_trigger_mutation(registration, &mut updated, request)
            }
            "schedule" => {
                let Some(registration) = profile.schedules.iter().find(|p| p.id == request.id)
                else {
                    return crate::engine::api::error(404, "automation_registration_missing")
                        .map(Err);
                };
                validate_schedule_mutation(registration, previous, &mut updated, request)?
            }
            "notification" => {
                let Some(registration) = profile.notifications.iter().find(|p| p.id == request.id)
                else {
                    return crate::engine::api::error(404, "automation_registration_missing")
                        .map(Err);
                };
                updated.on_success = request.should_notify_success.unwrap_or(updated.on_success);
                updated.on_failure = request.should_notify_failure.unwrap_or(updated.on_failure);
                if !previous.enabled && updated.enabled {
                    updated.notification_after_ordinal = self
                        .state
                        .runs
                        .values()
                        .fold(0_u64, |acc, r| acc.max(r.ordinal));
                }
                request.has_push.is_none()
                    && request.has_pull_request.is_none()
                    && request.interval_ms.is_none()
                    && request.next_due_ms.is_none()
                    && (!updated.on_success || registration.on_success)
                    && (!updated.on_failure || registration.on_failure)
            }
            _ => false,
        };
        if !is_valid {
            return crate::engine::api::error(400, "automation_options_not_admitted").map(Err);
        }
        Ok(Ok(updated))
    }

    pub(crate) fn automation_route(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> Result<crate::engine::ApiResponse, String> {
        if target != "/api/automation" {
            return crate::engine::api::error(404, "route_missing");
        }
        if method == "GET" {
            return crate::engine::api::json_response(200, self.automation_view()?);
        }
        if method != "POST" {
            return crate::engine::api::error(404, "route_missing");
        }
        if role != crate::engine::Role::Operator {
            return crate::engine::api::error(403, "automation_forbidden");
        }
        let Some(profile) = self.automation_profile.clone() else {
            return crate::engine::api::error(409, "automation_unconfigured");
        };
        let request: Mutation = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return crate::engine::api::error(400, "automation_invalid"),
        };
        if !crate::profile::identifier(&request.request_id)
            || !crate::profile::identifier(&request.id)
        {
            return crate::engine::api::error(400, "automation_identity_invalid");
        }
        let fingerprint = super::digest(&request)?;
        if let Some(previous) = self.state.automation.requests.get(&request.request_id) {
            return if previous == &fingerprint {
                crate::engine::api::json_response(200, self.automation_view()?)
            } else {
                crate::engine::api::error(409, "automation_request_conflict")
            };
        }
        if self.state.automation.requests.len() >= profile.max_records {
            return crate::engine::api::error(409, "automation_retention");
        }
        let registration_key = super::key(&request.kind, &request.id);
        let Some(previous) = self.state.automation.settings.get(&registration_key) else {
            return crate::engine::api::error(404, "automation_registration_missing");
        };
        let updated = match self.apply_mutation(&profile, previous, &request)? {
            Ok(updated) => updated,
            Err(response) => return Ok(response),
        };
        self.state
            .automation
            .settings
            .insert(registration_key, updated);
        self.state
            .automation
            .requests
            .insert(request.request_id, fingerprint);
        self.persist()?;
        crate::engine::api::json_response(200, self.automation_view()?)
    }
}
