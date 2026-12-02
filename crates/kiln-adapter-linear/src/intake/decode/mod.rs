//! JSON issue node, label, priority, and blocker decoding.

mod relations;

/// Inspect a GraphQL response object for non-empty `errors`.
pub(crate) fn check_graphql_errors(
    object: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<()> {
    let Some(errors_val) = object.get("errors") else {
        return Ok(());
    };
    if errors_val.is_null() {
        return Ok(());
    }
    let errors = errors_val.as_array().ok_or_else(|| {
        crate::domain(
            "linear_graphql_error",
            "response.errors",
            "Linear GraphQL errors field is malformed",
        )
    })?;
    if errors.is_empty() {
        return Ok(());
    }
    let first_msg = errors
        .iter()
        .take(super::MAX_GRAPHQL_ERRORS)
        .filter_map(|err| err.get("message").and_then(serde_json::Value::as_str))
        .next()
        .unwrap_or("Linear GraphQL operation returned an error");
    let sanitized: String = first_msg
        .chars()
        .filter(|ch| !ch.is_control())
        .take(256)
        .collect();
    Err(crate::domain(
        "linear_graphql_error",
        "response.errors",
        &format!("Linear GraphQL error: {sanitized}"),
    ))
}

pub(super) fn parse_issue_node(
    node: &serde_json::Value,
) -> kiln_provider_api::PortResult<super::LinearIssue> {
    let obj = node.as_object().ok_or_else(|| {
        crate::domain(
            "linear_issue_shape",
            "issue",
            "Linear issue node must be a JSON object",
        )
    })?;
    let id = required_string(obj, "id", "issue.id")?;
    let identifier = required_string(obj, "identifier", "issue.identifier")?;
    let title = required_string(obj, "title", "issue.title")?;
    let description = optional_string(obj, "description", "issue.description")?;
    let priority = parse_priority_field(obj.get("priority"))?;
    let updated_at = required_string(obj, "updatedAt", "issue.updatedAt")?;
    let url = optional_string(obj, "url", "issue.url")?;
    let branch_name = optional_string(obj, "branchName", "issue.branchName")?;
    let state = parse_state_object(obj)?;
    let team = parse_team_object(obj.get("team"))?;
    let labels = parse_labels_field(obj.get("labels"))?;
    let blocked_by = relations::parse_blockers(obj)?;

    let issue = super::LinearIssue {
        id,
        identifier,
        title,
        description,
        priority,
        state,
        team,
        labels,
        blocked_by,
        updated_at,
        url,
        branch_name,
    };
    super::verify::validate_issue(&issue)?;
    Ok(issue)
}

fn parse_state_object(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> kiln_provider_api::PortResult<super::LinearState> {
    let state_obj = obj
        .get("state")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            crate::domain(
                "linear_issue_state",
                "issue.state",
                "Linear issue state object is missing",
            )
        })?;
    Ok(super::LinearState {
        name: required_string(state_obj, "name", "issue.state.name")?,
        state_type: required_string(state_obj, "type", "issue.state.type")?,
    })
}

fn parse_team_object(
    value: Option<&serde_json::Value>,
) -> kiln_provider_api::PortResult<Option<super::LinearTeam>> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Object(team_obj)) => Ok(Some(super::LinearTeam {
            id: required_string(team_obj, "id", "issue.team.id")?,
            key: required_string(team_obj, "key", "issue.team.key")?,
        })),
        Some(_) => Err(crate::domain(
            "linear_issue_team",
            "issue.team",
            "Linear issue team must be an object or null",
        )),
    }
}

pub(super) fn required_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    field: &str,
) -> kiln_provider_api::PortResult<String> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            crate::domain(
                "linear_issue_field",
                field,
                &format!("Linear issue field {key} is missing or not a string"),
            )
        })
}

fn optional_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    field: &str,
) -> kiln_provider_api::PortResult<Option<String>> {
    match obj.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(crate::domain(
            "linear_issue_field",
            field,
            &format!("Linear issue field {key} must be a string or null"),
        )),
    }
}

fn parse_priority_field(value: Option<&serde_json::Value>) -> kiln_provider_api::PortResult<u8> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(0),
        Some(serde_json::Value::Number(num)) => parse_priority_number(num),
        Some(_) => Err(crate::domain(
            "linear_issue_priority",
            "issue.priority",
            "Linear issue priority must be a number in 0..=4",
        )),
    }
}

fn parse_priority_number(num: &serde_json::Number) -> kiln_provider_api::PortResult<u8> {
    if let Some(value) = num.as_u64() {
        return u8::try_from(value)
            .ok()
            .filter(|priority| *priority <= 4)
            .ok_or_else(|| {
                crate::domain(
                    "linear_issue_priority",
                    "issue.priority",
                    "Linear issue priority must be in 0..=4",
                )
            });
    }
    let Some(float_val) = num.as_f64() else {
        return Err(crate::domain(
            "linear_issue_priority",
            "issue.priority",
            "Linear issue priority must be in 0..=4",
        ));
    };
    for candidate in 0..=4_u8 {
        if float_val == f64::from(candidate) {
            return Ok(candidate);
        }
    }
    Err(crate::domain(
        "linear_issue_priority",
        "issue.priority",
        "Linear issue priority must be an integer in 0..=4",
    ))
}

fn parse_labels_field(
    value: Option<&serde_json::Value>,
) -> kiln_provider_api::PortResult<Vec<String>> {
    let nodes: &[serde_json::Value] = match value {
        None | Some(serde_json::Value::Null) => return Ok(Vec::new()),
        Some(serde_json::Value::Array(arr)) => arr.as_slice(),
        Some(serde_json::Value::Object(obj)) => obj
            .get("nodes")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .ok_or_else(|| {
                crate::domain(
                    "linear_issue_labels",
                    "issue.labels",
                    "Linear labels object must contain a nodes array",
                )
            })?,
        Some(_) => {
            return Err(crate::domain(
                "linear_issue_labels",
                "issue.labels",
                "Linear labels must be a GraphQL connection or array",
            ));
        }
    };
    if nodes.len() > super::MAX_ISSUE_LABELS {
        return Err(crate::domain(
            "linear_issue_labels",
            "issue.labels",
            "Linear issue labels exceed maximum bound",
        ));
    }
    let mut out = Vec::with_capacity(nodes.len());
    for entry in nodes {
        let name = extract_label_name(entry)?;
        if name.len() > crate::policy::MAX_FILTER_VALUE_BYTES
            || !crate::rules::verify::valid_filter_value(name)
        {
            return Err(crate::domain(
                "linear_issue_labels",
                "issue.labels",
                "Linear label name is empty, oversized, or malformed",
            ));
        }
        out.push(name.to_owned());
    }
    Ok(out)
}

fn extract_label_name(entry: &serde_json::Value) -> kiln_provider_api::PortResult<&str> {
    match entry {
        serde_json::Value::String(s) => Ok(s.as_str()),
        serde_json::Value::Object(o) => o
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                crate::domain(
                    "linear_issue_labels",
                    "issue.labels",
                    "Linear label object is missing name",
                )
            }),
        _ => Err(crate::domain(
            "linear_issue_labels",
            "issue.labels",
            "Linear label entry is malformed",
        )),
    }
}
