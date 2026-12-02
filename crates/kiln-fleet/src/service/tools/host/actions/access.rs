//! Workload identity, API token, and pull-request approval request builders.

pub(super) fn build_id_token(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let mut body = serde_json::json!({
        "audience": super::require_str(arguments, "kiln_id_token", "audience")?,
        "repository": super::require_str(arguments, "kiln_id_token", "repository")?,
        "revision": super::require_str(arguments, "kiln_id_token", "revision")?,
        "branch": super::require_str(arguments, "kiln_id_token", "branch")?,
        "candidate_id": super::require_str(arguments, "kiln_id_token", "candidate_id")?,
    });
    if let Some(object) = body.as_object_mut() {
        insert_id_token_fields(arguments, object)?;
        if let Some(raw_caps) = arguments.get("requested_capabilities") {
            let caps = parse_requested_capabilities(raw_caps)?;
            object.insert(
                "requested_capabilities".into(),
                serde_json::Value::Array(caps),
            );
        }
    }
    Ok(super::json_post(
        "/v1/workload-identity/token".to_owned(),
        body,
    ))
}

fn insert_id_token_fields(
    arguments: &serde_json::Value,
    object: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    if let Some(raw_format) = arguments.get("format") {
        let format = raw_format
            .as_str()
            .ok_or("kiln_id_token format must be a string")?;
        if !matches!(format, "oidc_jwt" | "ucan") {
            return Err("kiln_id_token format must be oidc_jwt or ucan".to_owned());
        }
        object.insert("format".into(), serde_json::json!(format));
    }
    for key in ["attempt_id", "actor"] {
        if let Some(raw_value) = arguments.get(key) {
            let value = raw_value
                .as_str()
                .ok_or_else(|| format!("kiln_id_token {key} must be a string"))?;
            object.insert(key.into(), serde_json::json!(value));
        }
    }
    for key in ["fence", "requested_ttl_secs"] {
        if let Some(raw_value) = arguments.get(key) {
            let value = raw_value
                .as_u64()
                .ok_or_else(|| format!("kiln_id_token {key} must be an integer"))?;
            object.insert(key.into(), serde_json::json!(value));
        }
    }
    if let Some(raw_pr) = arguments.get("is_pull_request") {
        let is_pr = raw_pr
            .as_bool()
            .ok_or("kiln_id_token is_pull_request must be a boolean")?;
        object.insert("is_pull_request".into(), serde_json::json!(is_pr));
    }
    Ok(())
}

fn parse_requested_capabilities(
    raw_caps: &serde_json::Value,
) -> Result<Vec<serde_json::Value>, String> {
    let caps = raw_caps
        .as_array()
        .ok_or("kiln_id_token requested_capabilities must be an array")?;
    for cap in caps {
        let is_valid = cap
            .get("with")
            .and_then(serde_json::Value::as_str)
            .is_some()
            && cap.get("can").and_then(serde_json::Value::as_str).is_some();
        if !is_valid {
            return Err(
                "kiln_id_token requested_capabilities entries need string with and can".to_owned(),
            );
        }
    }
    Ok(caps.clone())
}

pub(super) fn build_token_create(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let mut body = serde_json::json!({
        "label": super::require_str(arguments, "kiln_token_create", "label")?,
    });
    if let Some(object) = body.as_object_mut() {
        if let Some(raw_owner) = arguments.get("owner") {
            let owner = raw_owner
                .as_str()
                .ok_or("kiln_token_create owner must be a string")?;
            object.insert("owner".into(), serde_json::json!(owner));
        }
        if let Some(raw_role) = arguments.get("role") {
            let role = raw_role
                .as_str()
                .ok_or("kiln_token_create role must be a string")?;
            if !matches!(role, "admin" | "repo_writer" | "pr_author" | "read_only") {
                return Err(
                    "kiln_token_create role must be admin, repo_writer, pr_author, or read_only"
                        .to_owned(),
                );
            }
            object.insert("role".into(), serde_json::json!(role));
        }
        if let Some(raw_repos) = arguments.get("allowed_repos") {
            let repos = raw_repos
                .as_array()
                .ok_or("kiln_token_create allowed_repos must be an array")?;
            if !repos.iter().all(serde_json::Value::is_string) {
                return Err("kiln_token_create allowed_repos entries must be strings".to_owned());
            }
            object.insert("allowed_repos".into(), serde_json::json!(repos));
        }
        if let Some(raw_ttl) = arguments.get("ttl_secs") {
            let ttl = raw_ttl
                .as_u64()
                .ok_or("kiln_token_create ttl_secs must be an integer")?;
            object.insert("ttl_secs".into(), serde_json::json!(ttl));
        }
    }
    Ok(super::json_post("/v1/tokens".to_owned(), body))
}

pub(super) fn build_token_revoke(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let token_id = super::super::codec::valid_path_id(
        &super::require_str(arguments, "kiln_token_revoke", "token_id")?,
        "token_id",
    )?;
    Ok(super::json_post(
        format!("/v1/tokens/{token_id}/revoke"),
        serde_json::json!({}),
    ))
}

pub(super) fn build_approve_pr(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let approval_id = super::super::codec::valid_path_id(
        &super::require_str(arguments, "kiln_approve_pr", "approval_id")?,
        "approval_id",
    )?;
    let expected = optional_checked_str(
        arguments,
        "expected_candidate_id",
        "kiln_approve_pr expected_candidate_id must be a string",
    )?;
    let candidate = optional_checked_str(
        arguments,
        "candidate_id",
        "kiln_approve_pr candidate_id must be a string",
    )?;
    if expected.is_none() && candidate.is_none() {
        return Err(
            "kiln_approve_pr needs a string expected_candidate_id or candidate_id".to_owned(),
        );
    }
    let mut body = serde_json::json!({});
    if let Some(object) = body.as_object_mut() {
        if let Some(expected_id) = expected {
            object.insert(
                "expected_candidate_id".into(),
                serde_json::json!(expected_id),
            );
        }
        if let Some(candidate_id) = candidate {
            object.insert("candidate_id".into(), serde_json::json!(candidate_id));
        }
        insert_approve_metadata(arguments, object)?;
    }
    Ok(super::json_post(
        format!("/v1/approvals/{approval_id}/approve"),
        body,
    ))
}

fn optional_checked_str<'a>(
    arguments: &'a serde_json::Value,
    key: &str,
    error_message: &str,
) -> Result<Option<&'a str>, String> {
    match arguments.get(key) {
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| error_message.to_owned()),
        None => Ok(None),
    }
}

fn insert_approve_metadata(
    arguments: &serde_json::Value,
    object: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    if let Some(raw_approve) = arguments.get("approve") {
        let is_approved = raw_approve
            .as_bool()
            .ok_or("kiln_approve_pr approve must be a boolean")?;
        object.insert("approve".into(), serde_json::json!(is_approved));
    }
    for key in ["reason", "repository", "revision", "author"] {
        if let Some(raw_value) = arguments.get(key) {
            let value = raw_value
                .as_str()
                .ok_or_else(|| format!("kiln_approve_pr {key} must be a string"))?;
            object.insert(key.into(), serde_json::json!(value));
        }
    }
    if let Some(raw_pr) = arguments.get("pull_request_number") {
        let pr_num = raw_pr
            .as_u64()
            .ok_or("kiln_approve_pr pull_request_number must be an integer")?;
        object.insert("pull_request_number".into(), serde_json::json!(pr_num));
    }
    if let Some(raw_assoc) = arguments.get("association") {
        let assoc = raw_assoc
            .as_str()
            .ok_or("kiln_approve_pr association must be a string")?;
        if !matches!(
            assoc,
            "owner" | "member" | "collaborator" | "contributor" | "first_time_contributor" | "none"
        ) {
            return Err(
                "kiln_approve_pr association must be owner, member, collaborator, contributor, first_time_contributor, or none"
                    .to_owned(),
            );
        }
        object.insert("association".into(), serde_json::json!(assoc));
    }
    Ok(())
}
