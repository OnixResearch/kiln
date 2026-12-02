//! Parsers for workload identity and API token commands.

#[derive(Debug)]
struct ScannedIdToken {
    flags: super::super::args::Flags,
    is_pull_request: bool,
    capabilities: Vec<serde_json::Value>,
}

pub(in crate::service::cmd) fn parse_tokens(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let parsed = super::super::args::flags(arguments, &[], &["--server"])?;
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "GET",
        path: "/v1/tokens".to_owned(),
        body: None,
    })
}

pub(in crate::service::cmd) fn parse_id_token(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let scanned = scan_id_token_args(arguments)?;
    let body = build_id_token_body(&scanned)?;
    Ok(super::super::args::ParsedRequest {
        server: scanned.flags.get("--server").cloned(),
        method: "POST",
        path: "/v1/workload-identity/token".to_owned(),
        body: Some(body),
    })
}

fn build_id_token_body(
    scanned: &ScannedIdToken,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let parsed = &scanned.flags;
    let format = parsed.get("--format").map_or("oidc_jwt", String::as_str);
    if !matches!(format, "oidc_jwt" | "ucan") {
        return Err(super::super::args::Usage(
            "--format must be oidc_jwt or ucan".into(),
        ));
    }
    let mut body = serde_json::json!({
        "audience": super::super::args::required(parsed, "--audience")?,
        "format": format,
        "repository": super::super::args::required(parsed, "--repo")?,
        "revision": super::super::args::required(parsed, "--rev")?,
        "branch": super::super::args::required(parsed, "--branch")?,
        "candidate_id": super::super::args::required(parsed, "--candidate")?,
        "is_pull_request": scanned.is_pull_request,
    });
    super::super::args::insert_number(&mut body, parsed, "--fence", "fence")?;
    super::super::args::insert_number(&mut body, parsed, "--ttl", "requested_ttl_secs")?;
    if let Some(object) = body.as_object_mut() {
        if let Some(actor) = parsed.get("--actor") {
            object.insert("actor".into(), serde_json::json!(actor));
        }
        if let Some(attempt) = parsed.get("--attempt") {
            object.insert("attempt_id".into(), serde_json::json!(attempt));
        }
        if !scanned.capabilities.is_empty() {
            object.insert(
                "requested_capabilities".into(),
                serde_json::json!(scanned.capabilities),
            );
        }
    }
    Ok(body)
}

fn parse_capability_arg(raw: &str) -> Result<serde_json::Value, super::super::args::Usage> {
    let Some((with, can)) = raw.split_once('=') else {
        return Err(super::super::args::Usage(
            "--cap must be formatted as WITH=CAN".into(),
        ));
    };
    if with.trim().is_empty() || can.trim().is_empty() {
        return Err(super::super::args::Usage(
            "--cap must have non-empty WITH and CAN".into(),
        ));
    }
    Ok(serde_json::json!({ "with": with, "can": can }))
}

fn scan_id_token_args(arguments: &[String]) -> Result<ScannedIdToken, super::super::args::Usage> {
    const VALUE_FLAGS: &[&str] = &[
        "--audience",
        "--repo",
        "--rev",
        "--branch",
        "--candidate",
        "--format",
        "--ttl",
        "--actor",
        "--fence",
        "--attempt",
        "--server",
    ];
    let mut parsed = super::super::args::Flags::new();
    let mut is_pull_request = false;
    let mut capabilities =
        Vec::with_capacity(kiln_fleet_core::workload_identity::MAX_UCAN_CAPABILITIES);
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--pr" => {
                if is_pull_request {
                    return Err(super::super::args::Usage("--pr is repeated".into()));
                }
                is_pull_request = true;
            }
            "--cap" => {
                let raw = iterator.next().ok_or_else(|| {
                    super::super::args::Usage("--cap needs a WITH=CAN value".into())
                })?;
                if capabilities.len() >= kiln_fleet_core::workload_identity::MAX_UCAN_CAPABILITIES {
                    return Err(super::super::args::Usage(format!(
                        "--cap count must not exceed {}",
                        kiln_fleet_core::workload_identity::MAX_UCAN_CAPABILITIES
                    )));
                }
                capabilities.push(parse_capability_arg(raw)?);
            }
            name if VALUE_FLAGS.contains(&name) => {
                super::super::args::insert_unique_flag(&mut parsed, name, &mut iterator)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    Ok(ScannedIdToken {
        flags: parsed,
        is_pull_request,
        capabilities,
    })
}

pub(in crate::service::cmd) fn parse_token_create(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let (parsed, allowed_repos) = scan_token_create_args(arguments)?;
    let label = super::super::args::required(&parsed, "--label")?;
    let owner = super::super::args::required(&parsed, "--owner")?;
    let role = parsed.get("--role").map_or("read_only", String::as_str);
    if !matches!(role, "admin" | "repo_writer" | "pr_author" | "read_only") {
        return Err(super::super::args::Usage(
            "--role must be admin, repo_writer, pr_author, or read_only".into(),
        ));
    }
    let mut body = serde_json::json!({
        "label": label,
        "owner": owner,
        "role": role,
        "allowed_repos": allowed_repos,
    });
    super::super::args::insert_number(&mut body, &parsed, "--ttl-secs", "ttl_secs")?;
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/tokens".to_owned(),
        body: Some(body),
    })
}

fn scan_token_create_args(
    arguments: &[String],
) -> Result<(super::super::args::Flags, Vec<String>), super::super::args::Usage> {
    const VALUE_FLAGS: &[&str] = &["--label", "--owner", "--role", "--ttl-secs", "--server"];
    let mut parsed = super::super::args::Flags::new();
    let mut allowed_repos = Vec::with_capacity(kiln_fleet_core::tokens::MAX_TOKEN_REPOS);
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        match arg.as_str() {
            "--repo" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage("--repo needs a value".into()))?;
                if allowed_repos.len() >= kiln_fleet_core::tokens::MAX_TOKEN_REPOS {
                    return Err(super::super::args::Usage(format!(
                        "--repo count must not exceed {}",
                        kiln_fleet_core::tokens::MAX_TOKEN_REPOS
                    )));
                }
                allowed_repos.push(value.clone());
            }
            name if VALUE_FLAGS.contains(&name) => {
                super::super::args::insert_unique_flag(&mut parsed, name, &mut iterator)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }
    Ok((parsed, allowed_repos))
}

pub(in crate::service::cmd) fn parse_token_revoke(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let mut token_id: Option<String> = None;
    let mut cli_server: Option<String> = None;
    let mut iterator = arguments.iter();
    while let Some(arg) = iterator.next() {
        if arg == "--server" {
            let value = iterator
                .next()
                .ok_or_else(|| super::super::args::Usage("--server needs a value".into()))?;
            if cli_server.replace(value.clone()).is_some() {
                return Err(super::super::args::Usage("--server is repeated".into()));
            }
        } else if arg.starts_with("--") {
            return Err(super::super::args::Usage(format!("unknown argument {arg}")));
        } else if token_id.replace(arg.clone()).is_some() {
            return Err(super::super::args::Usage(format!(
                "unexpected extra argument {arg}"
            )));
        }
    }
    let id = token_id
        .ok_or_else(|| super::super::args::Usage("token-revoke requires <token-id>".into()))?;
    let id = super::super::args::safe_path_id(&id, "<token-id>")?;
    Ok(super::super::args::ParsedRequest {
        server: cli_server,
        method: "POST",
        path: format!("/v1/tokens/{id}/revoke"),
        body: Some(serde_json::json!({})),
    })
}
