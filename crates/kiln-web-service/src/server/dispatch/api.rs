type ExactRuntimeQuery = (
    kiln_types::ContentId,
    u64,
    kiln_types::ContentId,
);

fn native_runtime_query(target: &str) -> Option<ExactRuntimeQuery> {
    let query = target.strip_prefix("/api/implementation/runtime-evidence?attempt=")?;
    let (attempt, rest) = query.split_once("&fence=")?;
    let (fence, work) = rest.split_once("&work=")?;
    let identity = |value: &str| {
        if value.len() != blake3::OUT_LEN * 2
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return None;
        }
        kiln_types::ContentId::from_blake3_hex(value).ok()
    };
    if fence.starts_with('0') || !fence.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((identity(attempt)?, fence.parse().ok()?, identity(work)?))
}

pub(crate) fn native_runtime_response(
    request: &crate::server::wire::framing::Request,
    profile: Option<&crate::runtime_evidence::RuntimeEvidenceProfile>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    const MAX_NATIVE_EVIDENCE_BYTES: usize = 64 * 1024;
    if principal.role != crate::engine::Role::Operator {
        return crate::server::wire::framing::error_response(
            403,
            "native_runtime_evidence_forbidden",
        );
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(
            405,
            "native_runtime_evidence_read_only",
        );
    }
    let Some((attempt, fence, work)) = native_runtime_query(&request.target) else {
        return crate::server::wire::framing::error_response(
            400,
            "native_runtime_evidence_query_invalid",
        );
    };
    let Some(profile) = profile else {
        return crate::server::wire::framing::error_response(
            503,
            "native_runtime_evidence_not_configured",
        );
    };
    let Ok(observation) = crate::runtime_evidence::read_lattice(profile, &work, &attempt, fence)
    else {
        return crate::server::wire::framing::error_response(
            503,
            "native_runtime_evidence_unavailable",
        );
    };
    match serde_json::to_vec(&observation) {
        Ok(body) if body.len() <= MAX_NATIVE_EVIDENCE_BYTES => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: Vec::new(),
        },
        _ => crate::server::wire::framing::error_response(
            503,
            "native_runtime_evidence_response_invalid",
        ),
    }
}

pub(crate) fn delivery_environments_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if context.profile.restricted_projection || principal.role == crate::engine::Role::Worker {
        return crate::server::wire::framing::error_response(403, "delivery_observation_denied");
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "delivery_read_only");
    }
    if request.target != "/api/delivery/environments" {
        return crate::server::wire::framing::error_response(400, "delivery_query_invalid");
    }
    let Ok(now) = crate::engine::host_time_ms() else {
        return crate::server::wire::framing::error_response(503, "clock_unavailable");
    };
    match crate::deliveryobs::read(context.delivery_observations, now) {
        Ok(value) => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body: value.to_string().into_bytes(),
            download_name: None,
            headers: Vec::new(),
        },
        Err(code) => crate::server::wire::framing::error_response(503, code),
    }
}

fn project_visibilities(
    context: &crate::server::boot::runtime::Context<'_>,
) -> Vec<crate::badges::ProjectVisibility> {
    context
        .profile
        .projects
        .iter()
        .map(|project| crate::badges::ProjectVisibility {
            project_id: project.id.clone(),
            repository: crate::cfgmodel::canonical_repository(&project.repository_path),
            visibility: project.visibility,
        })
        .collect()
}

fn canonical_ci_facts(
    context: &crate::server::boot::runtime::Context<'_>,
) -> Result<Vec<kiln_review_core::change_review::CiFact>, crate::engine::ApiResponse> {
    context
        .engine
        .lock()
        .map(|engine| engine.code_review_ci())
        .map_err(|_| crate::server::wire::framing::error_response(503, "service_unavailable"))
}

/// Legacy `/badges/{owner}/{repo}.svg`: never reveals non-public gate status.
pub(crate) fn badge_response_for_target(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    let Some((owner, repo, branch)) = crate::badges::parse_badge_target(&request.target) else {
        return crate::server::wire::framing::error_response(404, "not_found");
    };
    let ci = match canonical_ci_facts(context) {
        Ok(ci) => ci,
        Err(response) => return response,
    };
    let projects = project_visibilities(context);
    crate::badges::legacy_badge_response(&crate::badges::BadgeRequest {
        owner: &owner,
        repo: &repo,
        branch: branch.as_deref(),
        viewer: crate::badges::viewer_access(
            principal,
            crate::server::wire::framing::header(request, "authorization").is_some(),
        ),
        projects: &projects,
        facts: &ci,
    })
}

/// Canonical `/api/v1/ci/badge/{owner}/{repo}.svg`: 404/401 + `no-store`
/// for unknown, private-unauthorized or rejected-credential requests.
// r[impl kiln.ci.forge.badges.scenario]
pub(crate) fn canonical_badge_response_for_target(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    let denied_not_found = || crate::engine::ApiResponse {
        status: 404,
        content_type: "application/json",
        body: b"{\"code\":\"not_found\"}".to_vec(),
        download_name: None,
        headers: vec![(
            "Cache-Control",
            kiln_ci_core::forge_projection::BADGE_DENIED_CACHE_CONTROL.to_owned(),
        )],
    };
    let Some((owner, repo, branch)) = crate::badges::parse_canonical_badge_target(&request.target)
    else {
        return denied_not_found();
    };
    let ci = match canonical_ci_facts(context) {
        Ok(ci) => ci,
        Err(response) => return response,
    };
    let projects = project_visibilities(context);
    crate::badges::canonical_badge_response(&crate::badges::BadgeRequest {
        owner: &owner,
        repo: &repo,
        branch: branch.as_deref(),
        viewer: crate::badges::viewer_access(
            principal,
            crate::server::wire::framing::header(request, "authorization").is_some(),
        ),
        projects: &projects,
        facts: &ci,
    })
}

/// Authenticated paginated build matrix (`GET /api/v1/ci/matrix`).
// r[impl kiln.ci.forge.badges]
pub(crate) fn matrix_response_for_request(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return super::bridge::denied(request, context, Some(principal), 403, "matrix_forbidden");
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::server::wire::framing::error_response(405, "matrix_read_only");
    }
    let query = match crate::ci_projection::parse_matrix_query(&request.target) {
        Ok(query) => query,
        Err(code) => return crate::server::wire::framing::error_response(400, code),
    };
    match canonical_ci_facts(context) {
        Ok(ci) => {
            let projects = project_visibilities(context);
            crate::ci_projection::matrix_response_for_projects(&query, &projects, &ci)
        }
        Err(response) => response,
    }
}

/// Authenticated CI step-log range / cursor-tail / SSE endpoint (`GET /api/v1/ci/logs`).
// r[impl kiln.ci.logs.indexed]
pub(crate) fn logs_response_for_request(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        let mut response =
            super::bridge::denied(request, context, Some(principal), 403, "logs_forbidden");
        response
            .headers
            .push(("Cache-Control", "no-store".to_owned()));
        return response;
    }
    if request.method != "GET" || !request.body.is_empty() {
        return crate::ci_projection::error_no_store(405, "logs_read_only");
    }
    let max_read = u64::try_from(context.profile.bounds.max_log_read_bytes)
        .unwrap_or(kiln_ci_core::ci_scheduler::step_logs::MAX_LOG_READ_BYTES);
    let accept = crate::server::wire::framing::header(request, "accept");
    let last_event_id = crate::server::wire::framing::header(request, "last-event-id");
    let query = match crate::ci_projection::parse_logs_query(
        &request.target,
        accept,
        last_event_id,
        max_read,
    ) {
        Ok(query) => query,
        Err(code) => return crate::ci_projection::error_no_store(400, code),
    };
    let logs_dir = context
        .profile
        .state_directory
        .join(crate::ci_projection::STEP_LOGS_SUBDIR);
    let book = match crate::ci_projection::load_step_book_from_dir(&logs_dir, &query.step) {
        Ok(book) => book,
        Err(crate::ci_projection::StepLogDiskError::NotFound) => {
            return crate::ci_projection::error_no_store(404, "step_log_unknown_step");
        }
        Err(crate::ci_projection::StepLogDiskError::Corrupt(code)) => {
            return crate::ci_projection::error_no_store(503, code);
        }
    };
    crate::ci_projection::logs_response(&query, &book)
}

pub(crate) fn try_route_review_and_work(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if path == crate::ci_projection::LOGS_ROUTE {
        return Some(logs_response_for_request(request, context, principal));
    }
    // r[impl kiln.review.authority]
    if path == "/api/code-review" || path.starts_with("/api/code-review/") {
        let now = match crate::engine::host_time_ms().and_then(|value| {
            i64::try_from(value).map_err(|_| "review clock exceeds bound".to_owned())
        }) {
            Ok(value) => value,
            Err(_) => {
                return Some(crate::server::wire::framing::error_response(
                    503,
                    "clock_unavailable",
                ));
            }
        };
        let engine = match context.engine.lock() {
            Ok(engine) => engine,
            Err(_) => {
                return Some(crate::server::wire::framing::error_response(
                    503,
                    "service_unavailable",
                ));
            }
        };
        let ci = engine.code_review_ci();
        let preview_builds = engine.canonical_preview_builds();
        return Some(context.code_review.response_with_preview_builds(
            &request.method,
            &request.target,
            &request.body,
            crate::code_review::RequestContext {
                role: principal.role,
                principal: &principal.id,
                now_ms: now,
                ci: &ci,
            },
            &preview_builds,
        ));
    }
    // r[impl kiln.work.authority] r[impl kiln.work.monorepo.facts]
    if path == "/api/work" || path.starts_with("/api/work/") {
        let now = match crate::engine::host_time_ms().and_then(|value| {
            i64::try_from(value).map_err(|_| "work clock exceeds bound".to_owned())
        }) {
            Ok(value) => value,
            Err(_) => {
                return Some(crate::server::wire::framing::error_response(
                    503,
                    "clock_unavailable",
                ));
            }
        };
        let ci = match context.engine.lock() {
            Ok(engine) => engine.work_ci_facts(),
            Err(_) => {
                return Some(crate::server::wire::framing::error_response(
                    503,
                    "service_unavailable",
                ));
            }
        };
        return Some(context.work.response_with_ci(
            &request.method,
            &request.target,
            &request.body,
            principal.role,
            &principal.id,
            now,
            &ci,
        ));
    }
    try_route_readonly_browsers(path, request, context, principal)
}

fn try_route_readonly_browsers(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if path == "/api/reviews" || path.starts_with("/api/reviews/") {
        if principal.role == crate::engine::Role::Worker || request.method != "GET" {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "reviews_read_only",
            ));
        }
        return Some(context.reviews.response(
            &request.method,
            &request.target,
            &request.body,
            principal.role,
        ));
    }
    if path == "/api/sources" || path.starts_with("/api/sources/") {
        if principal.role == crate::engine::Role::Worker || request.method != "GET" {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "sources_read_only",
            ));
        }
        return Some(context.sources.response(
            &request.method,
            &request.target,
            &request.body,
            principal.role,
        ));
    }
    if path == "/api/cobs" || path.starts_with("/api/cobs/") {
        if principal.role == crate::engine::Role::Worker || request.method != "GET" {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "cobs_read_only",
            ));
        }
        return Some(context.cobs.response(
            &request.method,
            &request.target,
            &request.body,
            principal.role,
        ));
    }
    None
}
