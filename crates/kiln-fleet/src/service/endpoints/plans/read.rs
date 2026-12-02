//! Cairn change listing and detail inspection endpoints.

struct CairnListQuery {
    repository: Option<String>,
    is_include_archived: bool,
}

struct CairnDetailQuery {
    repository: String,
    change_id: String,
    is_archived: bool,
}

fn parse_cairn_bool(value: &str, name: &str) -> Result<bool, crate::gateway::core::ReplyErr> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{name} must be true or false"),
        )),
    }
}

fn parse_cairn_list_query(
    query: Option<&str>,
) -> Result<CairnListQuery, crate::gateway::core::ReplyErr> {
    let mut repository: Option<String> = None;
    let mut is_include_archived = false;
    let mut has_seen_archived = false;
    let Some(raw) = query else {
        return Ok(CairnListQuery {
            repository,
            is_include_archived,
        });
    };
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "repository" if repository.is_none() => {
                repository = Some(crate::gateway::core::diag::decode_query_repo(value)?);
            }
            "include_archived" if !has_seen_archived => {
                has_seen_archived = true;
                is_include_archived = parse_cairn_bool(value, "include_archived")?;
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    Ok(CairnListQuery {
        repository,
        is_include_archived,
    })
}

fn parse_cairn_detail_query(
    query: Option<&str>,
) -> Result<CairnDetailQuery, crate::gateway::core::ReplyErr> {
    let raw = query.ok_or_else(|| {
        crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "missing required `repository` query parameter",
        )
    })?;
    let mut repository: Option<String> = None;
    let mut change_id: Option<String> = None;
    let mut is_archived = false;
    let mut has_seen_archived = false;
    for pair in raw.split('&').filter(|part| !part.is_empty()) {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "malformed query parameter",
            ));
        };
        match key {
            "repository" if repository.is_none() => {
                repository = Some(crate::gateway::core::diag::decode_query_repo(value)?);
            }
            "change" if change_id.is_none() => {
                let valid = crate::cairn_lifecycle::validate_change_id(value)
                    .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
                change_id = Some(valid);
            }
            "archived" if !has_seen_archived => {
                has_seen_archived = true;
                is_archived = parse_cairn_bool(value, "archived")?;
            }
            _ => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "fleet_query",
                    format!("duplicate or unknown query parameter `{key}`"),
                ));
            }
        }
    }
    let repository = repository.ok_or_else(|| {
        crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "missing required `repository` query parameter",
        )
    })?;
    let change_id = change_id.ok_or_else(|| {
        crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "missing required `change` query parameter",
        )
    })?;
    Ok(CairnDetailQuery {
        repository,
        change_id,
        is_archived,
    })
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn cairn_changes(
        &self,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        let parsed = parse_cairn_list_query(request.query.as_deref())?;
        let projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let (changes, repositories) = crate::cairn_lifecycle::list_changes(
            &projects,
            parsed.repository.as_deref(),
            parsed.is_include_archived,
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let payload = serde_json::json!({
            "changes": changes,
            "repositories": repositories,
        });
        let etag = crate::gateway::core::diag::compute_json_etag("cairn", 0, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn cairn_detail(
        &self,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        let parsed = parse_cairn_detail_query(query)?;
        let project = self
            .projects
            .get(&parsed.repository)
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let detail =
            crate::cairn_lifecycle::get_detail(&project, &parsed.change_id, parsed.is_archived)
                .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        Ok(crate::http::Response::new(200, serde_json::json!(detail)))
    }
}
