use alloc::collections::BTreeSet;
use alloc::format;

use super::*;
use crate::implementation::authority::{ENTRY_POINTS, EntryClass, FLEET_API};

#[test]
fn registry_validates_cleanly() {
    assert_eq!(validate_rpc_registry(FLEET_RPC_REGISTRY), Ok(()));
    assert_eq!(FLEET_RPC_REGISTRY.len(), 117);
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
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/flush").map(|spec| spec.id),
        Some("fleet.merge_train.flush")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/flush").map(|spec| spec.access),
        Some(AccessTier::OperatorWrite)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/flush").map(|spec| spec.web_proxy),
        Some(WebProxyPolicy::ExactPath)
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
        lookup_rpc(HttpMethod::Post, "/v1/projects/sync-cairns").map(|spec| spec.id),
        Some("fleet.projects.sync_cairns")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/projects/sync-cairns").map(|spec| spec.access),
        Some(AccessTier::OperatorWrite)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/projects/sync-cairns").map(|spec| spec.web_proxy),
        Some(WebProxyPolicy::ExactPath)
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
        lookup_rpc(HttpMethod::Post, "/v1/slurm/cairn-dag/launch").map(|spec| spec.id),
        Some("fleet.slurm.cairn_dag_launch")
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/slurm/cairn-dag/launch").map(|spec| spec.access),
        Some(AccessTier::OperatorWrite)
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/slurm/cairn-dag/launch").map(|spec| spec.web_proxy),
        Some(WebProxyPolicy::ExactPath)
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
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/merge-train/flush"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/merge-train/flush"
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
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/projects/sync-cairns"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/projects/sync-cairns"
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
    assert!(is_web_proxy_admitted(
        HttpMethod::Post,
        "/v1/slurm/cairn-dag/launch"
    ));
    assert!(!is_web_proxy_admitted(
        HttpMethod::Get,
        "/v1/slurm/cairn-dag/launch"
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
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/projects/sync-cairns"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/projects/sync-cairns/extra"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Get, "/v1/slurm/cairn-dag/launch"),
        None
    );
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/slurm/cairn-dag/launch/extra"),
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
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/merge-train/flush"), None);
    assert_eq!(
        lookup_rpc(HttpMethod::Post, "/v1/merge-train/flush/extra"),
        None
    );
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v1/unknown"), None);
    assert_eq!(lookup_rpc(HttpMethod::Get, "/v2/snapshot"), None);
}

#[test]
fn merge_train_flush_request_roundtrips_and_rejects_unknown_fields() {
    use crate::wire_types::MergeTrainFlushRequest;
    use alloc::string::ToString;

    let empty = MergeTrainFlushRequest::default();
    let empty_json = serde_json::to_string(&empty).unwrap_or_default();
    assert_eq!(empty_json, "{}");
    assert_eq!(
        serde_json::from_str::<MergeTrainFlushRequest>("{}").ok(),
        Some(empty)
    );

    let with_actor = MergeTrainFlushRequest {
        actor: Some("operator@onix.dev".to_string()),
    };
    let with_actor_json = serde_json::to_string(&with_actor).unwrap_or_default();
    assert!(with_actor_json.contains("\"actor\":\"operator@onix.dev\""));
    assert_eq!(
        serde_json::from_str::<MergeTrainFlushRequest>(&with_actor_json).ok(),
        Some(with_actor)
    );

    assert!(
        serde_json::from_str::<MergeTrainFlushRequest>(r#"{"actor":"op","unexpected":true}"#)
            .is_err()
    );
}

#[test]
fn merge_train_status_dto_rich_roundtrip_and_legacy_compat() {
    use crate::wire_types::{
        MergeTrainAllowlistRuleDto, MergeTrainConflictLocationDto, MergeTrainEntryDto,
        MergeTrainEventDto, MergeTrainMetricsDto, MergeTrainNextBatchPreviewDto,
        MergeTrainPathMatchRuleDto, MergeTrainPolicySummaryDto, MergeTrainQueuedEntryDto,
        MergeTrainSkippedPrPreviewDto, MergeTrainStatusDto,
    };
    use alloc::string::ToString;
    use alloc::vec;

    // Legacy v1 JSON lacking touched_paths, fifo_skips, conflict_aware_reorders_total,
    // policy, next_batch_preview, and recent_events must deserialize cleanly.
    let legacy_json = r#"{
        "schema_version": 1,
        "repository": "onixresearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "abc123",
        "paused": false,
        "paused_by": null,
        "paused_reason": null,
        "paused_at_ms": null,
        "active_batch": null,
        "bisect": null,
        "queue": [
            {
                "position": 1,
                "entry": {
                    "pr_number": 42,
                    "repository": "onixresearch/kiln",
                    "target_branch": "dev",
                    "head_sha": "def456",
                    "change_id": null,
                    "author": "alice",
                    "reviewed": true,
                    "last_green_ms": 1000,
                    "enqueued_at_ms": 1050
                }
            }
        ],
        "metrics": {
            "enqueued_total": 3,
            "landed_total": 2,
            "auto_dequeued_sync_total": 0,
            "mechanical_autofix_total": 1,
            "logic_kickback_total": 0,
            "batch_ci_runs_total": 2,
            "bisect_ejected_total": 0,
            "interacting_pair_ejected_total": 0,
            "target_drift_invalidations_total": 0,
            "total_wait_ms": 5000,
            "conflict_iterations_total": 1
        }
    }"#;
    let parsed_legacy = serde_json::from_str::<MergeTrainStatusDto>(legacy_json).ok();
    assert!(parsed_legacy.is_some());
    if let Some(status) = parsed_legacy {
        assert_eq!(status.schema_version, 1);
        assert_eq!(status.policy, None);
        assert_eq!(status.next_batch_preview, None);
        assert!(status.recent_events.is_empty());
        assert_eq!(status.metrics.conflict_aware_reorders_total, 0);
        assert_eq!(status.queue.len(), 1);
        if let Some(first) = status.queue.first() {
            assert_eq!(first.entry.pr_number, 42);
            assert!(first.entry.touched_paths.is_empty());
            assert_eq!(first.entry.fifo_skips, 0);
        }
    }

    // Full rich status payload matching kiln-review-core::merge_train JSON wire format.
    let rich = MergeTrainStatusDto {
        schema_version: 1,
        repository: Some("onixresearch/kiln".to_string()),
        target_branch: "dev".to_string(),
        target_base_sha: Some("0123456789abcdef".to_string()),
        paused: false,
        paused_by: None,
        paused_reason: None,
        paused_at_ms: None,
        active_batch: None,
        bisect: None,
        queue: vec![MergeTrainQueuedEntryDto {
            position: 1,
            entry: MergeTrainEntryDto {
                pr_number: 101,
                repository: "onixresearch/kiln".to_string(),
                target_branch: "dev".to_string(),
                head_sha: "head101".to_string(),
                change_id: Some("chg-101".to_string()),
                author: "alice".to_string(),
                reviewed: true,
                last_green_ms: 10_000,
                enqueued_at_ms: 10_500,
                touched_paths: vec![
                    "Cargo.lock".to_string(),
                    "crates/foo/src/lib.rs".to_string(),
                ],
                fifo_skips: 2,
            },
        }],
        metrics: MergeTrainMetricsDto {
            enqueued_total: 10,
            landed_total: 8,
            conflict_aware_reorders_total: 4,
            ..MergeTrainMetricsDto::default()
        },
        policy: Some(MergeTrainPolicySummaryDto {
            grouping_mode: "conflict_aware".to_string(),
            max_batch_size: 5,
            batch_wait_ms: 1_800_000,
            green_window_ms: 28_800_000,
            max_conflict_iterations: 3,
            max_fifo_skips: 3,
            allowlist_rules_count: 3,
            allowlist_rules: vec![
                MergeTrainAllowlistRuleDto {
                    matcher: MergeTrainPathMatchRuleDto::Exact("Cargo.lock".to_string()),
                    regenerator_id: "cargo-lock".to_string(),
                },
                MergeTrainAllowlistRuleDto {
                    matcher: MergeTrainPathMatchRuleDto::GlobSuffix("*.lock".to_string()),
                    regenerator_id: "lockfile-regen".to_string(),
                },
                MergeTrainAllowlistRuleDto {
                    matcher: MergeTrainPathMatchRuleDto::Prefix("generated/".to_string()),
                    regenerator_id: "codegen".to_string(),
                },
            ],
        }),
        next_batch_preview: Some(MergeTrainNextBatchPreviewDto {
            planned_prs: vec![101, 103],
            skipped_prs: vec![MergeTrainSkippedPrPreviewDto {
                pr_number: 102,
                overlapping_paths: vec!["crates/foo/src/lib.rs".to_string()],
                overlapping_prs: vec![101],
                fifo_skips: 3,
                is_barrier: true,
            }],
            barrier_pr: Some(102),
            wait_remaining_ms: 45_000,
            flush_ready: false,
        }),
        recent_events: vec![MergeTrainEventDto {
            schema_version: 1,
            kind: "logic_conflict_kickback".to_string(),
            repository: "onixresearch/kiln".to_string(),
            target_branch: "dev".to_string(),
            timestamp_ms: 20_000,
            batch_id: Some("mtb-0123456789abcdef".to_string()),
            pr_numbers: vec![101, 102],
            landed_sha: None,
            base_sha: Some("0123456789abcdef".to_string()),
            conflicts: vec![MergeTrainConflictLocationDto {
                path: "crates/foo/src/lib.rs".to_string(),
                line: Some(88),
            }],
            actor: Some("kiln-fleet".to_string()),
            details: Some("non-mechanical conflict".to_string()),
        }],
    };

    let rich_json = serde_json::to_string(&rich).unwrap_or_default();
    assert!(rich_json.contains(r#""kind":"exact","pattern":"Cargo.lock""#));
    assert!(rich_json.contains(r#""kind":"glob_suffix","pattern":"*.lock""#));
    assert!(rich_json.contains(r#""kind":"prefix","pattern":"generated/""#));
    assert!(rich_json.contains(r#""grouping_mode":"conflict_aware""#));
    assert!(rich_json.contains(r#""conflict_aware_reorders_total":4"#));
    assert_eq!(
        serde_json::from_str::<MergeTrainStatusDto>(&rich_json).ok(),
        Some(rich)
    );

    // Negative: malformed PathMatchRule tag, missing required pr_number on skipped preview,
    // and missing required kind on MergeTrainEventDto must fail deserialization.
    assert!(
        serde_json::from_str::<MergeTrainAllowlistRuleDto>(
            r#"{"matcher":{"kind":"regex","pattern":".*"},"regenerator_id":"r"}"#
        )
        .is_err()
    );
    assert!(serde_json::from_str::<MergeTrainSkippedPrPreviewDto>(r#"{"fifo_skips":1}"#).is_err());
    assert!(serde_json::from_str::<MergeTrainEventDto>(r#"{"schema_version":1}"#).is_err());
}

#[test]
fn slurm_submit_request_backward_compat_and_dag_fields_roundtrip() {
    use crate::wire_types::SlurmSubmitRequest;
    use alloc::string::ToString;
    use alloc::vec;

    // Legacy payload lacking depends_on_job_ids, working_dir, repository, and change_id
    // must deserialize cleanly with empty/None defaults and omit those fields on serialize.
    let legacy_json = r#"{
        "partition": "fleet",
        "cpus": 4,
        "memory_mb": 8192,
        "time_limit_minutes": 30,
        "command": ["omp", "run"]
    }"#;
    let parsed_legacy = serde_json::from_str::<SlurmSubmitRequest>(legacy_json).ok();
    assert!(parsed_legacy.is_some());
    if let Some(req) = parsed_legacy {
        assert_eq!(req.gpus, 0);
        assert!(req.depends_on_job_ids.is_empty());
        assert_eq!(req.working_dir, None);
        assert_eq!(req.repository, None);
        assert_eq!(req.change_id, None);
        let reencoded = serde_json::to_string(&req).unwrap_or_default();
        assert!(!reencoded.contains("depends_on_job_ids"));
        assert!(!reencoded.contains("working_dir"));
        assert!(!reencoded.contains("repository"));
        assert!(!reencoded.contains("change_id"));
    }

    // Extended payload with Slurm DAG dependency and Cairn provenance fields roundtrips.
    let full = SlurmSubmitRequest {
        partition: "fleet".to_string(),
        cpus: 8,
        memory_mb: 16_384,
        gpus: 0,
        time_limit_minutes: 60,
        command: vec!["claude".to_string(), "--print".to_string()],
        work_id: None,
        tenant: None,
        job_label: Some("cairn-node-b".to_string()),
        expected_rv: Some(9),
        depends_on_job_ids: vec!["101".to_string(), "102".to_string()],
        working_dir: Some("/home/brittonr/git/OnixResearch/kiln".to_string()),
        repository: Some("onixresearch/kiln".to_string()),
        change_id: Some("wire-cairn-slurm-dag".to_string()),
    };
    let encoded = serde_json::to_string(&full).unwrap_or_default();
    assert!(encoded.contains("\"depends_on_job_ids\":[\"101\",\"102\"]"));
    assert!(encoded.contains("\"working_dir\":\"/home/brittonr/git/OnixResearch/kiln\""));
    assert!(encoded.contains("\"repository\":\"onixresearch/kiln\""));
    assert!(encoded.contains("\"change_id\":\"wire-cairn-slurm-dag\""));
    assert_eq!(
        serde_json::from_str::<SlurmSubmitRequest>(&encoded).ok(),
        Some(full)
    );

    // Negative: unknown field rejected and missing required fields rejected.
    assert!(
        serde_json::from_str::<SlurmSubmitRequest>(
            r#"{
                "partition": "fleet",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["omp"],
                "unexpected": true
            }"#
        )
        .is_err()
    );
    assert!(serde_json::from_str::<SlurmSubmitRequest>(r#"{"partition":"fleet"}"#).is_err());
}

#[test]
fn projects_sync_cairns_dtos_roundtrip_and_reject_invalid() {
    use crate::wire_types::{
        CairnAutoImportSummaryDto, ProjectsSyncCairnsRequest, ProjectsSyncCairnsResponse,
    };
    use alloc::string::ToString;
    use alloc::vec;

    // Default / empty request syncs all enrolled projects with include_incomplete = false.
    let default_req = ProjectsSyncCairnsRequest::default();
    let default_json = serde_json::to_string(&default_req).unwrap_or_default();
    assert!(!default_json.contains("\"repository\""));
    assert_eq!(
        serde_json::from_str::<ProjectsSyncCairnsRequest>("{}").ok(),
        Some(default_req)
    );

    let scoped_req = ProjectsSyncCairnsRequest {
        repository: Some("onixresearch/kiln".to_string()),
        include_incomplete: true,
    };
    let scoped_json = serde_json::to_string(&scoped_req).unwrap_or_default();
    assert!(scoped_json.contains("\"repository\":\"onixresearch/kiln\""));
    assert!(scoped_json.contains("\"include_incomplete\":true"));
    assert_eq!(
        serde_json::from_str::<ProjectsSyncCairnsRequest>(&scoped_json).ok(),
        Some(scoped_req)
    );

    // Negative: unknown fields rejected on ProjectsSyncCairnsRequest.
    assert!(
        serde_json::from_str::<ProjectsSyncCairnsRequest>(
            r#"{"repository":"onixresearch/kiln","extra":1}"#
        )
        .is_err()
    );

    // Minimal CairnAutoImportSummaryDto defaults list/counter fields cleanly.
    let minimal_summary =
        serde_json::from_str::<CairnAutoImportSummaryDto>(r#"{"repository":"onixresearch/kiln"}"#)
            .ok();
    assert_eq!(
        minimal_summary,
        Some(CairnAutoImportSummaryDto {
            repository: "onixresearch/kiln".to_string(),
            imported: vec![],
            skipped: vec![],
            failed: vec![],
            total_scanned: 0,
            imported_at_ms: 0,
        })
    );

    let response = ProjectsSyncCairnsResponse {
        summaries: vec![CairnAutoImportSummaryDto {
            repository: "onixresearch/kiln".to_string(),
            imported: vec!["add-dag-a".to_string(), "add-dag-b".to_string()],
            skipped: vec!["already-imported".to_string()],
            failed: vec!["broken-spec".to_string()],
            total_scanned: 4,
            imported_at_ms: 1_764_618_200_000,
        }],
        total_imported: 2,
        total_skipped: 1,
        total_failed: 1,
    };
    let resp_json = serde_json::to_string(&response).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<ProjectsSyncCairnsResponse>(&resp_json).ok(),
        Some(response)
    );

    // Negative: missing required fields rejected.
    assert!(serde_json::from_str::<CairnAutoImportSummaryDto>("{}").is_err());
    assert!(serde_json::from_str::<ProjectsSyncCairnsResponse>(r#"{"summaries":[]}"#).is_err());
}

#[test]
fn slurm_cairn_dag_launch_dtos_roundtrip_and_reject_invalid() {
    use crate::wire_types::{
        SlurmCairnDagLaunchRequest, SlurmCairnDagLaunchResponse, SlurmCairnDagNodeDto,
    };
    use alloc::string::ToString;
    use alloc::vec;

    // Minimal launch request defaults all optional knobs to None and dry_run to false.
    let minimal_req =
        serde_json::from_str::<SlurmCairnDagLaunchRequest>(r#"{"repository":"onixresearch/kiln"}"#)
            .ok();
    assert_eq!(
        minimal_req,
        Some(SlurmCairnDagLaunchRequest {
            repository: "onixresearch/kiln".to_string(),
            root_change_id: None,
            agent_kind: None,
            partition: None,
            cpus: None,
            memory_mb: None,
            time_limit_minutes: None,
            dry_run: false,
        })
    );
    if let Some(req) = minimal_req {
        let encoded = serde_json::to_string(&req).unwrap_or_default();
        assert!(!encoded.contains("root_change_id"));
        assert!(!encoded.contains("agent_kind"));
        assert!(!encoded.contains("partition"));
        assert!(!encoded.contains("cpus"));
        assert!(!encoded.contains("memory_mb"));
        assert!(!encoded.contains("time_limit_minutes"));
    }

    let full_req = SlurmCairnDagLaunchRequest {
        repository: "onixresearch/kiln".to_string(),
        root_change_id: Some("dag-root".to_string()),
        agent_kind: Some("omp".to_string()),
        partition: Some("fleet".to_string()),
        cpus: Some(8),
        memory_mb: Some(16_384),
        time_limit_minutes: Some(90),
        dry_run: true,
    };
    let full_req_json = serde_json::to_string(&full_req).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<SlurmCairnDagLaunchRequest>(&full_req_json).ok(),
        Some(full_req)
    );

    // Negative: missing repository, unknown fields, and wrong types rejected.
    assert!(serde_json::from_str::<SlurmCairnDagLaunchRequest>("{}").is_err());
    assert!(
        serde_json::from_str::<SlurmCairnDagLaunchRequest>(
            r#"{"repository":"onixresearch/kiln","bogus":true}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<SlurmCairnDagLaunchRequest>(
            r#"{"repository":"onixresearch/kiln","cpus":"eight"}"#
        )
        .is_err()
    );

    // Minimal node DTO defaults depends_on and omits None fields on serialize.
    let minimal_node =
        serde_json::from_str::<SlurmCairnDagNodeDto>(r#"{"change_id":"node-a","stage":"ready"}"#)
            .ok();
    assert_eq!(
        minimal_node,
        Some(SlurmCairnDagNodeDto {
            change_id: "node-a".to_string(),
            stage: "ready".to_string(),
            depends_on: vec![],
            slurm_job_id: None,
            correlation_id: None,
            dependency_expr: None,
            skipped_reason: None,
        })
    );
    if let Some(node) = minimal_node {
        let encoded = serde_json::to_string(&node).unwrap_or_default();
        assert!(!encoded.contains("slurm_job_id"));
        assert!(!encoded.contains("correlation_id"));
        assert!(!encoded.contains("dependency_expr"));
        assert!(!encoded.contains("skipped_reason"));
    }

    let response = SlurmCairnDagLaunchResponse {
        wave_id: "wave-0123456789abcdef".to_string(),
        repository: "onixresearch/kiln".to_string(),
        agent_kind: "omp".to_string(),
        partition: "fleet".to_string(),
        dry_run: false,
        submitted_count: 2,
        skipped_count: 1,
        nodes: vec![
            SlurmCairnDagNodeDto {
                change_id: "node-a".to_string(),
                stage: "ready".to_string(),
                depends_on: vec![],
                slurm_job_id: Some("101".to_string()),
                correlation_id: Some("0123456789abcdef".repeat(4)),
                dependency_expr: None,
                skipped_reason: None,
            },
            SlurmCairnDagNodeDto {
                change_id: "node-b".to_string(),
                stage: "ready".to_string(),
                depends_on: vec!["node-a".to_string()],
                slurm_job_id: Some("102".to_string()),
                correlation_id: Some("fedcba9876543210".repeat(4)),
                dependency_expr: Some("afterok:101".to_string()),
                skipped_reason: None,
            },
            SlurmCairnDagNodeDto {
                change_id: "node-c".to_string(),
                stage: "proposal".to_string(),
                depends_on: vec!["node-b".to_string()],
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr: None,
                skipped_reason: Some("stage proposal not ready".to_string()),
            },
        ],
    };
    let resp_json = serde_json::to_string(&response).unwrap_or_default();
    assert!(resp_json.contains("\"dependency_expr\":\"afterok:101\""));
    assert!(resp_json.contains("\"skipped_reason\":\"stage proposal not ready\""));
    assert_eq!(
        serde_json::from_str::<SlurmCairnDagLaunchResponse>(&resp_json).ok(),
        Some(response)
    );

    // Negative: missing required fields rejected.
    assert!(serde_json::from_str::<SlurmCairnDagNodeDto>(r#"{"stage":"ready"}"#).is_err());
    assert!(
        serde_json::from_str::<SlurmCairnDagLaunchResponse>(
            r#"{"repository":"onixresearch/kiln"}"#
        )
        .is_err()
    );
}
