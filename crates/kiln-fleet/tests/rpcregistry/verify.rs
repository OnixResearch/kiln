fn cli_usage_documents_command(usage: &str, command: &str) -> bool {
    if let Some(swarm_sub) = command.strip_prefix("swarm ") {
        return usage.lines().any(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("kiln-fleet swarm ")
                && trimmed
                    .split(|ch: char| ch.is_whitespace() || ch == '|')
                    .any(|token| token == swarm_sub)
        });
    }
    usage.lines().any(|line| {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("kiln-fleet ") else {
            return false;
        };
        if rest.contains(" | ") && !rest.starts_with("swarm ") {
            rest.split('|').any(|part| part.trim() == command)
        } else {
            rest.split_whitespace().next() == Some(command)
        }
    })
}

pub fn check_authority_parity(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    entry_points: &std::collections::BTreeMap<String, kiln_impl_core::authority::EntryClass>,
) -> Result<(), String> {
    let mut seen_routes = std::collections::BTreeSet::new();
    for spec in specs {
        let expected_route = format!("{} {}", spec.method.as_str(), spec.path);
        if spec.authority_route != expected_route {
            return Err(format!(
                "spec `{}` authority_route `{}` != `{expected_route}`",
                spec.id, spec.authority_route
            ));
        }
        seen_routes.insert(spec.authority_route.to_owned());
        let Some(&class) = entry_points.get(spec.authority_route) else {
            return Err(format!(
                "registered RPC `{}` missing from authority ENTRY_POINTS",
                spec.authority_route
            ));
        };
        if !crate::fixture::access_matches_entry_class(spec, class) {
            return Err(format!(
                "access tier mismatch for `{}`: registry={:?}, authority={class:?}",
                spec.authority_route, spec.access
            ));
        }
    }
    for route in entry_points.keys() {
        if !seen_routes.contains(route) {
            return Err(format!(
                "authority ENTRY_POINTS route `{route}` is unregistered in FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

pub fn check_api_route_parity(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    api_routes: &std::collections::BTreeSet<crate::fixture::NormalizedRoute>,
) -> Result<(), String> {
    let mut registry_routes = std::collections::BTreeSet::new();
    for spec in specs {
        let normalized = (
            spec.method.as_str().to_owned(),
            crate::fixture::normalize_template_path(spec.path),
        );
        if !api_routes.contains(&normalized) {
            return Err(format!(
                "registered RPC `{} {}` missing from kiln-fleet api.rs Service::route",
                spec.method.as_str(),
                spec.path
            ));
        }
        registry_routes.insert(normalized);
    }
    for (method, path) in api_routes {
        if !registry_routes.contains(&(method.clone(), path.clone())) {
            return Err(format!(
                "unregistered Service::route arm `{method} {path}` not present in FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

pub fn check_mcp_tool_parity(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    mcp_tools: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    let mut registered_tools = std::collections::BTreeSet::new();
    for spec in specs {
        if let Some(tool) = spec.mcp_tool {
            if !mcp_tools.contains(tool) {
                return Err(format!(
                    "registered MCP tool `{tool}` (rpc `{}`) missing from mcp.rs tools/list",
                    spec.id
                ));
            }
            registered_tools.insert(tool.to_owned());
        }
    }
    for composite in kiln_fleet::mcp::McpServer::COMPOSITE_TOOLS {
        if !mcp_tools.contains(*composite) {
            return Err(format!(
                "declared composite MCP tool `{composite}` missing from mcp.rs tools/list"
            ));
        }
        registered_tools.insert((*composite).to_owned());
    }
    for tool in mcp_tools {
        if !registered_tools.contains(tool) {
            return Err(format!(
                "unregistered MCP tool `{tool}` in mcp.rs tools/list missing from FLEET_RPC_REGISTRY"
            ));
        }
    }
    Ok(())
}

pub fn check_cli_usage_parity(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    usage: &str,
) -> Result<(), String> {
    for spec in specs {
        if let Some(command) = spec.cli_command
            && !cli_usage_documents_command(usage, command)
        {
            return Err(format!(
                "registered CLI command `{command}` (rpc `{}`) missing from cli::USAGE",
                spec.id
            ));
        }
    }
    Ok(())
}

fn check_parameterized_spec(
    spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
    id_param_specs: &std::collections::BTreeSet<String>,
    expected_id_specs: &mut std::collections::BTreeSet<String>,
) -> Result<(), String> {
    for segment in spec.path.split('/') {
        let Some(param) = segment
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        else {
            continue;
        };
        if !matches!(param, "name" | "pane" | "id") {
            return Err(format!(
                "web-proxy parameterized rpc `{}` uses unsupported param `{{{param}}}`",
                spec.id
            ));
        }
        if param == "id" {
            if !id_param_specs.contains(spec.id) {
                return Err(format!(
                    "web-proxy parameterized rpc `{}` (`{}`) missing from validate_rpc_path_params",
                    spec.id, spec.path
                ));
            }
            expected_id_specs.insert(spec.id.to_owned());
        }
    }
    Ok(())
}

fn collect_expected_web_proxy_sets(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    id_param_specs: &std::collections::BTreeSet<String>,
    guest_move_routes: &std::collections::BTreeSet<crate::fixture::NormalizedRoute>,
) -> Result<
    (
        std::collections::BTreeSet<String>,
        std::collections::BTreeSet<crate::fixture::NormalizedRoute>,
    ),
    String,
> {
    let mut expected_id_specs = std::collections::BTreeSet::new();
    let mut expected_guest_move_routes = std::collections::BTreeSet::new();
    for spec in specs {
        let normalized = (
            spec.method.as_str().to_owned(),
            crate::fixture::normalize_template_path(spec.path),
        );
        match spec.web_proxy {
            kiln_fleet_core::rpc_registry::WebProxyPolicy::Parameterized => {
                check_parameterized_spec(spec, id_param_specs, &mut expected_id_specs)?;
                if spec.id.starts_with("fleet.placement.guest_move.") {
                    expected_guest_move_routes.insert(normalized);
                }
            }
            kiln_fleet_core::rpc_registry::WebProxyPolicy::ExactPath => {
                if id_param_specs.contains(spec.id) {
                    return Err(format!(
                        "ExactPath rpc `{}` unexpectedly listed in validate_rpc_path_params",
                        spec.id
                    ));
                }
                if spec.id.starts_with("fleet.placement.guest_move.") {
                    expected_guest_move_routes.insert(normalized);
                }
            }
            kiln_fleet_core::rpc_registry::WebProxyPolicy::Denied => {
                if id_param_specs.contains(spec.id) {
                    return Err(format!(
                        "web-proxy DENIED rpc `{}` leaked into validate_rpc_path_params",
                        spec.id
                    ));
                }
                if guest_move_routes.contains(&normalized) {
                    return Err(format!(
                        "web-proxy DENIED rpc `{} {}` leaked into guest_move upstream_path",
                        spec.method.as_str(),
                        spec.path
                    ));
                }
            }
        }
    }
    Ok((expected_id_specs, expected_guest_move_routes))
}

pub fn check_web_proxy_parity(
    specs: &[kiln_fleet_core::rpc_registry::FleetRpcSpec],
    web_source: &str,
    id_param_specs: &std::collections::BTreeSet<String>,
    guest_move_routes: &std::collections::BTreeSet<crate::fixture::NormalizedRoute>,
) -> Result<(), String> {
    if !web_source.contains("lookup_rpc(http_method, &v1_path)")
        || !web_source.contains("WebProxyPolicy::Denied => return None")
    {
        return Err(
            "kiln-web-service/src/fleet.rs upstream_path must delegate to lookup_rpc and deny WebProxyPolicy::Denied"
                .to_owned(),
        );
    }
    let (expected_id_specs, expected_guest_move_routes) =
        collect_expected_web_proxy_sets(specs, id_param_specs, guest_move_routes)?;
    for spec_id in id_param_specs {
        if !expected_id_specs.contains(spec_id) {
            return Err(format!(
                "unregistered or non-id web-proxy spec `{spec_id}` in validate_rpc_path_params"
            ));
        }
    }
    for route in &expected_guest_move_routes {
        if !guest_move_routes.contains(route) {
            return Err(format!(
                "registered guest-move RPC `{} {}` missing from kiln-web-service/src/guest_move.rs",
                route.0, route.1
            ));
        }
    }
    for route in guest_move_routes {
        if !expected_guest_move_routes.contains(route) {
            return Err(format!(
                "unregistered guest-move proxy route `{} {}` not present in FLEET_RPC_REGISTRY",
                route.0, route.1
            ));
        }
    }
    Ok(())
}
