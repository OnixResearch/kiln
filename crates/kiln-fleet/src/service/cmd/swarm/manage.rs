//! Swarm lifecycle and membership management commands.

pub(super) fn list(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(rest, &[], &["--server"])?;
    super::super::transport::call(&parsed, "GET", "/v1/swarms".to_owned(), None)
}

pub(super) fn status(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(rest, &["--swarm"], &["--server"])?;
    let path = format!(
        "/v1/swarms/{}",
        super::super::args::identity(&parsed, "--swarm")?
    );
    super::super::transport::call(&parsed, "GET", path, None)
}

pub(super) fn create(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &["--title", "--scope"],
        &[
            "--max-concurrency",
            "--max-repair-rounds",
            "--budget",
            "--stale-after-ms",
            "--server",
        ],
    )?;
    let scopes: Vec<String> = super::super::args::required(&parsed, "--scope")?
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let mut body = serde_json::json!({
        "title": super::super::args::required(&parsed, "--title")?,
        "allowed_scopes": scopes,
    });
    super::super::args::insert_number(&mut body, &parsed, "--max-concurrency", "max_concurrency")?;
    super::super::args::insert_number(
        &mut body,
        &parsed,
        "--max-repair-rounds",
        "max_repair_rounds",
    )?;
    super::super::args::insert_number(&mut body, &parsed, "--budget", "budget_ceiling_units")?;
    super::super::args::insert_number(&mut body, &parsed, "--stale-after-ms", "stale_after_ms")?;
    super::super::transport::call(&parsed, "POST", "/v1/swarms".to_owned(), Some(body))
}

pub(super) fn spawn(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &[
            "--swarm",
            "--name",
            "--role",
            "--harness",
            "--model",
            "--brief",
        ],
        &[
            "--host",
            "--scope",
            "--requester",
            "--attempt",
            "--claim",
            "--fence",
            "--server",
        ],
    )?;
    let mut body = serde_json::json!({
        "name": super::super::args::required(&parsed, "--name")?,
        "role": super::super::args::required(&parsed, "--role")?,
        "harness": super::super::args::required(&parsed, "--harness")?,
        "model": super::super::args::required(&parsed, "--model")?,
        "brief": super::super::args::required(&parsed, "--brief")?,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(host) = parsed.get("--host") {
            object.insert("host".into(), serde_json::json!(host));
        }
        if let Some(scope) = parsed.get("--scope") {
            object.insert("scope".into(), serde_json::json!(scope));
        }
        if let Some(requester) = parsed.get("--requester") {
            object.insert("requester".into(), serde_json::json!(requester));
        }
        if parsed.contains_key("--attempt") {
            object.insert(
                "attempt".into(),
                serde_json::json!(super::super::args::identity(&parsed, "--attempt")?),
            );
        }
        if parsed.contains_key("--claim") {
            object.insert(
                "claim_identity".into(),
                serde_json::json!(super::super::args::identity(&parsed, "--claim")?),
            );
        }
    }
    super::super::args::insert_number(&mut body, &parsed, "--fence", "claim_fence")?;
    let path = format!(
        "/v1/swarms/{}/members",
        super::super::args::identity(&parsed, "--swarm")?
    );
    super::super::transport::call(&parsed, "POST", path, Some(body))
}

pub(super) fn member_state(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &["--swarm", "--member", "--state"],
        &[
            "--since-seq",
            "--checkpoint",
            "--board-cursor",
            "--reason",
            "--paused-ms",
            "--budget-draw",
            "--server",
        ],
    )?;
    let state_json = build_member_state_json(&parsed)?;
    let mut body = serde_json::json!({
        "action": "update_state",
        "member": super::super::args::required(&parsed, "--member")?,
        "state": state_json,
    });
    super::super::args::insert_number(&mut body, &parsed, "--budget-draw", "budget_draw_delta")?;
    let path = format!(
        "/v1/swarms/{}/members",
        super::super::args::identity(&parsed, "--swarm")?
    );
    super::super::transport::call(&parsed, "POST", path, Some(body))
}

fn build_member_state_json(
    parsed: &super::super::args::Flags,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let state_name = super::super::args::required(parsed, "--state")?;
    match state_name.as_str() {
        "working" | "retired" | "terminal" => Ok(serde_json::json!({ "state": state_name })),
        "waiting" => Ok(serde_json::json!({
            "state": "waiting",
            "since_seq": super::super::args::number(parsed, "--since-seq")?,
        })),
        "paused_quota" => Ok(serde_json::json!({
            "state": "paused_quota",
            "checkpoint_commit": parsed.get("--checkpoint"),
            "board_cursor": super::super::args::number(parsed, "--board-cursor")?,
            "reason": super::super::args::required(parsed, "--reason")?,
            "paused_ms": parsed
                .get("--paused-ms")
                .map_or(Ok(crate::log::now_ms()), |value| value.parse::<u64>())
                .map_err(|_| super::super::args::Usage(
                    "--paused-ms must be a non-negative integer".into(),
                ))?,
        })),
        other => Err(super::super::args::Usage(format!(
            "unknown member state {other}; expected working, waiting, paused_quota, retired, or terminal"
        ))),
    }
}
