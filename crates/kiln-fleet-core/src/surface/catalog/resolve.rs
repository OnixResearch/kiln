/// Match a concrete `(method, path)` against `FLEET_RPC_REGISTRY`, preferring exact matches.
#[must_use]
pub fn lookup_rpc(
    method: super::model::HttpMethod,
    path: &str,
) -> Option<&'static super::model::FleetRpcSpec> {
    if !is_valid_concrete_v1_path(path) {
        return None;
    }
    if let Some(exact) = super::model::FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && spec.path == path)
    {
        return Some(exact);
    }
    super::model::FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.method == method && template_matches(spec.path, path))
}

/// Resolve an MCP tool name to its registered [`super::model::FleetRpcSpec`].
#[must_use]
pub fn lookup_mcp_tool(tool_name: &str) -> Option<&'static super::model::FleetRpcSpec> {
    if !super::check::is_valid_mcp_tool_chars(tool_name) {
        return None;
    }
    super::model::FLEET_RPC_REGISTRY
        .iter()
        .find(|spec| spec.mcp_tool == Some(tool_name))
}

/// Return whether `/api/fleet/*` is permitted to forward `(method, v1_path)`.
#[must_use]
pub fn is_web_proxy_admitted(method: super::model::HttpMethod, v1_path: &str) -> bool {
    match lookup_rpc(method, v1_path) {
        Some(spec) => matches!(
            spec.web_proxy,
            super::model::WebProxyPolicy::ExactPath | super::model::WebProxyPolicy::Parameterized
        ),
        None => false,
    }
}

fn is_valid_concrete_v1_path(path: &str) -> bool {
    if path.len() > super::model::MAX_RPC_PATH_BYTES {
        return false;
    }
    let Some(rest) = path.strip_prefix("/v1/") else {
        return false;
    };
    if rest.is_empty() || rest.ends_with('/') {
        return false;
    }
    if path.contains('?')
        || path.contains('#')
        || path.contains('\\')
        || path.contains('%')
        || path.contains('{')
        || path.contains('}')
    {
        return false;
    }
    rest.split('/').all(|segment| {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && !segment.contains("..")
            && segment.bytes().all(|b| b.is_ascii_graphic())
    })
}

fn is_param_segment(segment: &str) -> bool {
    segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2
}

fn template_segment_matches(template_seg: &str, concrete_seg: &str) -> bool {
    if is_param_segment(template_seg) {
        !concrete_seg.is_empty()
    } else {
        template_seg == concrete_seg
    }
}

fn template_matches(template: &str, concrete: &str) -> bool {
    let Some(t_rest) = template.strip_prefix("/v1/") else {
        return false;
    };
    let Some(c_rest) = concrete.strip_prefix("/v1/") else {
        return false;
    };
    let mut t_segs = t_rest.split('/');
    let mut c_segs = c_rest.split('/');
    loop {
        match (t_segs.next(), c_segs.next()) {
            (Some(t), Some(c)) => {
                if !template_segment_matches(t, c) {
                    return false;
                }
            }
            (None, None) => return true,
            (Some(_), None) | (None, Some(_)) => return false,
        }
    }
}
