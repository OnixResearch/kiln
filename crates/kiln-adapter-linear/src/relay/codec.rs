//! GraphQL mutation request builders, response parsers, and envelope validation.

const LINEAR_ISSUE_UPDATE_MUTATION: &str = r#"mutation KilnLinearIssueUpdate($id: String!, $input: IssueUpdateInput!) {
  issueUpdate(id: $id, input: $input) {
    success
    issue {
      id
      identifier
    }
  }
}"#;

const LINEAR_COMMENT_CREATE_MUTATION: &str = r#"mutation KilnLinearCommentCreate($input: CommentCreateInput!) {
  commentCreate(input: $input) {
    success
    comment {
      id
    }
  }
}"#;

/// Build the GraphQL payload for `issueUpdate`.
#[must_use]
pub fn build_issue_update_request(
    issue_id: &str,
    state_id: Option<&str>,
    label_ids: Option<&[String]>,
) -> serde_json::Value {
    let mut input = serde_json::Map::new();
    if let Some(state_id) = state_id {
        input.insert("stateId".to_owned(), serde_json::json!(state_id));
    }
    if let Some(label_ids) = label_ids {
        input.insert("labelIds".to_owned(), serde_json::json!(label_ids));
    }
    serde_json::json!({
        "query": LINEAR_ISSUE_UPDATE_MUTATION,
        "variables": {
            "id": issue_id,
            "input": serde_json::Value::Object(input),
        },
    })
}

/// Parse one `issueUpdate` GraphQL response.
pub fn parse_issue_update_response(bytes: &[u8]) -> kiln_provider_api::PortResult<()> {
    let root = decode_graphql_envelope(bytes, "issueUpdate")?;
    let obj = envelope_object(&root, "issueUpdate")?;
    let is_success = obj
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|d| d.get("issueUpdate"))
        .and_then(serde_json::Value::as_object)
        .and_then(|u| u.get("success"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !is_success {
        return Err(crate::domain(
            "linear_mirror_update_failed",
            "response.data.issueUpdate.success",
            "Linear issueUpdate mutation did not succeed",
        ));
    }
    Ok(())
}

/// Build the GraphQL payload for `commentCreate`.
#[must_use]
pub fn build_comment_create_request(issue_id: &str, body: &str) -> serde_json::Value {
    serde_json::json!({
        "query": LINEAR_COMMENT_CREATE_MUTATION,
        "variables": {
            "input": {
                "issueId": issue_id,
                "body": body,
            },
        },
    })
}

/// Parse one `commentCreate` GraphQL response and return the created comment ID.
pub fn parse_comment_create_response(bytes: &[u8]) -> kiln_provider_api::PortResult<String> {
    let root = decode_graphql_envelope(bytes, "commentCreate")?;
    let obj = envelope_object(&root, "commentCreate")?;
    let comment_create = obj
        .get("data")
        .and_then(serde_json::Value::as_object)
        .and_then(|d| d.get("commentCreate"))
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            crate::domain(
                "linear_mirror_comment_failed",
                "response.data.commentCreate",
                "Linear commentCreate payload is missing",
            )
        })?;
    if comment_create
        .get("success")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err(crate::domain(
            "linear_mirror_comment_failed",
            "response.data.commentCreate.success",
            "Linear commentCreate mutation did not succeed",
        ));
    }
    let comment_id = comment_create
        .get("comment")
        .and_then(serde_json::Value::as_object)
        .and_then(|c| c.get("id"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| crate::rules::verify::bounded_id(s, crate::intake::MAX_ISSUE_ID_BYTES))
        .unwrap_or("comment-created")
        .to_owned();
    Ok(comment_id)
}

pub(super) fn decode_graphql_envelope(
    bytes: &[u8],
    operation: &str,
) -> kiln_provider_api::PortResult<serde_json::Value> {
    if bytes.is_empty() || bytes.len() > crate::intake::MAX_RESPONSE_BYTES {
        return Err(crate::domain(
            "linear_mirror_response_bound",
            "response",
            &format!("Linear {operation} response is empty or exceeds bound"),
        ));
    }
    serde_json::from_slice(bytes).map_err(|_| {
        crate::domain(
            "linear_mirror_response_json",
            "response",
            &format!("Linear {operation} response is not valid JSON"),
        )
    })
}

pub(super) fn envelope_object<'a>(
    root: &'a serde_json::Value,
    operation: &str,
) -> kiln_provider_api::PortResult<&'a serde_json::Map<String, serde_json::Value>> {
    let obj = root.as_object().ok_or_else(|| {
        crate::domain(
            "linear_mirror_response_shape",
            "response",
            &format!("Linear {operation} response must be a JSON object"),
        )
    })?;
    crate::intake::decode::check_graphql_errors(obj)?;
    Ok(obj)
}
