#[test]
fn fleet_rpc_id_all_is_unique_and_matches_registry_one_to_one() {
    assert_eq!(
        super::super::codes::FleetRpcId::ALL.len(),
        super::super::codes::FleetRpcId::COUNT
    );
    assert_eq!(
        crate::rpc_registry::FLEET_RPC_REGISTRY.len(),
        super::super::codes::FleetRpcId::COUNT
    );

    let mut seen = alloc::collections::BTreeSet::new();
    for (&route, spec) in super::super::codes::FleetRpcId::ALL
        .iter()
        .zip(crate::rpc_registry::FLEET_RPC_REGISTRY.iter())
    {
        assert!(
            seen.insert(route),
            "duplicate FleetRpcId variant: {route:?}"
        );
        assert_eq!(route.spec(), *spec);
        assert_eq!(
            super::super::codes::FleetRpcId::from_spec_id(spec.id),
            Some(route)
        );
    }
}

#[test]
fn id_param_kind_matches_template_path_for_every_route() {
    for &route in &super::super::codes::FleetRpcId::ALL {
        let spec = route.spec();
        let has_id = spec.path.contains("{id}");
        match route.id_param_kind() {
            super::super::forms::IdParamKind::None => {
                assert!(
                    !has_id,
                    "route `{}` has `{{id}}` in `{}` but IdParamKind::None",
                    spec.id, spec.path
                );
            }
            super::super::forms::IdParamKind::HexIdentity
            | super::super::forms::IdParamKind::FinalizerOrTokenId => {
                assert!(
                    has_id,
                    "route `{}` has no `{{id}}` in `{}` but non-None IdParamKind",
                    spec.id, spec.path
                );
            }
        }
    }
}

#[test]
fn validate_path_params_accepts_valid_and_rejects_invalid_segments() {
    let valid_hex = "0123456789abcdef".repeat(4);
    assert!(
        super::super::codes::FleetRpcId::WorkPriority
            .validate_path_params(&alloc::format!("/v1/work/{valid_hex}/priority"))
    );
    assert!(
        !super::super::codes::FleetRpcId::WorkPriority
            .validate_path_params("/v1/work/not-hex/priority")
    );
    assert!(
        super::super::codes::FleetRpcId::TokensRevoke
            .validate_path_params("/v1/tokens/tok-1_abc/revoke")
    );
    assert!(
        !super::super::codes::FleetRpcId::TokensRevoke
            .validate_path_params("/v1/tokens/bad!id/revoke")
    );
    assert!(
        super::super::codes::FleetRpcId::MachinesWindowsSend
            .validate_path_params("/v1/machines/aspen3/windows/t2p/send")
    );
    assert!(
        super::super::codes::FleetRpcId::MachinesWindowsSend
            .validate_path_params("/v1/machines/aspen3/windows/w1:p1/send")
    );
    assert!(
        !super::super::codes::FleetRpcId::MachinesWindowsSend
            .validate_path_params("/v1/machines/ASPEN3/windows/t2p/send")
    );
    assert!(
        !super::super::codes::FleetRpcId::MachinesWindowsSend
            .validate_path_params("/v1/machines/aspen3/windows/--help/send")
    );
    assert!(
        super::super::codes::FleetRpcId::MachinesWindowsControlAcquire
            .validate_path_params("/v1/machines/aspen3/windows/t2p/control/acquire")
    );
    assert!(
        super::super::codes::FleetRpcId::MachinesWindowsStream
            .validate_path_params("/v1/machines/aspen3/windows/w1:p1/stream")
    );
    assert!(
        !super::super::codes::FleetRpcId::MachinesWindowsControlGet
            .validate_path_params("/v1/machines/ASPEN3/windows/t2p/control")
    );
}
