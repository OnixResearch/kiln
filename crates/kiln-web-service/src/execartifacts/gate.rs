pub(crate) fn clean_absolute_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && path != std::path::Path::new("/")
        && path.components().all(|part| {
            matches!(
                part,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            )
        })
}

fn hex64_identity(value: &str) -> Option<kiln_core::types::ContentId> {
    if value.len() != blake3::OUT_LEN * 2
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    kiln_core::types::ContentId::from_blake3_hex(value.to_owned()).ok()
}

fn provider_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_PROVIDER_TOKEN_BYTES
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn safe_execution_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= super::MAX_EXECUTION_ID_BYTES
        && !value.starts_with('.')
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:@-".contains(&b))
}

pub(super) fn safe_label(value: &str, max_len: usize) -> bool {
    !value.is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

pub(super) fn safe_log_text(value: &str) -> bool {
    !value
        .chars()
        .any(|ch| ch == '\0' || (ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t'))
}

/// Pure query admission: requires exact ordered `attempt=<hex64>&fence=<u64>&work=<hex64>`.
pub fn parse_query(target: &str) -> Option<super::ArtifactQuery> {
    if target.contains('#')
        || target
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }
    let query = target.strip_prefix(super::ROUTE)?.strip_prefix('?')?;
    let (attempt_raw, rest) = query.strip_prefix("attempt=")?.split_once("&fence=")?;
    let (fence_raw, work_raw) = rest.split_once("&work=")?;
    if fence_raw.is_empty()
        || fence_raw.starts_with('0')
        || !fence_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let fence = fence_raw.parse::<u64>().ok().filter(|value| *value > 0)?;
    Some(super::ArtifactQuery {
        attempt: hex64_identity(attempt_raw)?,
        fence,
        work: hex64_identity(work_raw)?,
    })
}

/// Pure HTTP request admission gate: enforces non-restricted operator role,
/// read-only GET with empty body, and exact query parameters.
pub fn admit_request(
    method: &str,
    body: &[u8],
    role: crate::engine::Role,
    is_restricted_projection: bool,
    target: &str,
) -> Result<super::ArtifactQuery, super::AdmissionError> {
    if is_restricted_projection || role != crate::engine::Role::Operator {
        return Err(super::AdmissionError {
            status: 403,
            code: "execution_artifacts_forbidden",
        });
    }
    if method != "GET" || !body.is_empty() {
        return Err(super::AdmissionError {
            status: 405,
            code: "execution_artifacts_method_invalid",
        });
    }
    parse_query(target).ok_or(super::AdmissionError {
        status: 400,
        code: "execution_artifacts_query_invalid",
    })
}

/// Pure startup profile admission: validates schema, path hygiene, unique route
/// bindings, and explicit bounds.
pub fn admit_profile(profile: &super::ExecutionArtifactsProfile) -> Result<(), String> {
    if profile.schema != super::PROFILE_SCHEMA {
        return Err("execution artifacts profile schema invalid".into());
    }
    if !clean_absolute_path(&profile.implementation_database) {
        return Err("execution artifacts database path must be clean and absolute".into());
    }
    if profile.routes.is_empty() || profile.routes.len() > super::MAX_ADMITTED_ROUTES {
        return Err("execution artifacts routes must contain 1..=16 entries".into());
    }
    let b = &profile.bounds;
    if b.max_artifact_bytes == 0
        || b.max_artifact_bytes > super::MAX_ARTIFACT_FILE_BYTES_CAP
        || b.max_graph_nodes == 0
        || b.max_graph_nodes > super::MAX_GRAPH_NODES_CAP
        || b.max_graph_edges == 0
        || b.max_graph_edges > super::MAX_GRAPH_EDGES_CAP
        || b.max_log_entries == 0
        || b.max_log_entries > super::MAX_LOG_ENTRIES_CAP
        || b.max_log_bytes == 0
        || b.max_log_bytes > super::MAX_LOG_BYTES_CAP
        || b.freshness_window_ms == 0
        || b.freshness_window_ms > super::MAX_FRESHNESS_WINDOW_MS_CAP
    {
        return Err("execution artifacts bounds exceed permitted caps".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for route in &profile.routes {
        if !provider_token(&route.provider_namespace)
            || !provider_token(&route.native_kind)
            || !clean_absolute_path(&route.artifact_directory)
            || !seen.insert((
                route.provider_namespace.as_str(),
                route.native_kind.as_str(),
            ))
        {
            return Err("execution artifacts route declaration invalid or duplicated".into());
        }
    }
    Ok(())
}

/// Pure route selection: binds the attempt's recorded provider execution to an
/// explicitly admitted route without touching the filesystem.
#[must_use]
pub fn select_admitted_route<'a>(
    profile: &'a super::ExecutionArtifactsProfile,
    attempt: &kiln_core::implementation::ImplementationAttempt,
) -> super::RouteSelection<'a> {
    let Some(execution) = attempt.workflow.clone() else {
        return super::RouteSelection::Unavailable {
            reason: "execution_not_observed",
        };
    };
    let Some(route) = profile.routes.iter().find(|candidate| {
        candidate.provider_namespace == execution.provider_namespace.as_str()
            && candidate.native_kind == execution.native_kind.as_str()
    }) else {
        return super::RouteSelection::Unsupported {
            execution,
            reason: "artifact_route_not_admitted",
        };
    };
    if !route.supported {
        return super::RouteSelection::Unsupported {
            execution,
            reason: "provider_artifacts_unsupported",
        };
    }
    if !safe_execution_id(execution.native_id.as_str()) {
        return super::RouteSelection::UnsafeIdentity;
    }
    let filename = format!("execution-{}.json", execution.native_id.as_str());
    super::RouteSelection::Admitted {
        route,
        execution,
        filename,
    }
}
