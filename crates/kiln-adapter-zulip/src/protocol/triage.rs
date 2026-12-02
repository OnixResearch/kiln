//! Pure HTTP response classification, retry backoff decisions, and PortFailure mapping.

/// Compute the pure retry decision for `error` on zero-based `attempt`.
#[must_use]
pub fn classify_retry(
    error: &super::wire::ZulipError,
    attempt: u32,
    policy: &crate::settings::RetryPolicyConfig,
) -> super::wire::RetryDecision {
    match error {
        super::wire::ZulipError::BadEventQueueId { .. } => {
            super::wire::RetryDecision::ReregisterQueue
        }
        super::wire::ZulipError::RateLimited { retry_after_ms, .. } => {
            if attempt >= policy.max_retries {
                return super::wire::RetryDecision::GiveUp;
            }
            let delay_ms = if policy.respect_retry_after && *retry_after_ms > 0 {
                (*retry_after_ms).min(policy.max_backoff_ms)
            } else {
                exponential_backoff_ms(attempt, policy)
            };
            super::wire::RetryDecision::RetryAfter { delay_ms }
        }
        super::wire::ZulipError::TransientServer { .. }
        | super::wire::ZulipError::Transport { .. } => {
            if attempt >= policy.max_retries {
                return super::wire::RetryDecision::GiveUp;
            }
            super::wire::RetryDecision::RetryAfter {
                delay_ms: exponential_backoff_ms(attempt, policy),
            }
        }
        super::wire::ZulipError::AuthDenied { .. }
        | super::wire::ZulipError::ClientRejected { .. }
        | super::wire::ZulipError::MalformedResponse { .. }
        | super::wire::ZulipError::PayloadTooLarge { .. }
        | super::wire::ZulipError::ResponseTooLarge { .. }
        | super::wire::ZulipError::InvalidInput { .. }
        | super::wire::ZulipError::SecretLoad { .. } => super::wire::RetryDecision::GiveUp,
    }
}

fn exponential_backoff_ms(attempt: u32, policy: &crate::settings::RetryPolicyConfig) -> u64 {
    let shift = attempt.min(16);
    if let Some(multiplier) = 1_u64.checked_shl(shift) {
        policy
            .base_backoff_ms
            .saturating_mul(multiplier)
            .min(policy.max_backoff_ms)
    } else {
        policy.max_backoff_ms
    }
}

/// Classify a raw Zulip HTTP status, optional `Retry-After` header, and body bytes.
///
/// On success, returns the decoded JSON [`serde_json::Value`] after verifying Zulip's
/// `"result": "success"` envelope.
///
/// # Errors
/// Returns a structured [`super::ZulipError`] for auth failures, rate limits,
/// `BAD_EVENT_QUEUE_ID`, 4xx rejections, 5xx errors, or malformed JSON.
pub fn classify_http_response(
    status: u16,
    retry_after_header: Option<&str>,
    body: &[u8],
) -> Result<serde_json::Value, super::wire::ZulipError> {
    let parsed_json: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    let zulip_code = parsed_json
        .as_ref()
        .and_then(|v| v.get("code"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let zulip_msg = parsed_json
        .as_ref()
        .and_then(|v| v.get("msg"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());

    if let Some(err) = classify_non_success_status(
        status,
        retry_after_header,
        parsed_json.as_ref(),
        zulip_code.clone(),
        zulip_msg.clone(),
    ) {
        return Err(err);
    }

    let value = parsed_json.ok_or_else(|| super::wire::ZulipError::MalformedResponse {
        detail: "response body is not valid JSON".to_owned(),
    })?;
    let Some(result_field) = value.get("result").and_then(serde_json::Value::as_str) else {
        return Err(super::wire::ZulipError::MalformedResponse {
            detail: "missing or unexpected `result` field in Zulip envelope".to_owned(),
        });
    };
    match result_field {
        "success" => Ok(value),
        "error" => Err(super::wire::ZulipError::ClientRejected {
            status,
            code: zulip_code,
            detail: zulip_msg,
        }),
        _ => Err(super::wire::ZulipError::MalformedResponse {
            detail: "missing or unexpected `result` field in Zulip envelope".to_owned(),
        }),
    }
}

fn classify_non_success_status(
    status: u16,
    retry_after_header: Option<&str>,
    parsed_json: Option<&serde_json::Value>,
    zulip_code: Option<String>,
    zulip_msg: String,
) -> Option<super::wire::ZulipError> {
    if status == 401 || status == 403 {
        return Some(super::wire::ZulipError::AuthDenied {
            status,
            detail: zulip_msg,
        });
    }
    if status == 429 || zulip_code.as_deref() == Some(super::wire::ZULIP_CODE_RATE_LIMIT_HIT) {
        let retry_after_ms = extract_retry_after_ms(retry_after_header, parsed_json);
        return Some(super::wire::ZulipError::RateLimited {
            retry_after_ms,
            detail: zulip_msg,
        });
    }
    if zulip_code.as_deref() == Some(super::wire::ZULIP_CODE_BAD_EVENT_QUEUE_ID) {
        let queue_id = parsed_json
            .and_then(|v| v.get("queue_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        return Some(super::wire::ZulipError::BadEventQueueId {
            queue_id,
            detail: zulip_msg,
        });
    }
    if (500..=599).contains(&status) {
        return Some(super::wire::ZulipError::TransientServer {
            status,
            detail: zulip_msg,
        });
    }
    if !(200..=299).contains(&status) {
        return Some(super::wire::ZulipError::ClientRejected {
            status,
            code: zulip_code,
            detail: zulip_msg,
        });
    }
    None
}

fn extract_retry_after_ms(header: Option<&str>, json_body: Option<&serde_json::Value>) -> u64 {
    if let Some(body) = json_body
        && let Some(raw) = body.get("retry-after")
    {
        if let Some(secs) = raw.as_f64()
            && secs.is_finite()
            && secs >= 0.0
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ms = (secs * 1_000.0).ceil() as u64;
            return ms.max(1);
        }
        if let Some(secs) = raw.as_u64() {
            return secs.saturating_mul(1_000).max(1);
        }
    }
    if let Some(header_val) = header
        && let Ok(secs) = header_val.trim().parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = (secs * 1_000.0).ceil() as u64;
        return ms.max(1);
    }
    1_000
}

/// Map a [`super::ZulipError`] into a provider-neutral [`kiln_provider_api::PortFailure`].
#[must_use]
pub fn zulip_error_to_port_failure(
    error: super::wire::ZulipError,
) -> kiln_provider_api::PortFailure {
    match error {
        super::wire::ZulipError::PayloadTooLarge { field, actual, max } => {
            kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                "payload_too_large",
                field,
                &format!("payload ({actual} bytes) exceeds limit ({max} bytes)"),
            ))
        }
        super::wire::ZulipError::InvalidInput { field, detail } => {
            kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
                "invalid_input",
                field,
                &detail,
            ))
        }
        super::wire::ZulipError::RateLimited {
            retry_after_ms,
            detail,
        } => retryable_failure(
            "zulip_rate_limited".to_owned(),
            format!("retry after {retry_after_ms}ms: {detail}"),
        ),
        super::wire::ZulipError::TransientServer { status, detail } => {
            retryable_failure(format!("zulip_http_{status}"), detail)
        }
        super::wire::ZulipError::Transport { detail } => {
            retryable_failure("zulip_transport".to_owned(), detail)
        }
        super::wire::ZulipError::BadEventQueueId { detail, .. } => retryable_failure(
            super::wire::ZULIP_CODE_BAD_EVENT_QUEUE_ID.to_owned(),
            detail,
        ),
        super::wire::ZulipError::AuthDenied { status, detail } => {
            infra_failure(format!("zulip_auth_{status}"), detail)
        }
        super::wire::ZulipError::ClientRejected {
            status,
            code,
            detail,
        } => infra_failure(
            code.unwrap_or_else(|| format!("zulip_http_{status}")),
            detail,
        ),
        super::wire::ZulipError::MalformedResponse { detail } => {
            infra_failure("zulip_malformed_response".to_owned(), detail)
        }
        super::wire::ZulipError::ResponseTooLarge { max } => infra_failure(
            "zulip_response_too_large".to_owned(),
            format!("response exceeded {max} bytes"),
        ),
        super::wire::ZulipError::SecretLoad { detail } => {
            infra_failure("zulip_secret_load".to_owned(), detail)
        }
    }
}

fn retryable_failure(code: String, message: String) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Retryable(kiln_provider_api::InfrastructureFailure {
        code,
        message,
    })
}

fn infra_failure(code: String, message: String) -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code,
        message,
    })
}
