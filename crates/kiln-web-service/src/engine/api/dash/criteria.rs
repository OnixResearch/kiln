pub(super) type Cursor = crate::engine::api::SnapshotCursor;

pub(super) struct RunListSpec<'a> {
    pub(super) values: std::collections::BTreeMap<&'a str, String>,
    pub(super) order: &'static str,
    pub(super) limit: usize,
    pub(super) outcome: Option<String>,
    pub(super) fingerprint: String,
    pub(super) needle: Option<String>,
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

fn parse_outcome_param(raw: Option<&String>) -> Result<Option<String>, ()> {
    let Some(value) = raw else {
        return Ok(None);
    };
    if let Some(normalized) = crate::engine::api::normalize_outcome_filter(value) {
        return Ok(Some(normalized.to_owned()));
    }
    match value.to_ascii_lowercase().as_str() {
        "failed" => Ok(Some(String::from("failed"))),
        "queued" => Ok(Some(String::from("queued"))),
        _ => Err(()),
    }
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
    let Ok(values) = crate::engine::api::decode_non_cursor_params(params, 1024) else {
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
    crate::engine::api::decode_snapshot_cursor(raw, &spec.fingerprint, spec.order, |cursor| {
        runs.get(&cursor.id)
            .is_some_and(|r| r.ordinal == cursor.ordinal)
    })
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
            v == crate::engine::api::outcome_name(run.outcome())
        }
    });
    let is_search_ok = spec.needle.as_ref().is_none_or(|needle| {
        [
            run.id.as_str(),
            run.project_id.as_str(),
            run.source.exact_revision.native_id.as_str(),
            run.source.symbolic_reference.native_id.as_str(),
            crate::engine::api::outcome_name(run.outcome()),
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
    crate::engine::api::encode_snapshot_cursor(
        last,
        &spec.fingerprint,
        spec.order,
        snapshot,
        "cursor encoding failed",
    )
}
