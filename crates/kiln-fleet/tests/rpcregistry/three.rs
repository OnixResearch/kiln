fn check_api_and_proxy_drift_rejected() -> crate::fixture::TestResult {
    let mut drifted_api = crate::scan::extract_api_routes()?;
    drifted_api.insert(("POST".to_owned(), "/v1/synthetic/unregistered".to_owned()));
    let api_err = crate::verify::check_api_route_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &drifted_api,
    );
    assert!(
        api_err
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/synthetic/unregistered")),
        "expected unregistered api route rejection, got {api_err:?}"
    );

    let web_fleet = crate::fixture::web_fleet_source()?;
    let mut drifted_proxy_ids = crate::fixture::extract_web_proxy_id_specs()?;
    let guest_move_routes = crate::fixture::extract_guest_move_proxy_routes()?;
    drifted_proxy_ids.insert("fleet.synthetic.leaked".to_owned());
    let proxy_err = crate::verify::check_web_proxy_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &web_fleet,
        &drifted_proxy_ids,
        &guest_move_routes,
    );
    assert!(
        proxy_err
            .as_ref()
            .is_err_and(|msg| msg.contains("fleet.synthetic.leaked")),
        "expected unregistered web proxy rejection, got {proxy_err:?}"
    );

    let mut leaked_denied_ids = crate::fixture::extract_web_proxy_id_specs()?;
    leaked_denied_ids.insert("fleet.claims.widen".to_owned());
    let denied_err = crate::verify::check_web_proxy_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &web_fleet,
        &leaked_denied_ids,
        &guest_move_routes,
    );
    assert!(
        denied_err.as_ref().is_err_and(|msg| msg.contains("DENIED")),
        "expected denied proxy leak rejection, got {denied_err:?}"
    );

    let base_proxy_ids = crate::fixture::extract_web_proxy_id_specs()?;
    let mut drifted_guest_move = crate::fixture::extract_guest_move_proxy_routes()?;
    drifted_guest_move.insert((
        "POST".to_owned(),
        "/v1/placement/guest-move/synthetic".to_owned(),
    ));
    let guest_move_err = crate::verify::check_web_proxy_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &web_fleet,
        &base_proxy_ids,
        &drifted_guest_move,
    );
    assert!(
        guest_move_err
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/placement/guest-move/synthetic")),
        "expected unregistered guest-move proxy rejection, got {guest_move_err:?}"
    );
    Ok(())
}

fn check_mcp_cli_and_authority_drift_rejected() -> crate::fixture::TestResult {
    let mut drifted_mcp = crate::fixture::extract_live_mcp_tools()?;
    drifted_mcp.insert("kiln_synthetic_unregistered".to_owned());
    let mcp_err = crate::verify::check_mcp_tool_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &drifted_mcp,
    );
    assert!(
        mcp_err
            .as_ref()
            .is_err_and(|msg| msg.contains("kiln_synthetic_unregistered")),
        "expected unregistered MCP tool rejection, got {mcp_err:?}"
    );

    let cli_err = crate::verify::check_cli_usage_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        "usage:\n  kiln-fleet claims\n",
    );
    assert!(
        cli_err.is_err(),
        "expected missing CLI subcommand rejection"
    );

    let mut drifted_authority = crate::fixture::authority_fleet_map();
    drifted_authority.insert(
        "POST /v1/synthetic/unregistered".to_owned(),
        kiln_impl_core::authority::EntryClass::OperatorConfig,
    );
    let auth_unregistered = crate::verify::check_authority_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &drifted_authority,
    );
    assert!(
        auth_unregistered
            .as_ref()
            .is_err_and(|msg| msg.contains("/v1/synthetic/unregistered")),
        "expected unregistered authority route rejection, got {auth_unregistered:?}"
    );

    let mut mismatched_read = crate::fixture::authority_fleet_map();
    mismatched_read.insert(
        "GET /v1/health".to_owned(),
        kiln_impl_core::authority::EntryClass::OperatorConfig,
    );
    let tier_err_read = crate::verify::check_authority_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &mismatched_read,
    );
    assert!(
        tier_err_read.as_ref().is_err_and(
            |msg| msg.contains("access tier mismatch") && msg.contains("GET /v1/health")
        ),
        "expected AccessTier mismatch rejection on GET /v1/health, got {tier_err_read:?}"
    );

    let mut mismatched_write = crate::fixture::authority_fleet_map();
    mismatched_write.insert(
        "POST /v1/machines/{name}/pause".to_owned(),
        kiln_impl_core::authority::EntryClass::ObservationOnly,
    );
    let tier_err_write = crate::verify::check_authority_parity(
        kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY,
        &mismatched_write,
    );
    assert!(
        tier_err_write.as_ref().is_err_and(|msg| {
            msg.contains("access tier mismatch") && msg.contains("POST /v1/machines/{name}/pause")
        }),
        "expected AccessTier mismatch rejection on POST /v1/machines/{{name}}/pause, got {tier_err_write:?}"
    );
    Ok(())
}

// r[verify kiln.fleet.rpc_registry.surface_parity.drift_rejected]
#[test]
fn conformance_checker_rejects_unregistered_routes_and_access_tier_mismatches()
-> crate::fixture::TestResult {
    check_api_and_proxy_drift_rejected()?;
    check_mcp_cli_and_authority_drift_rejected()?;
    Ok(())
}
