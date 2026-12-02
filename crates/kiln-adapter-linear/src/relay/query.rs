//! GraphQL issue lookup encoding/decoding and workflow state resolution.

const LINEAR_ISSUE_LOOKUP_QUERY: &str = r#"query KilnLinearIssueLookup($id: String!) {
  issue(id: $id) {
    id
    identifier
    labelIds
    team {
      states {
        nodes {
          id
          name
        }
      }
    }
  }
}"#;

/// One Linear workflow state entry returned by an issue lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearWorkflowState {
    pub id: String,
    pub name: String,
}

/// Result of resolving a Linear issue identifier (`ENG-123`) before applying mutations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinearIssueLookup {
    pub id: String,
    pub identifier: String,
    pub label_ids: Vec<String>,
    pub team_states: Vec<LinearWorkflowState>,
}

/// Resolve a configured Linear state ID or name against the issue team's workflow states.
pub fn resolve_workflow_state_id(
    configured: &str,
    team_states: &[LinearWorkflowState],
) -> kiln_provider_api::PortResult<String> {
    if let Some(exact_id) = team_states.iter().find(|state| state.id == configured) {
        return Ok(exact_id.id.clone());
    }
    if let Some(by_name) = team_states
        .iter()
        .find(|state| state.name.eq_ignore_ascii_case(configured))
    {
        return Ok(by_name.id.clone());
    }
    Err(crate::domain(
        "linear_mirror_state_not_found",
        "linear_mirror.state",
        "configured Linear workflow state does not exist on the issue team",
    ))
}

/// Build the GraphQL payload to look up one issue by identifier (`ENG-123`).
#[must_use]
pub fn build_issue_lookup_request(identifier: &str) -> serde_json::Value {
    serde_json::json!({
        "query": LINEAR_ISSUE_LOOKUP_QUERY,
        "variables": { "id": identifier },
    })
}

/// Parse one Linear issue lookup GraphQL response.
pub fn parse_issue_lookup_response(
    bytes: &[u8],
) -> kiln_provider_api::PortResult<LinearIssueLookup> {
    let root = super::codec::decode_graphql_envelope(bytes, "lookup")?;
    let obj = super::codec::envelope_object(&root, "lookup")?;
    let issue = obj
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|d| d.get("issue"))
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            crate::domain(
                "linear_mirror_issue_not_found",
                "response.data.issue",
                "Linear issue was not found",
            )
        })?;
    let id = issue
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| crate::rules::verify::bounded_id(s, crate::intake::MAX_ISSUE_ID_BYTES))
        .ok_or_else(|| {
            crate::domain(
                "linear_mirror_issue_id",
                "response.data.issue.id",
                "Linear issue lookup returned missing or malformed id",
            )
        })?
        .to_owned();
    let identifier = issue
        .get("identifier")
        .and_then(serde_json::Value::as_str)
        .filter(|s| crate::valid_linear_identifier(s))
        .ok_or_else(|| {
            crate::domain(
                "linear_mirror_identifier",
                "response.data.issue.identifier",
                "Linear issue lookup returned missing or malformed identifier",
            )
        })?
        .to_owned();
    Ok(LinearIssueLookup {
        id,
        identifier,
        label_ids: extract_label_ids(issue),
        team_states: extract_team_states(issue),
    })
}

fn extract_label_ids(issue: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let mut label_ids = Vec::with_capacity(100);
    if let Some(arr) = issue.get("labelIds").and_then(serde_json::Value::as_array) {
        for item in arr.iter().take(100) {
            if let Some(label_id) = item
                .as_str()
                .filter(|s| crate::rules::verify::bounded_id(s, super::MAX_MIRROR_STATE_BYTES))
            {
                label_ids.push(label_id.to_owned());
            }
        }
    }
    label_ids
}

fn extract_team_states(
    issue: &serde_json::Map<String, serde_json::Value>,
) -> Vec<LinearWorkflowState> {
    let mut team_states = Vec::with_capacity(super::MAX_TEAM_STATES);
    if let Some(nodes) = issue
        .get("team")
        .and_then(serde_json::Value::as_object)
        .and_then(|t| t.get("states"))
        .and_then(serde_json::Value::as_object)
        .and_then(|s| s.get("nodes"))
        .and_then(serde_json::Value::as_array)
    {
        for node in nodes.iter().take(super::MAX_TEAM_STATES) {
            if let (Some(state_id), Some(state_name)) = (
                node.get("id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| crate::rules::verify::bounded_id(s, super::MAX_MIRROR_STATE_BYTES)),
                node.get("name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| crate::rules::verify::valid_filter_value(s)),
            ) {
                team_states.push(LinearWorkflowState {
                    id: state_id.to_owned(),
                    name: state_name.to_owned(),
                });
            }
        }
    }
    team_states
}
