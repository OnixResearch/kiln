use alloc::collections::BTreeSet;
use alloc::format;

use super::*;
use crate::implementation::authority::{ENTRY_POINTS, EntryClass, FLEET_API};

#[test]
fn registry_validates_cleanly() {
    assert_eq!(validate_rpc_registry(FLEET_RPC_REGISTRY), Ok(()));
    assert_eq!(FLEET_RPC_REGISTRY.len(), 114);
    assert_eq!(FLEET_RPC_REGISTRY.len(), crate::routes::FleetRpcId::COUNT);
    for (route, spec) in crate::routes::FleetRpcId::ALL
        .iter()
        .zip(FLEET_RPC_REGISTRY.iter())
    {
        assert_eq!(route.spec(), *spec);
    }
}

#[test]
fn lookup_rpc_matches_exact_and_parameterized_routes() {
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/snapshot").map(|spec| spec.id),
        Some("fleet.snapshot")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/machines/drift").map(|spec| spec.id),
        Some("fleet.machines.drift")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/reconcile/plan").map(|spec| spec.id),
        Some("fleet.reconcile.plan")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/machines/aspen3/cordon").map(|spec| spec.id),
        Some("fleet.machines.cordon")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/finalizers/att-1/force-clear").map(|spec| spec.id),
        Some("fleet.finalizers.force_clear")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/claims/abc/widen").map(|spec| spec.id),
        Some("fleet.claims.widen")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/claims/renew-session").map(|spec| spec.id),
        Some("fleet.claims.renew_session")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/claims/renew-session").map(|spec| spec.access),
        Some(AccessTier::PeerWrite)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/claims/renew-session").map(|spec| spec.web_proxy),
        Some(WebProxyPolicy::ExactPath)
    );
    assert_eq!(
        lookup_rpc(
            HttpMethod::Post,
            "/v1/machines/aspen3/windows/w1:p1/capture"
        )
        .map(|spec| spec.id),
        Some("fleet.machines.windows.capture")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/machines/aspen3/windows/t2p/send").map(|spec| spec.id),
        Some("fleet.machines.windows.send")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/machines/aspen3/windows/t2p/keys").map(|spec| spec.id),
        Some("fleet.machines.windows.keys")
    );
    assert_eq!(
        lookup_rpc(
            HttpMethod::Post,
            "/v1/machines/aspen3/windows/t2p/interrupt"
        )
        .map(|spec| spec.id),
        Some("fleet.machines.windows.interrupt")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/work/admit").map(|spec| spec.id),
        Some("fleet.work.admit")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/work/abc123/priority").map(|spec| spec.id),
        Some("fleet.work.priority")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/work/abc123/reset-budget").map(|spec| spec.id),
        Some("fleet.work.reset_budget")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/work/abc123/promote-fleet").map(|spec| spec.id),
        Some("fleet.work.promote_fleet")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/work/abc123/cancel").map(|spec| spec.id),
        Some("fleet.work.cancel")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/workload-identity/token").map(|spec| spec.id),
        Some("fleet.workload_identity.token")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/tokens").map(|spec| spec.id),
        Some("fleet.tokens.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/tokens").map(|spec| spec.id),
        Some("fleet.tokens.create")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/tokens/tok-1/revoke").map(|spec| spec.id),
        Some("fleet.tokens.revoke")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/approvals").map(|spec| spec.id),
        Some("fleet.approvals.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/approvals/app-1/approve").map(|spec| spec.id),
        Some("fleet.approvals.approve")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/remediate/plan").map(|spec| spec.id),
        Some("fleet.remediate.plan")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/config/reload").map(|spec| spec.id),
        Some("fleet.config.reload")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/remediate/apply").map(|spec| spec.id),
        Some("fleet.remediate.apply")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/compute/scale/plan").map(|spec| spec.id),
        Some("fleet.compute.scale_plan")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/compute/scale/apply").map(|spec| spec.id),
        Some("fleet.compute.scale_apply")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/merge-train/status").map(|spec| spec.id),
        Some("fleet.merge_train.status")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/enqueue").map(|spec| spec.id),
        Some("fleet.merge_train.enqueue")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/dequeue").map(|spec| spec.id),
        Some("fleet.merge_train.dequeue")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/pause").map(|spec| spec.id),
        Some("fleet.merge_train.pause")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/resume").map(|spec| spec.id),
        Some("fleet.merge_train.resume")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/reorder").map(|spec| spec.id),
        Some("fleet.merge_train.reorder")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/projects").map(|spec| spec.id),
        Some("fleet.projects.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/projects/enroll").map(|spec| spec.id),
        Some("fleet.projects.enroll")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/projects/remove").map(|spec| spec.id),
        Some("fleet.projects.remove")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/cairn/changes").map(|spec| spec.id),
        Some("fleet.cairn.changes")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/cairn/detail").map(|spec| spec.id),
        Some("fleet.cairn.detail")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/create").map(|spec| spec.id),
        Some("fleet.cairn.create")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/artifact").map(|spec| spec.id),
        Some("fleet.cairn.artifact")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/validate").map(|spec| spec.id),
        Some("fleet.cairn.validate")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/depend").map(|spec| spec.id),
        Some("fleet.cairn.depend")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/promote").map(|spec| spec.id),
        Some("fleet.cairn.promote")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/cairn/archive").map(|spec| spec.id),
        Some("fleet.cairn.archive")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/whoami").map(|spec| spec.id),
        Some("fleet.whoami")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/windows").map(|spec| spec.id),
        Some("fleet.windows.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/machines/aspen3/windows/t2p/control").map(|spec| spec.id),
        Some("fleet.machines.windows.control.get")
    );
    assert_eq!(
        lookup_rpc(
            HttpMethod::Post,
            "/v1/machines/aspen3/windows/t2p/control/acquire"
        )
        .map(|spec| spec.id),
        Some("fleet.machines.windows.control.acquire")
    );
    assert_eq!(
        lookup_rpc(
            HttpMethod::Post,
            "/v1/machines/aspen3/windows/t2p/control/release"
        )
        .map(|spec| spec.id),
        Some("fleet.machines.windows.control.release")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/machines/aspen3/windows/w1:p1/stream").map(|spec| spec.id),
        Some("fleet.machines.windows.stream")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/presence").map(|spec| spec.id),
        Some("fleet.presence.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/presence").map(|spec| spec.id),
        Some("fleet.presence.heartbeat")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/fairness").map(|spec| spec.id),
        Some("fleet.fairness.status")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/slurm/status").map(|spec| spec.id),
        Some("fleet.slurm.status")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/slurm/submit").map(|spec| spec.id),
        Some("fleet.slurm.submit")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/slurm/jobs/job-42").map(|spec| spec.id),
        Some("fleet.slurm.jobs.get")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/slurm/jobs/job-42/cancel").map(|spec| spec.id),
        Some("fleet.slurm.jobs.cancel")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/hc/connections").map(|spec| spec.id),
        Some("fleet.hc.connections.list")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/hc/connections").map(|spec| spec.access),
        Some(AccessTier::PublicRead)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/hc/connections/register").map(|spec| spec.id),
        Some("fleet.hc.connections.register")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/hc/connections/register").map(|spec| spec.access),
        Some(AccessTier::PeerWrite)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/hc/connections/remove").map(|spec| spec.id),
        Some("fleet.hc.connections.remove")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/hc/connections/remove").map(|spec| spec.access),
        Some(AccessTier::PeerWrite)
    );
}

#[test]
fn lookup_mcp_tool_resolves_registered_tools() {
    for (tool, expected_id) in [
        ("kiln_claims", "fleet.claims.list"),
        ("kiln_drift", "fleet.machines.drift"),
        ("kiln_cordon", "fleet.machines.cordon"),
        ("kiln_finalizers", "fleet.finalizers.list"),
        ("kiln_reconcile_plan", "fleet.reconcile.plan"),
        ("kiln_id_token", "fleet.workload_identity.token"),
        ("kiln_tokens", "fleet.tokens.list"),
        ("kiln_token_create", "fleet.tokens.create"),
        ("kiln_token_revoke", "fleet.tokens.revoke"),
        ("kiln_approvals", "fleet.approvals.list"),
        ("kiln_approve_pr", "fleet.approvals.approve"),
        ("kiln_remediate_plan", "fleet.remediate.plan"),
        ("kiln_config_reload", "fleet.config.reload"),
        ("kiln_remediate_apply", "fleet.remediate.apply"),
        ("kiln_scale_plan", "fleet.compute.scale_plan"),
        ("kiln_scale_apply", "fleet.compute.scale_apply"),
        ("kiln_renew_session", "fleet.claims.renew_session"),
    ] {
        assert_eq!(
            lookup_mcp_tool(tool).map(|spec| spec.id),
            Some(expected_id),
            "{tool}"
        );
    }
    assert_eq!(lookup_mcp_tool("kiln_nonexistent"), None);
    assert_eq!(lookup_mcp_tool(""), None);
    assert_eq!(lookup_mcp_tool("kiln claims"), None);
}

#[test]
fn registry_matches_authority_entry_points_fleet_api() {
    let authority_fleet_routes: BTreeSet<&str> = ENTRY_POINTS
        .iter()
        .filter(|entry| entry.path == FLEET_API)
        .map(|entry| entry.item)
        .collect();

    let mut registry_routes = BTreeSet::new();
    for spec in FLEET_RPC_REGISTRY {
        let expected = format!("{} {}", spec.method.as_str(), spec.path);
        assert_eq!(spec.authority_route, expected, "{}", spec.id);
        assert!(registry_routes.insert(spec.authority_route), "{}", spec.id);

        if let Some(entry) = ENTRY_POINTS
            .iter()
            .find(|entry| entry.path == FLEET_API && entry.item == spec.authority_route)
        {
            let valid_mapping = matches!(
                (spec.access, entry.class),
                (AccessTier::PublicRead, EntryClass::ObservationOnly)
                    | (
                        AccessTier::PeerWrite | AccessTier::OperatorWrite,
                        EntryClass::Protected(_)
                            | EntryClass::Reconcile(_)
                            | EntryClass::OperatorConfig,
                    )
            ) || (spec.access == AccessTier::OperatorWrite
                && entry.class == EntryClass::ObservationOnly
                && spec.path.starts_with("/v1/placement/"));
            assert!(
                valid_mapping,
                "authority mismatch for `{}`: access={:?}, class={:?}",
                spec.authority_route, spec.access, entry.class
            );
        } else {
            assert_eq!(
                spec.authority_route, "GET /v1/reconcile/plan",
                "missing ENTRY_POINTS row for `{}`",
                spec.authority_route
            );
        }
    }

    for route in authority_fleet_routes {
        assert!(
            registry_routes.contains(route),
            "FLEET_API route `{route}` missing from FLEET_RPC_REGISTRY"
        );
    }
}

#[test]
fn web_proxy_admission_matches_policy() {
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/snapshot"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/machines/aspen3/cordon"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/placement/guest-move"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/claims/abc/widen"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/attempts/att-1/handoff"
    ));
    assert!(!is_web_proxy_admitted(HttpMethod::Post, "/v1/swarms"));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/reconcile/plan"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/workload-identity/token"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/tokens"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/tokens"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/tokens/tok-1/revoke"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/approvals"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/approvals/app-1/approve"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/remediate/plan"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/config/reload"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/remediate/apply"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/compute/scale/plan"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/compute/scale/apply"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/merge-train/status"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/enqueue"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/dequeue"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/pause"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/resume"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/reorder"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/projects"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/projects/enroll"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/projects/remove"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/cairn/changes"));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/cairn/detail"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/cairn/create"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/cairn/artifact"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/cairn/validate"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/cairn/depend"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/cairn/promote"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/cairn/archive"));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/whoami"));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/windows"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/machines/aspen3/windows/t2p/control"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/machines/aspen3/windows/t2p/control/acquire"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/machines/aspen3/windows/t2p/control/release"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/machines/aspen3/windows/t2p/stream"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/presence"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/presence"));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/fairness"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/claims/renew-session"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/claims/renew-session"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/slurm/status"));
    assert!(is_web_proxy_admitted(HttpMethod::Post, "/v1/slurm/submit"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/slurm/jobs/job-42"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/slurm/jobs/job-42/cancel"
    ));
    assert!(!is_web_proxy_admitted(HttpMethod::Post, "/v1/slurm/status"));
    assert!(!is_web_proxy_admitted(HttpMethod::Get, "/v1/slurm/submit"));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/slurm/jobs/job-42/cancel"
    ));
    assert!(is_web_proxy_admitted(HttpMethod::Get, "/v1/hc/connections"));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/hc/connections/register"
    ));
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/hc/connections/remove"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/hc/connections"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/hc/connections/register"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/hc/connections/remove"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/machines/%2e%2e/cordon"
    ));
    assert!(!is_web_proxy_admitted(HttpMethod::Get, "/v1/unknown"));
}

#[test]
fn validate_rpc_registry_rejects_invalid_entries() {
    let base = FleetRpcSpec {
        id: "fleet.sample.read",
        method: HttpMethod::Get,
        path: "/v1/sample",
        access: AccessTier::PublicRead,
        cli_command: Some("sample"),
        mcp_tool: Some("kiln_sample"),
        web_proxy: WebProxyPolicy::ExactPath,
        authority_route: "GET /v1/sample",
    };

    let dup_route = [
        base,
        FleetRpcSpec {
            id: "fleet.sample.read.two",
            mcp_tool: Some("kiln_sample_two"),
            ..base
        },
    ];
    assert!(validate_rpc_registry(&dup_route).is_err());

    let dup_id = [
        base,
        FleetRpcSpec {
            method: HttpMethod::Post,
            path: "/v1/sample/other",
            access: AccessTier::PeerWrite,
            mcp_tool: Some("kiln_sample_other"),
            authority_route: "POST /v1/sample/other",
            ..base
        },
    ];
    assert!(validate_rpc_registry(&dup_id).is_err());

    let dup_mcp = [
        base,
        FleetRpcSpec {
            id: "fleet.sample.other",
            path: "/v1/sample/other",
            authority_route: "GET /v1/sample/other",
            ..base
        },
    ];
    assert!(validate_rpc_registry(&dup_mcp).is_err());

    let bad_prefix = [FleetRpcSpec {
        path: "/api/fleet/sample",
        authority_route: "GET /api/fleet/sample",
        ..base
    }];
    assert!(validate_rpc_registry(&bad_prefix).is_err());

    let mismatched_authority = [FleetRpcSpec {
        authority_route: "POST /v1/sample",
        ..base
    }];
    assert!(validate_rpc_registry(&mismatched_authority).is_err());

    let empty_id = [FleetRpcSpec { id: "", ..base }];
    assert!(validate_rpc_registry(&empty_id).is_err());

    let get_write = [FleetRpcSpec {
        access: AccessTier::OperatorWrite,
        ..base
    }];
    assert!(validate_rpc_registry(&get_write).is_err());

    let bad_proxy_policy = [FleetRpcSpec {
        path: "/v1/sample/{id}",
        authority_route: "GET /v1/sample/{id}",
        web_proxy: WebProxyPolicy::ExactPath,
        ..base
    }];
    assert!(validate_rpc_registry(&bad_proxy_policy).is_err());
}

#[test]
fn lookup_rpc_rejects_wrong_method_traversal_and_unknown_paths() {
    assert_eq!(lookup_rpc(HttpMethod::Post, "/v1/snapshot"), None);
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/claims/renew-session"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/claims/renew-session/extra"),
        None
    );
    assert_eq!(lookup_rpc(HttpMethod::Post, "/v1/slurm/status"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/slurm/submit"), None);
    assert_eq!(lookup_rpc(HttpMethod::Post, "/v1/slurm/jobs/job-42"), None);
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/slurm/jobs/job-42/cancel"),
        None
    );
    assert_eq!(lookup_rpc(HttpMethod::Post, "/v1/hc/connections"), None);
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/hc/connections/register"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/hc/connections/remove"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/hc/connections/register/extra"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/machines/aspen3/cordon"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/machines/aspen3/cordon/.."),
        None
    );
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/machines/../claims"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/snapshot/."), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/snapshot/"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1//snapshot"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/snapshot?since=1"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/snapshot#frag"), None);
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/machines/{name}/cordon"),
        None
    );
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/unknown"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v2/snapshot"), None);
}
