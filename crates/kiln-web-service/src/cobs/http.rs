//! Read-only HTTP browser routing and detail endpoint for native Onix COB observations.

#[derive(Debug)]
pub struct Browser {
    profile: Option<super::Profile>,
}

pub(super) struct ParsedQuery {
    pub(super) is_detail: bool,
    pub(super) repository: String,
    pub(super) type_name: String,
    pub(super) values: std::collections::BTreeMap<String, String>,
}

impl Browser {
    pub fn new(profile: Option<super::Profile>) -> Result<Self, String> {
        if let Some(profile) = &profile {
            profile.admit()?;
        }
        Ok(Self { profile })
    }

    // r[impl kiln.dashboard.cobs.read] r[impl kiln.dashboard.cobs.authority]
    pub fn response(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> crate::engine::ApiResponse {
        let result = self.read(method, target, body, role);
        match result {
            Ok(response) if response.body.len() <= super::MAX_RESPONSE_BYTES => response,
            Ok(_) | Err(_) => crate::engine::ApiResponse {
                status: 503,
                content_type: "application/json",
                body: br#"{"code":"cob_read_unavailable","message":"COB read exceeded its bounds or is unavailable"}"#.to_vec(),
                download_name: None,
                headers: Vec::new(),
            },
        }
    }

    fn read(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> Result<crate::engine::ApiResponse, String> {
        if role == crate::engine::Role::Worker {
            return crate::engine::api::error(403, "worker_scope");
        }
        if method != "GET" {
            return crate::engine::api::error(405, "cobs_read_only");
        }
        if !body.is_empty() {
            return crate::engine::api::error(400, "unexpected_body");
        }
        let parsed = match parse_query(target) {
            Ok(parsed) => parsed,
            Err(response) => return response,
        };
        let Some(profile) = &self.profile else {
            return unconfigured_response(&parsed);
        };
        if !parsed.repository.is_empty()
            && !profile
                .repositories
                .iter()
                .any(|row| row.id == parsed.repository)
        {
            return crate::engine::api::error(404, "cob_repository_missing");
        }
        if parsed.is_detail {
            return read_detail(profile, &parsed);
        }
        super::page::read_list(profile, &parsed)
    }
}

fn unconfigured_response(parsed: &ParsedQuery) -> Result<crate::engine::ApiResponse, String> {
    if parsed.is_detail || !parsed.repository.is_empty() {
        return crate::engine::api::error(404, "cob_repository_missing");
    }
    crate::engine::api::json_response(
        200,
        serde_json::json!({
            "configured": false,
            "complete": true,
            "repositories": [],
            "sources": [],
            "types": super::types(),
            "objects": [],
            "total": 0,
            "next_cursor": null,
            "non_claims": super::NON_CLAIMS,
        }),
    )
}

fn parse_query(target: &str) -> Result<ParsedQuery, Result<crate::engine::ApiResponse, String>> {
    let (path, parameters) = match crate::engine::api::query(target) {
        Ok(value) => value,
        Err(()) => return Err(crate::engine::api::error(400, "query_invalid")),
    };
    let is_detail = path == "/api/cobs/object";
    if path != "/api/cobs" && !is_detail {
        return Err(crate::engine::api::error(404, "route_missing"));
    }
    let allowed: &[&str] = if is_detail {
        &["repository", "type", "object"]
    } else {
        &["repository", "type", "q", "limit", "cursor"]
    };
    if parameters.len() > allowed.len() || parameters.keys().any(|key| !allowed.contains(key)) {
        return Err(crate::engine::api::error(400, "query_invalid"));
    }
    let mut values = std::collections::BTreeMap::new();
    for (key, value) in parameters {
        if values.len() >= allowed.len() {
            return Err(crate::engine::api::error(400, "query_invalid"));
        }
        match crate::engine::api::decoded(value) {
            Ok(decoded)
                if decoded.len() <= super::MAX_QUERY_BYTES
                    && !decoded.chars().any(char::is_control) =>
            {
                values.insert(key.to_owned(), decoded);
            }
            Ok(_) | Err(()) => return Err(crate::engine::api::error(400, "query_invalid")),
        }
    }
    let repository = values
        .get("repository")
        .cloned()
        .unwrap_or_else(String::new);
    let type_name = values.get("type").cloned().unwrap_or_else(String::new);
    if !type_name.is_empty() && !super::supported_type(&type_name) {
        return Err(crate::engine::api::error(400, "cob_type_invalid"));
    }
    if !repository.is_empty() && !crate::profile::identifier(&repository) {
        return Err(crate::engine::api::error(400, "repository_invalid"));
    }
    Ok(ParsedQuery {
        is_detail,
        repository,
        type_name,
        values,
    })
}

fn read_detail(
    profile: &super::Profile,
    parsed: &ParsedQuery,
) -> Result<crate::engine::ApiResponse, String> {
    let object = parsed.values.get("object").map_or("", String::as_str);
    if parsed.repository.is_empty() || parsed.type_name.is_empty() || !super::git::is_oid(object) {
        return crate::engine::api::error(400, "cob_selection_invalid");
    }
    let policy = profile
        .repositories
        .iter()
        .find(|row| row.id == parsed.repository)
        .ok_or("admitted COB repository missing")?;
    match super::trace::detail(policy, &parsed.type_name, object) {
        Ok(Some(value)) => crate::engine::api::json_response(
            200,
            serde_json::json!({"object": value, "non_claims": super::NON_CLAIMS}),
        ),
        Ok(None) => crate::engine::api::error(404, "cob_object_missing"),
        Err(()) => crate::engine::api::error(503, "cob_store_unavailable"),
    }
}
