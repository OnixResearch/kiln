struct SeenSets {
    ids: alloc::collections::BTreeSet<&'static str>,
    routes: alloc::collections::BTreeSet<(&'static str, &'static str)>,
    mcp_tools: alloc::collections::BTreeSet<&'static str>,
}

/// Validate a slice of [`super::model::FleetRpcSpec`] entries for structural integrity and uniqueness.
pub fn validate_rpc_registry(
    specs: &[super::model::FleetRpcSpec],
) -> Result<(), alloc::string::String> {
    if specs.len() > super::model::MAX_FLEET_RPCS {
        return Err(alloc::format!(
            "registry length {} exceeds maximum {}",
            specs.len(),
            super::model::MAX_FLEET_RPCS,
        ));
    }

    let mut seen = SeenSets {
        ids: alloc::collections::BTreeSet::new(),
        routes: alloc::collections::BTreeSet::new(),
        mcp_tools: alloc::collections::BTreeSet::new(),
    };

    for spec in specs {
        validate_spec_entry(spec, &mut seen)?;
    }

    Ok(())
}

fn validate_spec_entry(
    spec: &super::model::FleetRpcSpec,
    seen: &mut SeenSets,
) -> Result<(), alloc::string::String> {
    validate_id(spec.id)?;
    if !seen.ids.insert(spec.id) {
        return Err(alloc::format!("duplicate rpc id `{}`", spec.id));
    }

    let has_params = validate_template_path(spec)?;
    if !seen.routes.insert((spec.method.as_str(), spec.path)) {
        return Err(alloc::format!(
            "duplicate rpc route `{} {}`",
            spec.method.as_str(),
            spec.path
        ));
    }

    validate_authority_route(spec)?;
    validate_get_access(spec)?;
    validate_proxy_policy(spec, has_params)?;
    validate_optional_surfaces(spec, &mut seen.mcp_tools)
}

fn validate_authority_route(
    spec: &super::model::FleetRpcSpec,
) -> Result<(), alloc::string::String> {
    let expected_authority = alloc::format!("{} {}", spec.method.as_str(), spec.path);
    if spec.authority_route != expected_authority {
        return Err(alloc::format!(
            "rpc `{}` authority_route `{}` does not match `{expected_authority}`",
            spec.id,
            spec.authority_route
        ));
    }
    Ok(())
}

fn validate_get_access(spec: &super::model::FleetRpcSpec) -> Result<(), alloc::string::String> {
    if spec.method != super::model::HttpMethod::Get {
        return Ok(());
    }
    match spec.access {
        super::model::AccessTier::PublicRead => Ok(()),
        super::model::AccessTier::OperatorWrite if spec.path.starts_with("/v1/placement/") => {
            Ok(())
        }
        super::model::AccessTier::PeerWrite | super::model::AccessTier::OperatorWrite => {
            Err(alloc::format!(
                "GET rpc `{}` cannot use write access tier {:?}",
                spec.id,
                spec.access
            ))
        }
    }
}

fn validate_proxy_policy(
    spec: &super::model::FleetRpcSpec,
    has_params: bool,
) -> Result<(), alloc::string::String> {
    match (spec.web_proxy, has_params) {
        (super::model::WebProxyPolicy::Denied, _)
        | (super::model::WebProxyPolicy::ExactPath, false)
        | (super::model::WebProxyPolicy::Parameterized, true) => Ok(()),
        (super::model::WebProxyPolicy::ExactPath, true) => Err(alloc::format!(
            "rpc `{}` uses ExactPath proxy policy on parameterized path `{}`",
            spec.id,
            spec.path
        )),
        (super::model::WebProxyPolicy::Parameterized, false) => Err(alloc::format!(
            "rpc `{}` uses Parameterized proxy policy on exact path `{}`",
            spec.id,
            spec.path
        )),
    }
}

fn validate_optional_surfaces(
    spec: &super::model::FleetRpcSpec,
    seen_mcp_tools: &mut alloc::collections::BTreeSet<&'static str>,
) -> Result<(), alloc::string::String> {
    if let Some(cli) = spec.cli_command {
        validate_cli_command(cli, spec.id)?;
    }

    if let Some(tool) = spec.mcp_tool {
        validate_mcp_tool(tool, spec.id)?;
        if !seen_mcp_tools.insert(tool) {
            return Err(alloc::format!("duplicate mcp_tool `{tool}`"));
        }
    }
    Ok(())
}

fn validate_lower_ascii_field(
    value: &str,
    max_bytes: usize,
    require_trimmed: bool,
    allowed_extra: &[u8],
    length_error: impl FnOnce() -> alloc::string::String,
    charset_error: impl FnOnce() -> alloc::string::String,
) -> Result<(), alloc::string::String> {
    if value.is_empty() || value.len() > max_bytes || (require_trimmed && value.trim() != value) {
        return Err(length_error());
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || allowed_extra.contains(&b))
    {
        return Err(charset_error());
    }
    Ok(())
}

fn validate_id(id: &str) -> Result<(), alloc::string::String> {
    validate_lower_ascii_field(
        id,
        super::model::MAX_RPC_ID_BYTES,
        false,
        b"._-",
        || alloc::format!("invalid rpc id length for `{id}`"),
        || alloc::format!("invalid characters in rpc id `{id}`"),
    )
}

fn validate_template_path(
    spec: &super::model::FleetRpcSpec,
) -> Result<bool, alloc::string::String> {
    let path = spec.path;
    let id = spec.id;
    if path.len() > super::model::MAX_RPC_PATH_BYTES {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` exceeds max length"
        ));
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` must start with /v1/"
        ));
    };
    if rest.is_empty() || rest.ends_with('/') {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` has empty edge segment"
        ));
    }
    if path.contains('?') || path.contains('#') || path.contains('\\') {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` contains forbidden punctuation"
        ));
    }
    let mut has_params = false;
    for segment in rest.split('/') {
        if validate_template_segment(segment, spec)? {
            has_params = true;
        }
    }
    Ok(has_params)
}

fn validate_template_segment(
    segment: &str,
    spec: &super::model::FleetRpcSpec,
) -> Result<bool, alloc::string::String> {
    let path = spec.path;
    let id = spec.id;
    if segment.is_empty() || segment == "." || segment == ".." || segment.contains("..") {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` contains invalid segment `{segment}`"
        ));
    }
    if segment.contains('{') || segment.contains('}') {
        let Some(inner) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
            return Err(alloc::format!(
                "rpc `{id}` path `{path}` has malformed parameter segment `{segment}`"
            ));
        };
        if inner.is_empty()
            || !inner
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(alloc::format!(
                "rpc `{id}` path `{path}` has invalid parameter name `{segment}`"
            ));
        }
        return Ok(true);
    }
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(alloc::format!(
            "rpc `{id}` path `{path}` has invalid literal segment `{segment}`"
        ));
    }
    Ok(false)
}

fn validate_cli_command(command: &str, id: &str) -> Result<(), alloc::string::String> {
    validate_lower_ascii_field(
        command,
        super::model::MAX_CLI_COMMAND_BYTES,
        true,
        b" -",
        || alloc::format!("rpc `{id}` has invalid cli_command `{command}`"),
        || alloc::format!("rpc `{id}` cli_command `{command}` contains invalid characters"),
    )
}

pub(super) fn is_valid_mcp_tool_chars(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= super::model::MAX_MCP_TOOL_BYTES
        && tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn validate_mcp_tool(tool: &str, id: &str) -> Result<(), alloc::string::String> {
    if !is_valid_mcp_tool_chars(tool) {
        return Err(alloc::format!("rpc `{id}` has invalid mcp_tool `{tool}`"));
    }
    Ok(())
}
