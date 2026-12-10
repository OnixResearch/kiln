// r[verify kiln.fleet.rpc_registry.catalog]
// r[verify kiln.fleet.rpc_registry.authority_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_authority_entry_points()
-> crate::fixture::TestResult {
    kiln_fleet_core::rpc_registry::validate_rpc_registry(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
    )?;
    assert_eq!(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY.len(),
        kiln_fleet_core::routes::FleetRpcId::COUNT
    );
    assert_eq!(kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY.len(), 122);
    let authority = crate::fixture::authority_fleet_map();
    assert_eq!(
        authority.len(),
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY.len()
    );
    crate::verify::check_authority_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &authority,
    )
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_api_service_route() -> crate::fixture::TestResult {
    let api_routes = crate::scan::extract_api_routes()?;
    assert_eq!(
        api_routes.len(),
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY.len()
    );
    crate::verify::check_api_route_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &api_routes,
    )?;

    for spec in kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY {
        let concrete = crate::fixture::concrete_sample_path(spec.path);
        let matched = kiln_fleet::api::lookup_rpc_route(spec.method.as_str(), &concrete)
            .ok_or_else(|| {
                format!(
                    "lookup_rpc_route failed for {} {concrete}",
                    spec.method.as_str()
                )
            })?;
        assert_eq!(matched.id, spec.id);
        let validated = kiln_fleet::api::match_rpc_endpoint(spec.method.as_str(), &concrete, None)
            .map_err(|(_, _, msg)| format!("match_rpc_endpoint failed for {}: {msg}", spec.id))?;
        assert_eq!(validated.map(|s| s.id), Some(spec.id));
    }
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_mcp_tools_list() -> crate::fixture::TestResult {
    let mcp_tools = crate::fixture::extract_live_mcp_tools()?;
    for spec in kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY {
        assert!(
            spec.mcp_tool.is_some(),
            "100% MCP parity violated: FleetRpcSpec `{}` ({} {}) has mcp_tool = None",
            spec.id,
            spec.method.as_str(),
            spec.path
        );
    }
    let expected_total = kiln_fleet_core::routes::FleetRpcId::COUNT
        + kiln_fleet::mcp::McpServer::COMPOSITE_TOOLS.len();
    assert_eq!(
        mcp_tools.len(),
        expected_total,
        "live MCP tools/list must expose 100% ({}) of FleetRpcId routes plus {} composite tools",
        kiln_fleet_core::routes::FleetRpcId::COUNT,
        kiln_fleet::mcp::McpServer::COMPOSITE_TOOLS.len()
    );
    crate::verify::check_mcp_tool_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &mcp_tools,
    )?;
    for tool in &mcp_tools {
        if kiln_fleet::mcp::McpServer::COMPOSITE_TOOLS.contains(&tool.as_str()) {
            continue;
        }
        assert!(
            kiln_fleet_core::rpc_registry::lookup_mcp_tool(tool).is_some(),
            "lookup_mcp_tool failed for live tool `{tool}`"
        );
        let cfg = kiln_fleet_core::acp::AcpSessionConfig {
            repository: "onixresearch/kiln".to_owned(),
            agent_kind: "omp".to_owned(),
            partition: "batch".to_owned(),
            dry_run: true,
        };
        let action = kiln_fleet_core::acp::parse_acp_prompt(&format!("/call {tool} {{}}"), &cfg);
        assert!(
            matches!(
                action,
                kiln_fleet_core::acp::AcpPromptAction::InvokeRpc { ref tool_name, .. }
                    if tool_name == tool
            ),
            "100% ACP parity violated: `/call {tool}` did not route to InvokeRpc"
        );
    }
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity]
#[test]
fn registry_cli_subcommands_are_all_documented_in_cli_usage() -> crate::fixture::TestResult {
    crate::verify::check_cli_usage_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        kiln_fleet::cli::USAGE,
    )
}

// r[verify kiln.fleet.rpc_registry.proxy_parity]
#[test]
fn registry_has_exact_bidirectional_parity_with_web_service_proxy_allowlist()
-> crate::fixture::TestResult {
    let id_param_specs = crate::fixture::extract_web_proxy_id_specs()?;
    let guest_move_routes = crate::fixture::extract_guest_move_proxy_routes()?;
    let web_fleet = crate::fixture::web_fleet_source()?;
    crate::verify::check_web_proxy_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &web_fleet,
        &id_param_specs,
        &guest_move_routes,
    )?;

    for spec in kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY {
        let concrete = crate::fixture::concrete_sample_path(spec.path);
        let is_admitted =
            kiln_fleet_core::rpc_registry::is_web_proxy_admitted(spec.method, &concrete);
        let is_expected = matches!(
            spec.web_proxy,
            kiln_fleet_core::rpc_registry::WebProxyPolicy::ExactPath
                | kiln_fleet_core::rpc_registry::WebProxyPolicy::Parameterized
        );
        assert_eq!(
            is_admitted, is_expected,
            "is_web_proxy_admitted mismatch for `{}` ({concrete})",
            spec.id
        );
    }
    Ok(())
}
