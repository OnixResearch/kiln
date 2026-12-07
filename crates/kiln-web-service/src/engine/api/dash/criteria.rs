#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cursor {
    pub(super) version: u8,
    pub(super) snapshot: u64,
    pub(super) ordinal: u64,
    pub(super) id: String,
    pub(super) query: String,
    pub(super) order: String,
}

pub(super) struct RunListSpec<'a> {
    pub(super) values: std::collections::BTreeMap<&'a str, String>,
    pub(super) order: &'static str,
    pub(super) limit: usize,
    pub(super) outcome: Option<String>,
    pub(super) fingerprint: String,
    pub(super) needle: Option<String>,
}

fn outcome_name(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    match outcome {
        kiln_ci_core::domain::Outcome::Pending => "pending",
        kiln_ci_core::domain::Outcome::Success => "success",
        kiln_ci_core::domain::Outcome::DomainFailure => "domain_failure",
        kiln_ci_core::domain::Outcome::Denied => "denied",
        kiln_ci_core::domain::Outcome::Cancelled => "cancelled",
        kiln_ci_core::domain::Outcome::TimedOut => "timed_out",
        kiln_ci_core::domain::Outcome::ProviderError => "provider_error",
        kiln_ci_core::domain::Outcome::Unknown => "unknown",
    }
}

pub(super) fn is_failed(outcome: kiln_ci_core::domain::Outcome) -> bool {
    matches!(
        outcome,
        kiln_ci_core::domain::Outcome::DomainFailure
            | kiln_ci_core::domain::Outcome::Denied
            | kiln_ci_core::domain::Outcome::TimedOut
            | kiln_ci_core::domain::Outcome::ProviderError
    )
}

fn decode_non_cursor_params<'a>(
    params: &std::collections::BTreeMap<&'a str, &str>,
) -> Result<std::collections::BTreeMap<&'a str, String>, ()> {
    params
        .iter()
        .filter(|(key, _)| **key != "cursor")
        .map(|(key, value)| match crate::engine::api::decoded(value) {
            Ok(v) if v.len() <= 1024 && !v.bytes().any(|b| b.is_ascii_control()) => Ok((*key, v)),
            Ok(_) | Err(()) => Err(()),
        })
        .collect()
}

fn parse_outcome_param(raw: Option<&String>) -> Result<Option<String>, ()> {
    let outcome = raw.map(|v| match v.as_str() {
        "DomainFailure" => "domain_failure".into(),
        "TimedOut" => "timed_out".into(),
        "ProviderError" => "provider_error".into(),
        _ => v.to_ascii_lowercase(),
    });
    if outcome.as_ref().is_some_and(|v| {
        !matches!(
            v.as_str(),
            "pending"
                | "success"
                | "domain_failure"
                | "denied"
                | "cancelled"
                | "timed_out"
                | "provider_error"
                | "unknown"
                | "failed"
                | "queued"
        )
    }) {
        return Err(());
    }
    Ok(outcome)
}

pub(super) fn parse_run_list_spec<'a>(
    params: &std::collections::BTreeMap<&'a str, &str>,
    role: crate::engine::Role,
    max_runs: usize,
) -> Result<Result<RunListSpec<'a>, crate::engine::ApiResponse>, String> {
    if params.keys().any(|k| {
        !matches!(
            *k,
            "q" | "project_id" | "outcome" | "source_revision" | "limit" | "cursor" | "order"
        )
    }) {
        return Ok(Err(crate::engine::api::error(400, "query_invalid")?));
    }
    let Ok(values) = decode_non_cursor_params(params) else {
        return Ok(Err(crate::engine::api::error(400, "query_invalid")?));
    };
    let order = match values.get("order").map(String::as_str) {
        None | Some("desc") => "desc",
        Some("asc") => "asc",
        Some(_) => return Ok(Err(crate::engine::api::error(400, "order_invalid")?)),
    };
    let limit = match values.get("limit").map(|v| v.parse::<usize>()).transpose() {
        Ok(Some(v)) if (1..=100).contains(&v) => v,
        Ok(None) if role == crate::engine::Role::Worker => max_runs,
        Ok(None) => 50,
        _ => return Ok(Err(crate::engine::api::error(400, "page_bound")?)),
    };
    let Ok(outcome) = parse_outcome_param(values.get("outcome")) else {
        return Ok(Err(crate::engine::api::error(400, "outcome_invalid")?));
    };
    let fingerprint = crate::engine::identity(&values)?.as_str().to_owned();
    let needle = values.get("q").map(|s| s.to_lowercase());
    Ok(Ok(RunListSpec {
        values,
        order,
        limit,
        outcome,
        fingerprint,
        needle,
    }))
}

pub(super) fn decode_run_cursor(
    raw: &str,
    spec: &RunListSpec<'_>,
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
) -> Option<Cursor> {
    let decoded = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, raw)
        .ok()
        .filter(|v| v.len() <= 4096)?;
    let cursor: Cursor = serde_json::from_slice(&decoded).ok()?;
    if cursor.version != 1
        || cursor.query != spec.fingerprint
        || cursor.order != spec.order
        || cursor.ordinal > cursor.snapshot
        || runs
            .get(&cursor.id)
            .is_none_or(|r| r.ordinal != cursor.ordinal)
    {
        return None;
    }
    Some(cursor)
}

pub(super) fn matches_run_spec(
    run: &crate::engine::model::RunRecord,
    spec: &RunListSpec<'_>,
    snapshot: u64,
    role: crate::engine::Role,
) -> bool {
    let is_outcome_ok = spec.outcome.as_ref().is_none_or(|v| {
        if v == "queued" {
            run.phase == "queued"
        } else if v == "failed" {
            is_failed(run.outcome())
        } else {
            v == outcome_name(run.outcome())
        }
    });
    let is_search_ok = spec.needle.as_ref().is_none_or(|needle| {
        [
            run.id.as_str(),
            run.project_id.as_str(),
            run.source.exact_revision.native_id.as_str(),
            run.source.symbolic_reference.native_id.as_str(),
            outcome_name(run.outcome()),
        ]
        .iter()
        .any(|v| v.to_lowercase().contains(needle))
    });
    run.ordinal <= snapshot
        && spec
            .values
            .get("project_id")
            .is_none_or(|p| p == &run.project_id)
        && spec
            .values
            .get("source_revision")
            .is_none_or(|v| v == run.source.exact_revision.native_id.as_str())
        && is_outcome_ok
        && is_search_ok
        && (role != crate::engine::Role::Worker
            || (!run.outcome().is_terminal() && run.phase == "active"))
}

pub(super) fn encode_next_run_cursor(
    last: Option<&&crate::engine::model::RunRecord>,
    spec: &RunListSpec<'_>,
    snapshot: u64,
) -> Result<Option<String>, String> {
    let Some(run) = last else {
        return Ok(None);
    };
    let encoded = serde_json::to_vec(&Cursor {
        version: 1,
        snapshot,
        ordinal: run.ordinal,
        id: run.id.clone(),
        query: spec.fingerprint.clone(),
        order: spec.order.into(),
    })
    .map_err(|_| "cursor encoding failed")?;
    Ok(Some(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        encoded,
    )))
}
