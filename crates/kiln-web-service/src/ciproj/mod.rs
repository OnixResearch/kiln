//! Authenticated paginated build-matrix projection (`GET /api/v1/ci/matrix`).
//!
//! Rows come from canonical CI facts (one row per workflow node of the latest
//! run for the repository, optionally pinned to an exact revision). Paging,
//! ordering, summary and the `kiln/ci` aggregate are decided by the pure core
//! (`kiln_ci_core::forge_projection`); this shell only parses the query and
//! encodes JSON. Large matrices stay paginated in Kiln rather than on forges.
// r[impl kiln.ci.forge.badges]

pub mod logs;
#[cfg(test)]
mod tests;

pub use logs::{
    DEFAULT_LOG_READ_BYTES, LOG_RANGE_SCHEMA, LOG_TAIL_SCHEMA, LOGS_ROUTE, LogsFormat, LogsQuery,
    LogsReadMode, MAX_LOGS_QUERY_BYTES, STEP_LOGS_SUBDIR, StepLogDiskError, error_no_store,
    load_step_book_from_dir, logs_response, parse_logs_query, persist_step_book_to_dir,
    step_dir_name,
};

use kiln_ci_core::forge_projection::{
    AttributeRow, AttributeStatus, CommitState, MatrixPageRequest, MatrixPageResponse,
    RepositoryKey, RevisionSha, paginate_matrix,
};

/// Route of the paginated build-matrix projection.
pub const MATRIX_ROUTE: &str = "/api/v1/ci/matrix";
/// Response schema identity.
pub const MATRIX_SCHEMA: &str = "kiln.ci-matrix.v1";
/// Largest admitted raw query string, in bytes.
pub const MAX_MATRIX_QUERY_BYTES: usize = 2_048;
/// Largest admitted number of query parameters.
const MAX_MATRIX_QUERY_PARAMS: usize = 5;

/// Parsed and bounded matrix query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixQuery {
    pub repository: RepositoryKey,
    pub owner: String,
    pub name: String,
    pub revision: Option<RevisionSha>,
    pub page: MatrixPageRequest,
}

/// Parse `GET /api/v1/ci/matrix?repo=<owner>/<name>[&revision=<sha>][&limit=<n>][&after=<attr>][&status=<s>]`.
///
/// # Errors
/// Returns a stable error code for any malformed, duplicate, unknown or
/// out-of-bound parameter; nothing is defaulted silently except `limit`.
pub fn parse_matrix_query(target: &str) -> Result<MatrixQuery, &'static str> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != MATRIX_ROUTE {
        return Err("matrix_route_invalid");
    }
    if query.is_empty() || query.len() > MAX_MATRIX_QUERY_BYTES || target.contains('#') {
        return Err("matrix_query_invalid");
    }
    let mut repository = None;
    let mut revision = None;
    let mut limit = None;
    let mut after = None;
    let mut status = None;
    for (index, pair) in query.split('&').enumerate() {
        if index >= MAX_MATRIX_QUERY_PARAMS {
            return Err("matrix_query_invalid");
        }
        let (key, raw) = pair.split_once('=').ok_or("matrix_query_invalid")?;
        let value = crate::badges::decode_percent_utf8(raw).ok_or("matrix_query_invalid")?;
        if value.is_empty() {
            return Err("matrix_query_invalid");
        }
        let slot_was_empty = match key {
            "repo" => repository.replace(value).is_none(),
            "revision" => revision.replace(value).is_none(),
            "limit" => limit.replace(value).is_none(),
            "after" => after.replace(value).is_none(),
            "status" => status.replace(value).is_none(),
            _ => return Err("matrix_query_invalid"),
        };
        if !slot_was_empty {
            return Err("matrix_query_duplicate");
        }
    }
    let repository_text = repository.ok_or("matrix_repository_required")?;
    let repository_key =
        RepositoryKey::parse(&repository_text).map_err(|_| "matrix_repository_invalid")?;
    let (owner, name) = repository_text
        .split_once('/')
        .ok_or("matrix_repository_invalid")?;
    let revision = revision
        .map(|value| RevisionSha::parse(&value).map_err(|_| "matrix_revision_invalid"))
        .transpose()?;
    let limit = limit
        .map(|value| {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("matrix_limit_invalid");
            }
            value.parse::<usize>().map_err(|_| "matrix_limit_invalid")
        })
        .transpose()?;
    let status = status
        .map(|value| AttributeStatus::parse(&value).ok_or("matrix_status_invalid"))
        .transpose()?;
    let page = MatrixPageRequest::new(limit, after.as_deref(), status).map_err(|error| {
        if error == kiln_ci_core::forge_projection::ProjectionError::InvalidCursor {
            "matrix_cursor_invalid"
        } else {
            "matrix_limit_invalid"
        }
    })?;
    Ok(MatrixQuery {
        repository: repository_key,
        owner: owner.to_owned(),
        name: name.to_owned(),
        revision,
        page,
    })
}

/// Map one canonical check outcome to an attribute status. Unfinished checks
/// of a live run are running; unfinished checks of a terminal run are unknown.
#[must_use]
pub fn attribute_status(outcome: &str, run_terminal: bool) -> AttributeStatus {
    match outcome {
        "pass" => AttributeStatus::Succeeded,
        "fail" => AttributeStatus::Failed,
        "cancelled" => AttributeStatus::Cancelled,
        "skipped" => AttributeStatus::Skipped,
        _ if run_terminal => AttributeStatus::Unknown,
        _ => AttributeStatus::Running,
    }
}

/// Matrix rows of one canonical CI fact.
#[must_use]
pub fn matrix_rows(fact: &kiln_review_core::change_review::CiFact) -> Vec<AttributeRow> {
    fact.checks
        .iter()
        .map(|check| AttributeRow {
            attribute: check.name.clone(),
            status: attribute_status(&check.outcome, fact.terminal),
        })
        .collect()
}

/// Latest canonical fact for the queried repository (and exact revision).
#[must_use]
pub fn select_fact<'a>(
    facts: &'a [kiln_review_core::change_review::CiFact],
    query: &MatrixQuery,
) -> Option<&'a kiln_review_core::change_review::CiFact> {
    select_fact_for_projects(facts, &[], query)
}

/// Latest canonical fact for the queried repository (and exact revision),
/// matching facts either directly by `fact.repository` or through their
/// enrolled project's canonical repository path.
#[must_use]
pub fn select_fact_for_projects<'a>(
    facts: &'a [kiln_review_core::change_review::CiFact],
    projects: &[crate::badges::ProjectVisibility],
    query: &MatrixQuery,
) -> Option<&'a kiln_review_core::change_review::CiFact> {
    facts
        .iter()
        .filter(|fact| {
            crate::badges::fact_matches_repository(fact, projects, &query.owner, &query.name)
        })
        .filter(|fact| {
            query
                .revision
                .as_ref()
                .is_none_or(|revision| fact.revision == revision.as_str())
        })
        .max_by_key(|fact| fact.ordinal)
}

#[derive(Debug, serde::Serialize)]
struct MatrixBody<'a> {
    schema: &'static str,
    repository: &'a str,
    revision: &'a str,
    run_id: &'a str,
    project: &'a str,
    terminal: bool,
    /// Canonical gate success (includes provenance and storage checks).
    gate_success: bool,
    #[serde(flatten)]
    page: &'a MatrixPageResponse,
}

/// JSON response for an admitted matrix query.
#[must_use]
pub fn matrix_response(
    query: &MatrixQuery,
    facts: &[kiln_review_core::change_review::CiFact],
) -> crate::engine::ApiResponse {
    matrix_response_for_projects(query, &[], facts)
}

/// JSON response for an admitted matrix query, resolving local-digest CI facts
/// through enrolled project repository paths.
#[must_use]
pub fn matrix_response_for_projects(
    query: &MatrixQuery,
    projects: &[crate::badges::ProjectVisibility],
    facts: &[kiln_review_core::change_review::CiFact],
) -> crate::engine::ApiResponse {
    let Some(fact) = select_fact_for_projects(facts, projects, query) else {
        return crate::server::wire::framing::error_response(404, "matrix_not_found");
    };
    let rows = matrix_rows(fact);
    let mut page = paginate_matrix(&rows, &query.page, fact.terminal);
    // A terminal run that failed provenance or storage checks never projects
    // green, even if every node reported success.
    if fact.terminal && !fact.success && page.aggregate == CommitState::Success {
        page.aggregate = CommitState::Failure;
    }
    let body = MatrixBody {
        schema: MATRIX_SCHEMA,
        repository: query.repository.as_str(),
        revision: &fact.revision,
        run_id: &fact.run_id,
        project: &fact.project,
        terminal: fact.terminal,
        gate_success: fact.success,
        page: &page,
    };
    match serde_json::to_vec(&body) {
        Ok(body) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => crate::server::wire::framing::error_response(503, "matrix_encoding_failed"),
    }
}
