mod multiuser;

const CONTROL_PLANE_ALLOWED: &[(&str, &str, &str)] = &[
    ("GET", "/api/fleet/snapshot", "/v1/snapshot"),
    ("GET", "/api/fleet/watch", "/v1/watch"),
    (
        "GET",
        "/api/fleet/watch?since=007&format=sse&wait_ms=5000",
        "/v1/watch?since=7&format=sse&wait_ms=5000",
    ),
    (
        "GET",
        "/api/fleet/watch?format=json&since=12",
        "/v1/watch?since=12&format=json",
    ),
    ("GET", "/api/fleet/machines/drift", "/v1/machines/drift"),
    (
        "POST",
        "/api/fleet/machines/aspen3/spec",
        "/v1/machines/aspen3/spec",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/status",
        "/v1/machines/aspen3/status",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/pause",
        "/v1/machines/aspen3/pause",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/resume",
        "/v1/machines/aspen3/resume",
    ),
    (
        "POST",
        "/api/fleet/machines/aspen3/taints",
        "/v1/machines/aspen3/taints",
    ),
    (
        "GET",
        "/api/fleet/disruption-budgets",
        "/v1/disruption-budgets",
    ),
    (
        "POST",
        "/api/fleet/disruption-budgets",
        "/v1/disruption-budgets",
    ),
    ("GET", "/api/fleet/finalizers", "/v1/finalizers"),
    (
        "POST",
        "/api/fleet/finalizers/att-1/confirm",
        "/v1/finalizers/att-1/confirm",
    ),
    (
        "POST",
        "/api/fleet/finalizers/att-1/force-clear",
        "/v1/finalizers/att-1/force-clear",
    ),
    ("GET", "/api/fleet/reconcile/plan", "/v1/reconcile/plan"),
    ("GET", "/api/fleet/tokens", "/v1/tokens"),
    ("POST", "/api/fleet/tokens", "/v1/tokens"),
    (
        "POST",
        "/api/fleet/tokens/tok-1/revoke",
        "/v1/tokens/tok-1/revoke",
    ),
    ("GET", "/api/fleet/approvals", "/v1/approvals"),
    (
        "POST",
        "/api/fleet/approvals/apr-1/approve",
        "/v1/approvals/apr-1/approve",
    ),
    ("POST", "/api/fleet/config/reload", "/v1/config/reload"),
    ("POST", "/api/fleet/remediate/plan", "/v1/remediate/plan"),
    ("POST", "/api/fleet/remediate/apply", "/v1/remediate/apply"),
    (
        "POST",
        "/api/fleet/compute/scale/plan",
        "/v1/compute/scale/plan",
    ),
    (
        "POST",
        "/api/fleet/compute/scale/apply",
        "/v1/compute/scale/apply",
    ),
    (
        "POST",
        "/api/fleet/workload-identity/token",
        "/v1/workload-identity/token",
    ),
];

const CONTROL_PLANE_REJECTED: &[(&str, &str)] = &[
    ("POST", "/api/fleet/snapshot"),
    ("POST", "/api/fleet/watch"),
    ("POST", "/api/fleet/reconcile/plan"),
    ("GET", "/api/fleet/reconcile/plan?x=1"),
    ("GET", "/api/fleet/watch?since=abc"),
    ("GET", "/api/fleet/watch?format=xml"),
    ("GET", "/api/fleet/watch?since=1&since=2"),
    ("GET", "/api/fleet/watch?wait_ms=99999"),
    ("GET", "/api/fleet/watch?wait_ms=abc"),
    ("GET", "/api/fleet/machines/aspen3/pause"),
    ("POST", "/api/fleet/machines/../pause"),
    ("POST", "/api/fleet/machines/ASPEN3/pause"),
    ("GET", "/api/fleet/finalizers/att-1/force-clear"),
    ("POST", "/api/fleet/finalizers/bad%20id/force-clear"),
    ("DELETE", "/api/fleet/tokens"),
    ("GET", "/api/fleet/tokens?x=1"),
    ("GET", "/api/fleet/tokens/tok-1/revoke"),
    ("POST", "/api/fleet/tokens/../revoke"),
    ("POST", "/api/fleet/tokens/bad%20id/revoke"),
    ("POST", "/api/fleet/approvals"),
    ("GET", "/api/fleet/approvals?x=1"),
    ("GET", "/api/fleet/approvals/apr-1/approve"),
    ("POST", "/api/fleet/approvals/../approve"),
    ("POST", "/api/fleet/approvals/bad%20id/approve"),
    ("GET", "/api/fleet/config/reload"),
    ("POST", "/api/fleet/config/reload?x=1"),
    ("GET", "/api/fleet/remediate/plan"),
    ("POST", "/api/fleet/remediate/plan?x=1"),
    ("GET", "/api/fleet/remediate/apply"),
    ("POST", "/api/fleet/remediate/apply?x=1"),
    ("GET", "/api/fleet/compute/scale/plan"),
    ("POST", "/api/fleet/compute/scale/plan?x=1"),
    ("GET", "/api/fleet/compute/scale/apply"),
    ("POST", "/api/fleet/compute/scale/apply?x=1"),
    ("GET", "/api/fleet/workload-identity/token"),
    ("POST", "/api/fleet/workload-identity/token?x=1"),
];

#[test]
fn control_plane_proxy_routes_allow_valid_and_reject_malformed() {
    super::assert_allowed(CONTROL_PLANE_ALLOWED);
    super::assert_rejected(CONTROL_PLANE_REJECTED);
}

#[test]
// r[verify kiln.fleet.rpc_registry.proxy_parity]
fn upstream_path_delegates_to_rpc_registry_with_exact_parity() -> Result<(), String> {
    assert_eq!(kiln_core::fleet::routes::FleetRpcId::COUNT, 120);
    assert_eq!(kiln_core::fleet::routes::FLEET_RPC_SPECS.len(), 120);
    assert_eq!(
        kiln_core::fleet::rpc_registry::FLEET_RPC_REGISTRY.len(),
        120
    );
    for spec in kiln_core::fleet::rpc_registry::FLEET_RPC_REGISTRY {
        verify_registry_spec_parity(spec)?;
    }
    Ok(())
}

fn verify_registry_spec_parity(
    spec: &kiln_core::fleet::rpc_registry::FleetRpcSpec,
) -> Result<(), String> {
    let route = kiln_core::fleet::routes::FleetRpcId::from_spec_id(spec.id)
        .ok_or_else(|| format!("missing FleetRpcId for {}", spec.id))?;
    let id_sample = match route.id_param_kind() {
        kiln_core::fleet::routes::IdParamKind::FinalizerOrTokenId => "att-1",
        kiln_core::fleet::routes::IdParamKind::HexIdentity
        | kiln_core::fleet::routes::IdParamKind::None => super::ID,
    };
    let concrete_v1 = spec
        .path
        .replace("{name}", "aspen3")
        .replace("{pane}", "w1:p1")
        .replace("{id}", id_sample);
    let suffix = concrete_v1
        .strip_prefix("/v1/")
        .ok_or("registry path must start with /v1/")?;
    let api_target = format!("/api/fleet/{suffix}");
    match spec.web_proxy {
        kiln_core::fleet::rpc_registry::WebProxyPolicy::Denied => {
            assert_eq!(
                super::super::upstream_path(spec.method.as_str(), &api_target),
                None,
                "denied registry rpc `{}` must not be proxied",
                spec.id
            );
        }
        kiln_core::fleet::rpc_registry::WebProxyPolicy::ExactPath => {
            assert_eq!(
                super::super::upstream_path(spec.method.as_str(), &api_target).as_deref(),
                Some(concrete_v1.as_str()),
                "exact registry rpc `{}` must be proxied",
                spec.id
            );
        }
        kiln_core::fleet::rpc_registry::WebProxyPolicy::Parameterized => {
            assert_eq!(
                super::super::upstream_path(spec.method.as_str(), &api_target).as_deref(),
                Some(concrete_v1.as_str()),
                "parameterized registry rpc `{}` must be proxied",
                spec.id
            );
            let invalid_v1 = spec
                .path
                .replace("{name}", "INVALID_HOST")
                .replace("{pane}", "--bad")
                .replace("{id}", "bad!id");
            let invalid_suffix = invalid_v1
                .strip_prefix("/v1/")
                .ok_or("registry path must start with /v1/")?;
            let invalid_target = format!("/api/fleet/{invalid_suffix}");
            assert_eq!(
                super::super::upstream_path(spec.method.as_str(), &invalid_target),
                None,
                "parameterized registry rpc `{}` must reject invalid parameters",
                spec.id
            );
        }
    }
    Ok(())
}
