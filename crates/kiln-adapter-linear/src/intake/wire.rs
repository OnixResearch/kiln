//! GraphQL query encoding, page decoding, error inspection, and offline snapshot admission.

/// Build the GraphQL JSON request body for one [`super::LinearPollRequest`].
pub fn build_issues_query_request(
    request: &super::LinearPollRequest,
) -> kiln_provider_api::PortResult<serde_json::Value> {
    if request.first == 0 || request.first > super::MAX_POLL_PAGE_SIZE {
        return Err(crate::domain(
            "linear_poll_page_size",
            "poll.first",
            "Linear page size must be in 1..=50",
        ));
    }
    if let Some(cursor) = &request.after
        && (cursor.is_empty()
            || cursor.len() > super::MAX_CURSOR_BYTES
            || cursor.chars().any(char::is_control))
    {
        return Err(crate::domain(
            "linear_poll_cursor",
            "poll.after",
            "Linear pagination cursor is invalid or oversized",
        ));
    }
    let mut filter = serde_json::Map::new();
    let mut team_filter = serde_json::Map::new();
    if let Some(team_id) = &request.team_id {
        team_filter.insert("id".to_owned(), serde_json::json!({ "eq": team_id }));
    }
    if let Some(team_key) = &request.team_key {
        team_filter.insert("key".to_owned(), serde_json::json!({ "eq": team_key }));
    }
    if !team_filter.is_empty() {
        filter.insert("team".to_owned(), serde_json::Value::Object(team_filter));
    }
    if !request.state_types.is_empty() {
        let types: Vec<&str> = request.state_types.iter().map(String::as_str).collect();
        filter.insert(
            "state".to_owned(),
            serde_json::json!({ "type": { "in": types } }),
        );
    }
    let mut variables = serde_json::Map::new();
    variables.insert("first".to_owned(), serde_json::json!(request.first));
    if let Some(cursor) = &request.after {
        variables.insert("after".to_owned(), serde_json::json!(cursor));
    }
    if !filter.is_empty() {
        variables.insert("filter".to_owned(), serde_json::Value::Object(filter));
    }
    Ok(serde_json::json!({
        "query": super::LINEAR_ISSUES_QUERY,
        "variables": serde_json::Value::Object(variables),
    }))
}

/// Parse and validate one Linear GraphQL issues response payload.
pub fn parse_graphql_issues_page(
    bytes: &[u8],
    max_nodes: u8,
) -> kiln_provider_api::PortResult<super::LinearPollPage> {
    let root = decode_json_bytes(
        bytes,
        ("linear_response_bound", "linear_response_json"),
        "response",
        "Linear response",
    )?;
    let object = root.as_object().ok_or_else(|| {
        crate::domain(
            "linear_response_shape",
            "response",
            "Linear GraphQL response must be a JSON object",
        )
    })?;
    super::decode::check_graphql_errors(object)?;
    let issues_obj = object
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|data| data.get("issues"))
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            crate::domain(
                "linear_response_shape",
                "response.data.issues",
                "Linear GraphQL response is missing data.issues",
            )
        })?;
    let nodes = issues_obj
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            crate::domain(
                "linear_response_shape",
                "response.data.issues.nodes",
                "Linear GraphQL response is missing data.issues.nodes array",
            )
        })?;
    if nodes.len() > usize::from(max_nodes) {
        return Err(crate::domain(
            "linear_page_bound",
            "response.data.issues.nodes",
            "Linear GraphQL page exceeds requested page size",
        ));
    }
    let (has_next_page, end_cursor) = parse_page_info(issues_obj)?;
    let mut issues = Vec::with_capacity(nodes.len());
    for node in nodes {
        issues.push(super::decode::parse_issue_node(node)?);
    }
    Ok(super::LinearPollPage {
        issues,
        has_next_page,
        end_cursor,
    })
}

fn parse_page_info(
    issues_obj: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<(bool, Option<String>)> {
    let page_info = issues_obj
        .get("pageInfo")
        .and_then(serde_json::Value::as_object);
    let has_next_page = page_info
        .and_then(|info| info.get("hasNextPage"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let end_cursor = match page_info.and_then(|info| info.get("endCursor")) {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(cursor)) => {
            if cursor.is_empty()
                || cursor.len() > super::MAX_CURSOR_BYTES
                || cursor.chars().any(char::is_control)
            {
                return Err(crate::domain(
                    "linear_cursor_bound",
                    "response.data.issues.pageInfo.endCursor",
                    "Linear pagination endCursor is empty, oversized, or malformed",
                ));
            }
            Some(cursor.clone())
        }
        Some(_) => {
            return Err(crate::domain(
                "linear_cursor_shape",
                "response.data.issues.pageInfo.endCursor",
                "Linear pagination endCursor must be a string or null",
            ));
        }
    };
    if has_next_page && end_cursor.is_none() {
        return Err(crate::domain(
            "linear_cursor_missing",
            "response.data.issues.pageInfo",
            "Linear GraphQL page reports hasNextPage=true without endCursor",
        ));
    }
    Ok((has_next_page, end_cursor))
}

/// Admit one offline Linear snapshot file (`kiln.linear-snapshot.v1` or raw GraphQL issues response).
pub fn admit_linear_snapshot(
    policy: &crate::policy::LinearIntakePolicy,
    sequence: u64,
    bytes: &[u8],
) -> kiln_provider_api::PortResult<super::LinearSnapshotAdmission> {
    policy.validate()?;
    let root = decode_json_bytes(
        bytes,
        ("linear_snapshot_bound", "linear_snapshot_json"),
        "snapshot",
        "Linear snapshot",
    )?;
    let object = root.as_object().ok_or_else(|| {
        crate::domain(
            "linear_snapshot_shape",
            "snapshot",
            "Linear snapshot must be a JSON object",
        )
    })?;
    super::decode::check_graphql_errors(object)?;
    let nodes = extract_snapshot_nodes(object)?;
    if nodes.len() > super::MAX_POLL_RECORDS {
        return Err(crate::domain(
            "linear_snapshot_record_bound",
            "snapshot.issues",
            "Linear snapshot exceeds maximum record bound",
        ));
    }
    let mut parsed = Vec::with_capacity(nodes.len());
    let mut seen_identifiers = std::collections::BTreeSet::new();
    for node in nodes {
        let issue = super::decode::parse_issue_node(node)?;
        if !seen_identifiers.insert(issue.identifier.clone()) {
            return Err(crate::domain(
                "linear_snapshot_duplicate",
                "snapshot.issues",
                "Linear snapshot contains duplicate issue identifier",
            ));
        }
        parsed.push(issue);
    }
    parsed.sort_by(|left, right| left.identifier.cmp(&right.identifier));
    let mut admissions = Vec::with_capacity(parsed.len());
    for issue in &parsed {
        admissions.push(super::classify_and_project(policy, issue, Some(sequence))?);
    }
    Ok(super::LinearSnapshotAdmission { admissions })
}

fn extract_snapshot_nodes(
    object: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<&[serde_json::Value]> {
    if let Some(schema) = object.get("schema").and_then(serde_json::Value::as_str) {
        if schema != super::LINEAR_SNAPSHOT_SCHEMA {
            return Err(crate::domain(
                "linear_snapshot_schema",
                "snapshot.schema",
                "Linear snapshot schema is unsupported",
            ));
        }
        return object
            .get("issues")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                crate::domain(
                    "linear_snapshot_issues",
                    "snapshot.issues",
                    "Linear snapshot is missing issues array",
                )
            });
    }
    if let Some(nodes) = object
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|data| data.get("issues"))
        .and_then(serde_json::Value::as_object)
        .and_then(|issues| issues.get("nodes"))
        .and_then(serde_json::Value::as_array)
    {
        return Ok(nodes.as_slice());
    }
    Err(crate::domain(
        "linear_snapshot_shape",
        "snapshot",
        "Linear snapshot must contain either schema=kiln.linear-snapshot.v1 with issues or GraphQL data.issues.nodes",
    ))
}

pub(crate) fn decode_json_bytes(
    bytes: &[u8],
    codes: (&str, &str),
    field: &str,
    label: &str,
) -> kiln_provider_api::PortResult<serde_json::Value> {
    if bytes.is_empty() || bytes.len() > super::MAX_RESPONSE_BYTES {
        return Err(crate::domain(
            codes.0,
            field,
            &format!("{label} is empty or exceeds its byte bound"),
        ));
    }
    serde_json::from_slice(bytes)
        .map_err(|_| crate::domain(codes.1, field, &format!("{label} is not valid JSON")))
}
