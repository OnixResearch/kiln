fn classify_outcome(
    outcome: kiln_provider_api::NotificationOutcome,
) -> (&'static str, Option<&'static str>) {
    match outcome {
        kiln_provider_api::NotificationOutcome::Accepted => ("delivered", None),
        kiln_provider_api::NotificationOutcome::Unknown => {
            ("ambiguous", Some("notification_acceptance_unknown"))
        }
        kiln_provider_api::NotificationOutcome::Rejected => {
            ("rejected", Some("notification_receiver_rejected"))
        }
        kiln_provider_api::NotificationOutcome::RateLimited => {
            ("rejected", Some("notification_rate_limited"))
        }
        kiln_provider_api::NotificationOutcome::TimedOut => {
            ("rejected", Some("notification_timeout_before_send"))
        }
        kiln_provider_api::NotificationOutcome::ProviderError => {
            ("rejected", Some("notification_provider_error"))
        }
    }
}

pub(super) fn send_webhook(
    registration: crate::automation::NotificationProfile,
    request: &kiln_provider_api::NotificationRequest,
) -> Result<(&'static str, Option<u16>, Option<&'static str>), String> {
    let webhook = registration.webhook()?;
    let mut adapter = kiln_adapter_webhook::WebhookAdapter::new(
        webhook,
        crate::automation::HttpsRuntime {
            registration,
            addresses: Vec::new(),
            http_status: None,
        },
    );
    let result = kiln_provider_api::NotificationPort::deliver(&mut adapter, request);
    let (status, error_code) = match result {
        Ok(observation) => {
            if observation.effect_id != request.effect_id
                || observation.endpoint_profile != request.endpoint_profile
                || observation.body_identity != request.body_identity
            {
                return Err("notification observation identity differs from reservation".into());
            }
            classify_outcome(observation.outcome)
        }
        Err(_) => ("rejected", Some("notification_preflight_rejected")),
    };
    Ok((status, adapter.runtime().http_status, error_code))
}

fn load_auth(
    webhook: &kiln_adapter_webhook::WebhookProfile,
    runtime: &mut crate::automation::HttpsRuntime,
) -> Option<kiln_adapter_webhook::AuthMaterial> {
    match &webhook.auth {
        kiln_adapter_webhook::AuthPolicy::None => Some(kiln_adapter_webhook::AuthMaterial::None),
        kiln_adapter_webhook::AuthPolicy::Bearer { secret_reference } => {
            kiln_adapter_webhook::WebhookRuntime::load_secret(runtime, secret_reference)
                .ok()
                .map(kiln_adapter_webhook::AuthMaterial::Bearer)
        }
        kiln_adapter_webhook::AuthPolicy::Blake3Signature { .. } => None,
    }
}

fn classify_transport(
    result: kiln_adapter_webhook::TransportResult,
) -> (&'static str, Option<&'static str>) {
    match result {
        kiln_adapter_webhook::TransportResult::Response { status, .. }
            if (200..=299).contains(&status) =>
        {
            ("delivered", None)
        }
        kiln_adapter_webhook::TransportResult::Response { status: 429, .. } => {
            ("rejected", Some("notification_rate_limited"))
        }
        kiln_adapter_webhook::TransportResult::Response { .. }
        | kiln_adapter_webhook::TransportResult::Redirect { .. } => {
            ("rejected", Some("notification_receiver_rejected"))
        }
        kiln_adapter_webhook::TransportResult::TimedOut {
            progress: kiln_adapter_webhook::TransportProgress::BeforeConnect,
        } => ("rejected", Some("notification_timeout_before_send")),
        kiln_adapter_webhook::TransportResult::Disconnected {
            progress: kiln_adapter_webhook::TransportProgress::BeforeConnect,
        }
        | kiln_adapter_webhook::TransportResult::ProviderError {
            progress: kiln_adapter_webhook::TransportProgress::BeforeConnect,
        } => ("rejected", Some("notification_provider_error")),
        kiln_adapter_webhook::TransportResult::TimedOut { .. }
        | kiln_adapter_webhook::TransportResult::Disconnected { .. }
        | kiln_adapter_webhook::TransportResult::ProviderError { .. } => {
            ("ambiguous", Some("notification_acceptance_unknown"))
        }
    }
}

pub(super) fn send_summary(
    registration: crate::automation::NotificationProfile,
    request: &kiln_provider_api::NotificationRequest,
) -> Result<(&'static str, Option<u16>, Option<&'static str>), String> {
    let webhook = registration.webhook()?;
    if kiln_adapter_webhook::admit_profile(&webhook).is_err()
        || request.endpoint_profile != webhook.profile_id
        || request.body.len() > webhook.max_request_bytes
    {
        return Ok(("rejected", None, Some("notification_preflight_rejected")));
    }
    let mut runtime = crate::automation::HttpsRuntime {
        registration,
        addresses: Vec::new(),
        http_status: None,
    };
    let Ok(addresses) = kiln_adapter_webhook::WebhookRuntime::resolve(
        &mut runtime,
        &webhook.host,
        webhook.port,
        webhook.max_resolver_candidates,
    ) else {
        return Ok(("rejected", None, Some("notification_preflight_rejected")));
    };
    if kiln_adapter_webhook::admit_addresses(&webhook, &addresses).is_err() {
        return Ok(("rejected", None, Some("notification_preflight_rejected")));
    }
    let Some(auth) = load_auth(&webhook, &mut runtime) else {
        return Ok(("rejected", None, Some("notification_preflight_rejected")));
    };
    let result = kiln_adapter_webhook::WebhookRuntime::send(&mut runtime, &webhook, request, &auth);
    if let kiln_adapter_webhook::AuthMaterial::Bearer(mut bytes) = auth {
        bytes.fill(0);
    }
    let (status, error_code) = classify_transport(result);
    Ok((status, runtime.http_status, error_code))
}
