//! Human-readable text formatters for dispatch, preview, fanout, and rollup responses.

pub fn format_dispatch_text(response: &serde_json::Value) -> Result<String, String> {
    let runbook_id = super::super::transport::text(response, "runbook_id")?;
    let run_id = super::super::transport::text(response, "run_id")?;
    let target = super::super::transport::text(response, "target")?;
    let source_revision = super::super::transport::text(response, "source_revision")?;
    let request_id = super::super::transport::text(response, "request_id")?;
    let was_replayed = response
        .get("replayed")
        .and_then(serde_json::Value::as_bool)
        .ok_or("developer response field replayed invalid")?;
    Ok(format!(
        "runbook_id: {runbook_id}\nrun_id: {run_id}\ntarget: {target}\nsource_revision: {source_revision}\nreplayed: {was_replayed}\nrequest_id: {request_id}\n"
    ))
}

pub fn format_preview_text(response: &serde_json::Value) -> Result<String, String> {
    let runbook_id = super::super::transport::text(response, "runbook_id")?;
    let mode = super::super::transport::text(response, "mode")?;
    let approval_gate = super::super::transport::text(response, "approval_gate")?;
    let can_dispatch = response
        .get("can_dispatch")
        .and_then(serde_json::Value::as_bool)
        .ok_or("developer response field can_dispatch invalid")?;
    let refusal = response
        .get("dispatch_refusal")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("none");
    let is_bundle_pin_verified = response
        .get("bundle_pin_verified")
        .and_then(serde_json::Value::as_bool)
        .ok_or("developer response field bundle_pin_verified invalid")?;
    let bundle_identity = super::super::transport::text(response, "bundle_identity")?;
    let workflow_revision = super::super::transport::text(response, "workflow_revision")?;
    let budget = response
        .get("budget")
        .ok_or("developer response field budget invalid")?;
    let max_conc = super::super::transport::number(budget, "max_concurrency")?;
    let budget_cap = super::super::transport::number(budget, "budget_cap")?;
    let est_units = super::super::transport::number(budget, "estimated_units")?;
    let is_within_budget = budget
        .get("within_budget")
        .and_then(serde_json::Value::as_bool)
        .ok_or("developer response field within_budget invalid")?;

    let mut lines = vec![
        format!("runbook_id: {runbook_id}"),
        "dry_run: true".to_owned(),
        "grants_authority: false".to_owned(),
        format!("mode: {mode}"),
        format!("approval_gate: {approval_gate}"),
        format!("can_dispatch: {can_dispatch} (refusal={refusal})"),
        format!("bundle_pin_verified: {is_bundle_pin_verified}"),
        format!("bundle_identity: {bundle_identity}"),
        format!("workflow_revision: {workflow_revision}"),
        format!(
            "budget: estimated={est_units} cap={budget_cap} max_concurrency={max_conc} within_budget={is_within_budget}"
        ),
    ];
    if let Some(targets) = response
        .get("targets")
        .and_then(serde_json::Value::as_array)
    {
        lines.extend(targets.iter().map(format_preview_target));
    }
    Ok(format!("{}\n", lines.join("\n")))
}

fn format_preview_target(target: &serde_json::Value) -> String {
    let name = target
        .get("target")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let rev = target
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let scopes = match target
        .get("write_scopes")
        .and_then(serde_json::Value::as_array)
    {
        Some(arr) => arr
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>()
            .join(","),
        None => String::new(),
    };
    let conflict = target
        .get("claim_conflict")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("none");
    format!("target: {name} rev={rev} write_scopes=[{scopes}] claim_conflict={conflict}")
}

pub fn format_fanout_text(response: &serde_json::Value) -> Result<String, String> {
    let fanout_id = super::super::transport::text(response, "fanout_id")?;
    let request_id = super::super::transport::text(response, "request_id")?;
    let was_replayed = response
        .get("replayed")
        .and_then(serde_json::Value::as_bool)
        .ok_or("developer response field replayed invalid")?;
    let fanout = response
        .get("fanout")
        .ok_or("developer response field fanout invalid")?;
    let body = format_fanout_view_text(fanout)?;
    Ok(format!(
        "fanout_id: {fanout_id}\nreplayed: {was_replayed}\nrequest_id: {request_id}\n{body}"
    ))
}

pub fn format_fanout_view_text(fanout: &serde_json::Value) -> Result<String, String> {
    let id = super::super::transport::text(fanout, "id")?;
    let runbook_id = super::super::transport::text(fanout, "runbook_id")?;
    let admission = super::super::transport::text(fanout, "admission")?;
    let phase = super::super::transport::text(fanout, "phase")?;
    let max_concurrency = super::super::transport::number(fanout, "max_concurrency")?;
    let budget_drawn = super::super::transport::number(fanout, "budget_drawn")?;
    let budget_cap = super::super::transport::number(fanout, "budget_cap")?;
    let counts = fanout
        .get("counts")
        .ok_or("developer response field counts invalid")?;
    let total = super::super::transport::number(counts, "total")?;
    let success = super::super::transport::number(counts, "success")?;
    let failure = super::super::transport::number(counts, "failure")?;
    let unknown = super::super::transport::number(counts, "unknown")?;
    let skipped = super::super::transport::number(counts, "skipped")?;
    Ok(format!(
        "id: {id}\nrunbook_id: {runbook_id}\nadmission: {admission}\nphase: {phase}\nmax_concurrency: {max_concurrency}\nbudget: {budget_drawn}/{budget_cap}\ncounts: total={total} success={success} failure={failure} unknown={unknown} skipped={skipped}\n"
    ))
}

pub fn format_rollup_text(rollup: &serde_json::Value) -> Result<String, String> {
    let subject_kind = super::super::transport::text(rollup, "subject_kind")?;
    let subject_id = super::super::transport::text(rollup, "subject_id")?;
    let runbook_id = super::super::transport::text(rollup, "runbook_id")?;
    let phase = super::super::transport::text(rollup, "phase")?;
    let counts = rollup
        .get("counts")
        .ok_or("developer response field counts invalid")?;
    let total = super::super::transport::number(counts, "total")?;
    let success = super::super::transport::number(counts, "success")?;
    let failure = super::super::transport::number(counts, "failure")?;
    let unknown = super::super::transport::number(counts, "unknown")?;
    let skipped = super::super::transport::number(counts, "skipped")?;
    let notification_state = rollup
        .get("notification")
        .and_then(|n| n.get("state"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let mut lines = vec![
        format!("subject: {subject_kind} {subject_id}"),
        format!("runbook_id: {runbook_id}"),
        format!("phase: {phase}"),
        format!(
            "counts: total={total} success={success} failure={failure} unknown={unknown} skipped={skipped}"
        ),
        format!("notification: {notification_state}"),
    ];
    if let Some(targets) = rollup.get("targets").and_then(serde_json::Value::as_array) {
        lines.extend(targets.iter().map(format_rollup_target));
    }
    Ok(format!("{}\n", lines.join("\n")))
}

fn format_rollup_target(target: &serde_json::Value) -> String {
    let name = target
        .get("target")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let rev = target
        .get("source_revision")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let status = target
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let patchgate = target
        .get("patchgate_receipt")
        .and_then(|p| p.get("state"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("missing");
    let verification = target
        .get("verification_receipt")
        .and_then(|v| v.get("state"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("missing");
    let prs: Vec<String> = target
        .get("pull_requests")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            let url = pr.get("url").and_then(serde_json::Value::as_str)?;
            let state = pr
                .get("state")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            Some(format!("{url} ({state})"))
        })
        .collect();
    let pr_summary = if prs.is_empty() {
        "none".to_owned()
    } else {
        prs.join(", ")
    };
    format!(
        "target: {name} rev={rev} status={status} patchgate={patchgate} verification={verification} prs=[{pr_summary}]"
    )
}
