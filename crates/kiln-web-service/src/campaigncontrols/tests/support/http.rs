pub(super) fn call(
    controls: &super::super::super::Controls,
    method: &str,
    target: &str,
    body: &serde_json::Value,
    caller: (&str, crate::engine::Role),
) -> Result<(u16, serde_json::Value, Option<&'static str>), serde_json::Error> {
    let bytes = if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    let result = controls.response(&super::super::super::ControlRequest {
        method,
        target,
        body: &bytes,
        principal: caller.0,
        role: caller.1,
        now_ms: super::NOW_MS,
    });
    let value = serde_json::from_slice(&result.response.body)?;
    Ok((result.response.status, value, result.denial))
}

pub(super) fn code(value: &serde_json::Value) -> Option<&str> {
    super::at(value, "/code").as_str()
}

pub(super) fn inbox_as(
    controls: &super::super::super::Controls,
    principal: &str,
    role: crate::engine::Role,
) -> Result<(u16, serde_json::Value), serde_json::Error> {
    let (status, body, _) = call(
        controls,
        "GET",
        &format!(
            "{}?campaign={}",
            super::super::super::INBOX_ROUTE,
            super::CAMPAIGN
        ),
        &serde_json::Value::Null,
        (principal, role),
    )?;
    Ok((status, body))
}

pub(super) fn post(
    controls: &super::super::super::Controls,
    body: &serde_json::Value,
    principal: &str,
) -> Result<(u16, serde_json::Value, Option<&'static str>), serde_json::Error> {
    call(
        controls,
        "POST",
        super::super::super::COMMANDS_ROUTE,
        body,
        (principal, crate::engine::Role::Operator),
    )
}

pub(super) fn admission_command(
    command: &str,
    request_id: &str,
    expected_version: u64,
) -> serde_json::Value {
    serde_json::json!({
        "command": command,
        "request_id": request_id,
        "campaign_id": super::CAMPAIGN,
        "expected_version": expected_version,
    })
}

pub(super) fn answer(
    request_id: &str,
    expected_version: u64,
    decision: char,
) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "command": "resolve_decision",
        "request_id": request_id,
        "campaign_id": super::CAMPAIGN,
        "expected_version": expected_version,
        "decision_identity": super::id(decision)?,
        "work_identity": super::id('a')?,
        "policy_identity": super::id('a')?,
        "candidate_identity": super::id('c')?,
        "answer": "approve",
    }))
}

pub(super) fn decision_entry(
    inbox: &serde_json::Value,
    identity: char,
) -> Result<&serde_json::Value, String> {
    let expected = serde_json::json!(super::id(identity)?);
    super::at(inbox, "/decisions")
        .as_array()
        .and_then(|decisions| {
            decisions
                .iter()
                .find(|entry| super::at(entry, "/identity") == &expected)
        })
        .ok_or_else(|| format!("decision {identity} listed"))
}
