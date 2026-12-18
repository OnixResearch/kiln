#[test]
fn lookup_mcp_tool_resolves_registered_tools() {
    for (tool, expected_id) in [
        ("kiln_claims", "fleet.claims.list"),
        ("kiln_drift", "fleet.machines.drift"),
        ("kiln_machine_pause", "fleet.machines.pause"),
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
        ("kiln_touched", "fleet.claims.touched"),
        ("kiln_claim_units", "fleet.claims.units"),
        ("kiln_release_session", "fleet.claims.release_session"),
        (
            "kiln_merge_train_attach_derivation",
            "fleet.merge_train.attach_derivation",
        ),
        (
            "kiln_merge_train_record_proof",
            "fleet.merge_train.record_proof",
        ),
    ] {
        assert_eq!(
            super::super::resolve::lookup_mcp_tool(tool).map(|spec| spec.id),
            Some(expected_id),
            "{tool}"
        );
    }
    assert_eq!(
        super::super::resolve::lookup_mcp_tool("kiln_nonexistent"),
        None
    );
    assert_eq!(super::super::resolve::lookup_mcp_tool(""), None);
    assert_eq!(super::super::resolve::lookup_mcp_tool("kiln claims"), None);
}

#[test]
fn registry_matches_authority_entry_points_fleet_api() {
    let authority_fleet_routes: alloc::collections::BTreeSet<&str> =
        crate::implementation::authority::ENTRY_POINTS
            .iter()
            .filter(|entry| entry.path == crate::implementation::authority::FLEET_API)
            .map(|entry| entry.item)
            .collect();

    let mut registry_routes = alloc::collections::BTreeSet::new();
    for spec in super::super::model::FLEET_RPC_REGISTRY {
        let expected = alloc::format!("{} {}", spec.method.as_str(), spec.path);
        assert_eq!(spec.authority_route, expected, "{}", spec.id);
        assert!(registry_routes.insert(spec.authority_route), "{}", spec.id);

        if let Some(entry) = crate::implementation::authority::ENTRY_POINTS
            .iter()
            .find(|e| {
                e.path == crate::implementation::authority::FLEET_API
                    && e.item == spec.authority_route
            })
        {
            let is_valid_mapping = matches!(
                (spec.access, entry.class),
                (
                    super::super::model::AccessTier::PublicRead,
                    crate::implementation::authority::EntryClass::ObservationOnly
                ) | (
                    super::super::model::AccessTier::PeerWrite
                        | super::super::model::AccessTier::OperatorWrite,
                    crate::implementation::authority::EntryClass::Protected(_)
                        | crate::implementation::authority::EntryClass::Reconcile(_)
                        | crate::implementation::authority::EntryClass::OperatorConfig,
                )
            ) || (spec.access
                == super::super::model::AccessTier::OperatorWrite
                && entry.class == crate::implementation::authority::EntryClass::ObservationOnly
                && spec.path.starts_with("/v1/placement/"));
            assert!(
                is_valid_mapping,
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
fn web_proxy_admission_admits_allowed_routes() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path) in [
        (get, "/v1/snapshot"),
        (post, "/v1/machines/aspen3/pause"),
        (get, "/v1/placement/guest-move"),
        (get, "/v1/reconcile/plan"),
        (post, "/v1/workload-identity/token"),
        (get, "/v1/tokens"),
        (post, "/v1/tokens"),
        (post, "/v1/tokens/tok-1/revoke"),
        (get, "/v1/approvals"),
        (post, "/v1/approvals/app-1/approve"),
        (post, "/v1/remediate/plan"),
        (post, "/v1/config/reload"),
        (post, "/v1/remediate/apply"),
        (post, "/v1/compute/scale/plan"),
        (post, "/v1/compute/scale/apply"),
        (get, "/v1/merge-train/status"),
        (post, "/v1/merge-train/enqueue"),
        (post, "/v1/merge-train/dequeue"),
        (post, "/v1/merge-train/pause"),
        (post, "/v1/merge-train/resume"),
        (post, "/v1/merge-train/reorder"),
        (post, "/v1/merge-train/flush"),
        (post, "/v1/merge-train/derivation"),
        (post, "/v1/merge-train/proof"),
        (get, "/v1/projects"),
        (post, "/v1/projects/enroll"),
        (post, "/v1/projects/remove"),
        (post, "/v1/projects/sync-cairns"),
    ] {
        assert!(super::super::resolve::is_web_proxy_admitted(method, path));
    }
}

#[test]
fn web_proxy_admission_admits_cairn_windows_slurm_and_rejects_denied() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path) in [
        (get, "/v1/cairn/changes"),
        (get, "/v1/cairn/detail"),
        (post, "/v1/cairn/create"),
        (post, "/v1/cairn/artifact"),
        (post, "/v1/cairn/validate"),
        (post, "/v1/cairn/depend"),
        (post, "/v1/cairn/promote"),
        (post, "/v1/cairn/archive"),
        (get, "/v1/whoami"),
        (get, "/v1/windows"),
        (get, "/v1/machines/aspen3/windows/t2p/control"),
        (post, "/v1/machines/aspen3/windows/t2p/control/acquire"),
        (post, "/v1/machines/aspen3/windows/t2p/control/release"),
        (get, "/v1/machines/aspen3/windows/t2p/stream"),
        (get, "/v1/presence"),
        (post, "/v1/presence"),
        (get, "/v1/fairness"),
        (post, "/v1/claims/renew-session"),
        (post, "/v1/claims/abc/touched"),
        (get, "/v1/claims/units"),
        (post, "/v1/claims/release-session"),
        (get, "/v1/slurm/status"),
        (post, "/v1/slurm/submit"),
        (get, "/v1/slurm/jobs/job-42"),
        (post, "/v1/slurm/jobs/job-42/cancel"),
        (post, "/v1/slurm/cairn-dag/launch"),
        (get, "/v1/hc/connections"),
        (post, "/v1/hc/connections/register"),
        (post, "/v1/hc/connections/remove"),
    ] {
        assert!(super::super::resolve::is_web_proxy_admitted(method, path));
    }
    for (method, path) in [
        (post, "/v1/claims/abc/widen"),
        (post, "/v1/attempts/att-1/handoff"),
        (post, "/v1/swarms"),
        (get, "/v1/merge-train/flush"),
        (get, "/v1/merge-train/derivation"),
        (get, "/v1/merge-train/proof"),
        (get, "/v1/projects/sync-cairns"),
        (get, "/v1/claims/renew-session"),
        (get, "/v1/slurm/cairn-dag/launch"),
        (post, "/v1/slurm/status"),
        (get, "/v1/slurm/submit"),
        (get, "/v1/slurm/jobs/job-42/cancel"),
        (post, "/v1/hc/connections"),
        (get, "/v1/hc/connections/register"),
        (get, "/v1/hc/connections/remove"),
        (get, "/v1/machines/%2e%2e/pause"),
        (get, "/v1/unknown"),
    ] {
        assert!(!super::super::resolve::is_web_proxy_admitted(method, path));
    }
}
