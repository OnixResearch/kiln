//! Direct REST command handlers for claims, machine controls, and attempts.

pub(super) fn handle_claims(command: &str, rest: &[String]) -> Result<i32, super::args::Usage> {
    match command {
        "claim" => super::guard::claims::handle_claim(rest),
        "renew" => handle_claim_renew(rest),
        "renew-session" => handle_claim_renew_session(rest),
        "release" => super::guard::handle_release(rest),
        other => Err(super::args::Usage(format!("unknown command {other}"))),
    }
}

fn handle_claim_renew(rest: &[String]) -> Result<i32, super::args::Usage> {
    let parsed = super::args::flags(
        rest,
        &["--claim", "--fence"],
        &["--lease-minutes", "--server"],
    )?;
    let mut body = serde_json::json!({ "fence": super::args::number(&parsed, "--fence")? });
    super::args::insert_number(&mut body, &parsed, "--lease-minutes", "lease_minutes")?;
    let path = format!(
        "/v1/claims/{}/renew",
        super::args::identity(&parsed, "--claim")?
    );
    super::transport::call(&parsed, "POST", path, Some(body))
}

fn handle_claim_renew_session(rest: &[String]) -> Result<i32, super::args::Usage> {
    let parsed = super::args::flags(
        rest,
        &["--session"],
        &["--tool", "--lease-minutes", "--server"],
    )?;
    let mut body = serde_json::json!({ "session": super::args::required(&parsed, "--session")? });
    if let (Some(tool), Some(object)) = (parsed.get("--tool"), body.as_object_mut()) {
        object.insert("tool".into(), serde_json::json!(tool));
    }
    super::args::insert_number(&mut body, &parsed, "--lease-minutes", "lease_minutes")?;
    super::transport::call(
        &parsed,
        "POST",
        "/v1/claims/renew-session".to_owned(),
        Some(body),
    )
}

pub(super) fn handle_queries_and_machines(
    command: &str,
    rest: &[String],
) -> Result<i32, super::args::Usage> {
    match command {
        "drift" => super::args::flags(rest, &[], &["--server"]).and_then(|parsed| {
            super::transport::call(&parsed, "GET", "/v1/machines/drift".to_owned(), None)
        }),
        "budgets" => super::args::flags(rest, &[], &["--server"]).and_then(|parsed| {
            super::transport::call(&parsed, "GET", "/v1/disruption-budgets".to_owned(), None)
        }),
        "reconcile-plan" => super::args::flags(rest, &[], &["--server"]).and_then(|parsed| {
            super::transport::call(&parsed, "GET", "/v1/reconcile/plan".to_owned(), None)
        }),
        "events" => handle_events(rest),
        "pause" => {
            let parsed =
                super::args::flags(rest, &["--machine", "--reason"], &["--force", "--server"])?;
            let host = super::args::machine_flag(&parsed, "--machine")?;
            let is_forced = super::args::optional_bool(&parsed, "--force")?;
            let mut body =
                serde_json::json!({ "reason": super::args::required(&parsed, "--reason")? });
            if is_forced && let Some(object) = body.as_object_mut() {
                object.insert("force".into(), serde_json::json!(true));
            }
            super::transport::call(
                &parsed,
                "POST",
                format!("/v1/machines/{host}/pause"),
                Some(body),
            )
        }
        "resume" => {
            let parsed = super::args::flags(rest, &["--machine"], &["--force", "--server"])?;
            let host = super::args::machine_flag(&parsed, "--machine")?;
            let is_forced = super::args::optional_bool(&parsed, "--force")?;
            let body = if is_forced {
                serde_json::json!({ "force": true })
            } else {
                serde_json::json!({})
            };
            super::transport::call(
                &parsed,
                "POST",
                format!("/v1/machines/{host}/resume"),
                Some(body),
            )
        }
        "report-status" => handle_report_status(rest),
        "forget-machine" => {
            let parsed = super::args::flags(rest, &["--machine"], &["--server"])?;
            let host = super::args::machine_flag(&parsed, "--machine")?;
            super::transport::call(
                &parsed,
                "POST",
                format!("/v1/machines/{host}/forget"),
                Some(serde_json::json!({})),
            )
        }
        other => Err(super::args::Usage(format!("unknown command {other}"))),
    }
}

fn read_bounded_bytes(
    reader: &mut dyn std::io::Read,
    source_label: &str,
) -> Result<Vec<u8>, super::args::Usage> {
    let limit = u64::try_from(crate::http::MAX_BODY_BYTES).unwrap_or(u64::MAX);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(reader, limit.saturating_add(1)),
        &mut raw,
    )
    .map_err(|error| super::args::Usage(format!("cannot read {source_label}: {error}")))?;
    if raw.len() > crate::http::MAX_BODY_BYTES {
        return Err(super::args::Usage(format!(
            "{source_label} exceeds {} bytes",
            crate::http::MAX_BODY_BYTES
        )));
    }
    Ok(raw)
}

pub(super) fn parse_report_status(
    rest: &[String],
    stdin: &mut dyn std::io::Read,
) -> Result<(super::args::Flags, String, serde_json::Value), super::args::Usage> {
    let parsed = super::args::flags(rest, &["--machine"], &["--body-file", "--server"])?;
    let host = super::args::machine_flag(&parsed, "--machine")?;
    let raw = match parsed.get("--body-file").map(String::as_str) {
        Some(path) if path != "-" => {
            let mut file = std::fs::File::open(path).map_err(|error| {
                super::args::Usage(format!("cannot open --body-file {path}: {error}"))
            })?;
            read_bounded_bytes(&mut file, &format!("--body-file {path}"))?
        }
        _ => read_bounded_bytes(stdin, "stdin")?,
    };
    let body: serde_json::Value = serde_json::from_slice(&raw).map_err(|error| {
        super::args::Usage(format!("report-status body is not valid JSON: {error}"))
    })?;
    if !body.is_object() {
        return Err(super::args::Usage(
            "report-status body must be a JSON object".into(),
        ));
    }
    Ok((parsed, host, body))
}

fn handle_report_status(rest: &[String]) -> Result<i32, super::args::Usage> {
    let mut stdin = std::io::stdin().lock();
    let (parsed, host, body) = parse_report_status(rest, &mut stdin)?;
    super::transport::call(
        &parsed,
        "POST",
        format!("/v1/machines/{host}/status"),
        Some(body),
    )
}

fn handle_events(rest: &[String]) -> Result<i32, super::args::Usage> {
    let parsed = super::args::flags(rest, &[], &["--since", "--wait-ms", "--server"])?;
    let mut query_parts = Vec::with_capacity(2);
    if parsed.contains_key("--since") {
        query_parts.push(format!(
            "since={}",
            super::args::number(&parsed, "--since")?
        ));
    }
    if parsed.contains_key("--wait-ms") {
        query_parts.push(format!(
            "wait_ms={}",
            super::args::number(&parsed, "--wait-ms")?
        ));
    }
    let path = if query_parts.is_empty() {
        "/v1/watch".to_owned()
    } else {
        format!("/v1/watch?{}", query_parts.join("&"))
    };
    super::transport::call(&parsed, "GET", path, None)
}

pub(super) fn handle_attempt_controls(
    command: &str,
    rest: &[String],
) -> Result<i32, super::args::Usage> {
    match command {
        "force-clear" => {
            let parsed =
                super::args::flags(rest, &["--attempt", "--key", "--reason"], &["--server"])?;
            let attempt = super::args::attempt_id_flag(&parsed, "--attempt")?;
            let body = serde_json::json!({
                "key": super::args::required(&parsed, "--key")?,
                "reason": super::args::required(&parsed, "--reason")?,
            });
            super::transport::call(
                &parsed,
                "POST",
                format!("/v1/finalizers/{attempt}/force-clear"),
                Some(body),
            )
        }
        "handoff" => {
            let parsed =
                super::args::flags(rest, &["--attempt", "--fence", "--commit"], &["--server"])?;
            let body = serde_json::json!({
                "fence": super::args::number(&parsed, "--fence")?,
                "commit": super::args::required(&parsed, "--commit")?,
            });
            let path = format!(
                "/v1/attempts/{}/handoff",
                super::args::identity(&parsed, "--attempt")?
            );
            super::transport::call(&parsed, "POST", path, Some(body))
        }
        "answer" => {
            let parsed = super::args::flags(rest, &["--decision", "--text"], &["--server"])?;
            let body = serde_json::json!({ "text": super::args::required(&parsed, "--text")? });
            let path = format!(
                "/v1/decisions/{}/answer",
                super::args::identity(&parsed, "--decision")?
            );
            super::transport::call(&parsed, "POST", path, Some(body))
        }
        "cancel" => {
            let parsed = super::args::flags(rest, &["--attempt", "--reason"], &["--server"])?;
            let body = serde_json::json!({ "reason": super::args::required(&parsed, "--reason")? });
            let path = format!(
                "/v1/attempts/{}/cancel",
                super::args::identity(&parsed, "--attempt")?
            );
            super::transport::call(&parsed, "POST", path, Some(body))
        }
        other => Err(super::args::Usage(format!("unknown command {other}"))),
    }
}
