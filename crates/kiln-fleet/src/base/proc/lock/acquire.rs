use std::io::Write as _;

pub(super) struct ClaimLease {
    pub(super) claim_id: String,
    pub(super) fence: u64,
    pub(super) expires_ms: u64,
    pub(super) clock_anchor: Option<(u64, u64)>,
}

pub(super) fn acquire_claim(
    client: &crate::client::ApiClient,
    spec: &super::HoldSpec,
    acquire_now: u64,
    lease_ms: u64,
) -> Result<ClaimLease, i32> {
    let acquire_body = serde_json::json!({
        "scope": spec.scope,
        "tool": spec.tool,
        "session": spec.session,
        "purpose": spec.purpose,
        "lease_minutes": spec.lease_minutes,
    });
    match client.request("POST", "/v1/claims", Some(&acquire_body)) {
        Ok((201, value))
            if value.get("outcome").and_then(serde_json::Value::as_str) == Some("granted") =>
        {
            parse_granted_claim(&value, acquire_now, lease_ms)
        }
        Ok((status, value)) => {
            write_stderr(&serde_json::json!({ "status": status, "response": value }));
            Err(super::EXIT_REFUSED)
        }
        Err(error) => {
            write_stderr(&serde_json::json!({ "error": error }));
            Err(super::EXIT_REFUSED)
        }
    }
}

fn parse_granted_claim(
    value: &serde_json::Value,
    acquire_now: u64,
    lease_ms: u64,
) -> Result<ClaimLease, i32> {
    let Some(claim_id) = value
        .pointer("/claim/identity")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
    else {
        write_stderr(&serde_json::json!({
            "error": "claim response missing claim.identity",
            "response": value,
        }));
        return Err(super::EXIT_REFUSED);
    };
    let Some(fence) = value
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
    else {
        write_stderr(&serde_json::json!({
            "error": "claim response missing claim.fence",
            "response": value,
        }));
        return Err(super::EXIT_REFUSED);
    };
    let local_deadline_ms = acquire_now.saturating_add(lease_ms);
    let server_granted_ms = value
        .pointer("/claim/granted_ms")
        .and_then(serde_json::Value::as_u64);
    let clock_anchor = server_granted_ms.map(|server_origin| (server_origin, acquire_now));
    let expires_ms = value
        .pointer("/claim/expires_ms")
        .and_then(serde_json::Value::as_u64)
        .map_or(local_deadline_ms, |server_expires| {
            let mapped_expires = match clock_anchor {
                Some((server_origin, local_origin)) => {
                    local_origin.saturating_add(server_expires.saturating_sub(server_origin))
                }
                None => server_expires,
            };
            mapped_expires.min(local_deadline_ms)
        });
    Ok(ClaimLease {
        claim_id,
        fence,
        expires_ms,
        clock_anchor,
    })
}

pub(super) fn write_stderr(value: &serde_json::Value) {
    let mut stderr = std::io::stderr().lock();
    if writeln!(stderr, "{value}").is_err() {
        // Stderr pipe closed.
    }
}
