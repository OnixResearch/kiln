const NODE_STATES: [&str; 8] = [
    "pending",
    "running",
    "paused",
    "completed",
    "failed",
    "cancelled",
    "skipped",
    "unknown",
];

const LOG_STREAMS: [&str; 3] = ["stdout", "stderr", "diagnostic"];

fn valid_node_flags(state: &str, is_terminal: bool, is_successful: bool) -> bool {
    match state {
        "pending" | "running" | "paused" | "unknown" => !is_terminal && !is_successful,
        "completed" | "skipped" => is_terminal,
        "failed" | "cancelled" => is_terminal && !is_successful,
        _ => false,
    }
}

fn project_graph(
    input: Option<super::ObservedGraphInput>,
    route: &super::AdmittedArtifactRoute,
    bounds: &super::ArtifactBounds,
) -> Result<super::GraphProjection, super::ProjectionError> {
    if !route.supports_graph {
        return Ok(super::GraphProjection::unsupported("graph_unsupported"));
    }
    let Some(graph) = input else {
        return Ok(super::GraphProjection::unavailable("graph_unobserved"));
    };
    if graph.nodes.len() > bounds.max_graph_nodes || graph.edges.len() > bounds.max_graph_edges {
        return Err(super::ProjectionError::Malformed);
    }
    if let Some(identity) = &graph.graph_identity
        && !super::gate::safe_label(identity, super::MAX_LABEL_BYTES)
    {
        return Err(super::ProjectionError::Malformed);
    }
    let mut node_ids = std::collections::BTreeSet::new();
    let mut nodes = Vec::with_capacity(graph.nodes.len());
    for node in graph.nodes {
        if !super::gate::safe_label(&node.id, super::MAX_LABEL_BYTES)
            || !super::gate::safe_label(&node.kind, super::MAX_LABEL_BYTES)
            || !NODE_STATES.contains(&node.state.as_str())
            || !valid_node_flags(&node.state, node.terminal, node.successful)
            || !node_ids.insert(node.id.clone())
            || node
                .adapter
                .as_deref()
                .is_some_and(|v| !super::gate::safe_label(v, super::MAX_DETAIL_BYTES))
            || node
                .receipt
                .as_deref()
                .is_some_and(|v| !super::gate::safe_label(v, super::MAX_DETAIL_BYTES))
        {
            return Err(super::ProjectionError::Malformed);
        }
        nodes.push(super::ObservedGraphNode {
            id: node.id,
            kind: node.kind,
            state: node.state,
            terminal: node.terminal,
            successful: node.successful,
            adapter: node.adapter,
            receipt: node.receipt,
        });
    }
    let mut edges = Vec::with_capacity(graph.edges.len());
    for edge in graph.edges {
        if edge.source == edge.target
            || !node_ids.contains(&edge.source)
            || !node_ids.contains(&edge.target)
        {
            return Err(super::ProjectionError::Malformed);
        }
        edges.push(super::ObservedGraphEdge {
            source: edge.source,
            target: edge.target,
        });
    }
    Ok(super::GraphProjection {
        status: "available",
        reason: None,
        graph_identity: graph.graph_identity,
        nodes,
        edges,
    })
}

fn validate_log_entries(
    entries: &[super::ObservedLogEntryInput],
) -> Result<u64, super::ProjectionError> {
    let mut raw_total_bytes: u64 = 0;
    for entry in entries {
        if !super::gate::safe_label(&entry.node_id, super::MAX_LABEL_BYTES)
            || !LOG_STREAMS.contains(&entry.stream.as_str())
            || !super::gate::safe_log_text(&entry.text)
            || entry.observed_at_ms == Some(0)
        {
            return Err(super::ProjectionError::Malformed);
        }
        raw_total_bytes = raw_total_bytes.saturating_add(entry.text.len() as u64);
    }
    Ok(raw_total_bytes)
}

fn project_logs(
    input: Option<super::ObservedLogsInput>,
    route: &super::AdmittedArtifactRoute,
    bounds: &super::ArtifactBounds,
) -> Result<super::LogsProjection, super::ProjectionError> {
    if !route.supports_logs {
        return Ok(super::LogsProjection::unsupported("logs_unsupported"));
    }
    let Some(logs) = input else {
        return Ok(super::LogsProjection::unavailable("logs_unobserved"));
    };
    let raw_total_bytes = validate_log_entries(&logs.entries)?;
    let total_bytes = logs
        .total_bytes
        .unwrap_or(raw_total_bytes)
        .max(raw_total_bytes);
    let mut is_any_redacted = logs.redacted;
    let mut is_any_truncated = logs.truncated;
    let mut retained_bytes = 0usize;
    let total_entries = logs.entries.len();
    let mut entries = Vec::with_capacity(total_entries.min(bounds.max_log_entries));
    for entry in logs.entries {
        if entries.len() >= bounds.max_log_entries || retained_bytes >= bounds.max_log_bytes {
            is_any_truncated = true;
            break;
        }
        let (clean_text, is_text_redacted) = super::scrub::redact_log_text(&entry.text);
        let is_entry_redacted = entry.redacted || is_text_redacted;
        is_any_redacted |= is_entry_redacted;
        let remaining_budget = bounds.max_log_bytes.saturating_sub(retained_bytes);
        let (kept_text, is_entry_truncated) = if clean_text.len() > remaining_budget {
            let cut = super::scrub::floor_char_boundary(&clean_text, remaining_budget);
            let slice = clean_text.get(..cut).unwrap_or("").to_owned();
            is_any_truncated = true;
            (slice, true)
        } else {
            (clean_text, entry.truncated)
        };
        is_any_truncated |= is_entry_truncated;
        retained_bytes = retained_bytes.saturating_add(kept_text.len());
        entries.push(super::ObservedLogEntry {
            node_id: entry.node_id,
            stream: entry.stream,
            cursor: entry.cursor,
            text: kept_text,
            redacted: is_entry_redacted,
            truncated: is_entry_truncated,
            observed_at_ms: entry.observed_at_ms,
        });
    }
    let retained_entries = entries.len();
    let omitted_entries = total_entries.saturating_sub(retained_entries);
    if omitted_entries > 0 {
        is_any_truncated = true;
    }
    Ok(super::LogsProjection {
        status: "available",
        reason: None,
        redacted: is_any_redacted,
        truncated: is_any_truncated,
        retained_entries,
        omitted_entries,
        retained_bytes,
        total_bytes,
        entries,
    })
}

/// Pure projection of raw provider artifact bytes into the versioned operator
/// response. Fails closed on identity mismatch, malformed structure, or response
/// byte overflow; truncates bounded logs explicitly with `truncated: true`.
pub fn project_artifact(
    raw_bytes: &[u8],
    attempt: &kiln_core::implementation::ImplementationAttempt,
    route: &super::AdmittedArtifactRoute,
    now_ms: u64,
    bounds: &super::ArtifactBounds,
) -> Result<super::ExecutionArtifactsView, super::ProjectionError> {
    let record: super::ExecutionArtifactRecord =
        serde_json::from_slice(raw_bytes).map_err(|_| super::ProjectionError::Malformed)?;
    if record.schema != super::ARTIFACT_SCHEMA || record.observed_at_ms == 0 {
        return Err(super::ProjectionError::Malformed);
    }
    if record.work_identity != attempt.work_identity
        || record.attempt_identity != attempt.identity
        || record.fence != attempt.fence
        || attempt.workflow.as_ref() != Some(&record.execution)
    {
        return Err(super::ProjectionError::IdentityMismatch);
    }
    if let Some(state) = &record.execution_state
        && (!super::gate::safe_label(state, super::MAX_PROVIDER_TOKEN_BYTES)
            || !state
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'))
    {
        return Err(super::ProjectionError::Malformed);
    }
    let age_ms = now_ms.checked_sub(record.observed_at_ms);
    let freshness = match age_ms {
        Some(age) if age <= bounds.freshness_window_ms => "fresh",
        _ => "stale",
    };
    let graph = project_graph(record.graph, route, bounds)?;
    let logs = project_logs(record.logs, route, bounds)?;
    let view = super::ExecutionArtifactsView {
        schema: super::OBSERVATION_SCHEMA,
        status: "available",
        reason: None,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        work_identity: attempt.work_identity.clone(),
        execution: Some(record.execution),
        execution_state: record.execution_state,
        observed_at_ms: Some(record.observed_at_ms),
        evaluated_at_ms: now_ms,
        freshness,
        age_ms,
        freshness_window_ms: bounds.freshness_window_ms,
        source: "admitted_execution_artifact",
        graph,
        logs,
        non_claims: super::NON_CLAIMS,
    };
    let encoded_len = serde_json::to_vec(&view)
        .map(|bytes| bytes.len())
        .map_err(|_| super::ProjectionError::Malformed)?;
    if encoded_len > super::MAX_RESPONSE_BYTES {
        return Err(super::ProjectionError::Oversized);
    }
    Ok(view)
}

pub(super) struct UnobservedSpec<'a> {
    pub(super) attempt: &'a kiln_core::implementation::ImplementationAttempt,
    pub(super) status: &'static str,
    pub(super) reason: &'static str,
    pub(super) execution: Option<kiln_core::types::ExternalRef>,
    pub(super) now_ms: u64,
    pub(super) freshness_window_ms: u64,
}

pub(super) fn unconfigured_or_unobserved_view(
    spec: UnobservedSpec<'_>,
) -> super::ExecutionArtifactsView {
    let (graph, logs) = if spec.status == "unsupported" {
        (
            super::GraphProjection::unsupported(spec.reason),
            super::LogsProjection::unsupported(spec.reason),
        )
    } else {
        (
            super::GraphProjection::unavailable(spec.reason),
            super::LogsProjection::unavailable(spec.reason),
        )
    };
    super::ExecutionArtifactsView {
        schema: super::OBSERVATION_SCHEMA,
        status: spec.status,
        reason: Some(spec.reason),
        attempt: spec.attempt.identity.clone(),
        fence: spec.attempt.fence,
        work_identity: spec.attempt.work_identity.clone(),
        execution: spec.execution,
        execution_state: None,
        observed_at_ms: None,
        evaluated_at_ms: spec.now_ms,
        freshness: "unknown",
        age_ms: None,
        freshness_window_ms: spec.freshness_window_ms,
        source: "admitted_execution_artifact",
        graph,
        logs,
        non_claims: super::NON_CLAIMS,
    }
}
