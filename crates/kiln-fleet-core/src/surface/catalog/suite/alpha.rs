#[test]
fn registry_validates_cleanly() {
    assert_eq!(
        super::super::check::validate_rpc_registry(super::super::model::FLEET_RPC_REGISTRY),
        Ok(())
    );
    assert_eq!(super::super::model::FLEET_RPC_REGISTRY.len(), 126);
    assert_eq!(
        super::super::model::FLEET_RPC_REGISTRY.len(),
        crate::routes::FleetRpcId::COUNT
    );
    for (route, spec) in crate::routes::FleetRpcId::ALL
        .iter()
        .zip(super::super::model::FLEET_RPC_REGISTRY.iter())
    {
        assert_eq!(route.spec(), *spec);
    }
}

#[test]
fn lookup_rpc_matches_core_and_work_routes() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path, expected_id) in [
        (get, "/v1/snapshot", "fleet.snapshot"),
        (get, "/v1/machines/drift", "fleet.machines.drift"),
        (get, "/v1/reconcile/plan", "fleet.reconcile.plan"),
        (get, "/v1/fleet/rollout/status", "fleet.rollout.status"),
        (post, "/v1/fleet/watchdog-probe", "fleet.watchdog.probe"),
        (post, "/v1/machines/aspen3/pause", "fleet.machines.pause"),
        (post, "/v1/machines/aspen3/forget", "fleet.machines.forget"),
        (
            post,
            "/v1/finalizers/att-1/force-clear",
            "fleet.finalizers.force_clear",
        ),
        (post, "/v1/claims/abc/widen", "fleet.claims.widen"),
        (post, "/v1/claims/abc/touched", "fleet.claims.touched"),
        (get, "/v1/claims/units", "fleet.claims.units"),
        (
            post,
            "/v1/claims/release-session",
            "fleet.claims.release_session",
        ),
        (
            post,
            "/v1/claims/renew-session",
            "fleet.claims.renew_session",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/w1:p1/capture",
            "fleet.machines.windows.capture",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/t2p/send",
            "fleet.machines.windows.send",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/t2p/keys",
            "fleet.machines.windows.keys",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/t2p/interrupt",
            "fleet.machines.windows.interrupt",
        ),
        (post, "/v1/work/admit", "fleet.work.admit"),
        (post, "/v1/work/abc123/priority", "fleet.work.priority"),
        (post, "/v1/work/abc123/cancel", "fleet.work.cancel"),
    ] {
        assert_eq!(
            super::super::resolve::lookup_rpc(method, path).map(|spec| spec.id),
            Some(expected_id)
        );
    }
    for (path, expected_id) in [
        ("/v1/work/abc123/reset-budget", "fleet.work.reset_budget"),
        ("/v1/work/abc123/promote-fleet", "fleet.work.promote_fleet"),
    ] {
        assert_eq!(
            super::super::resolve::lookup_rpc(post, path).map(|spec| spec.id),
            Some(expected_id)
        );
    }
    let renew = super::super::resolve::lookup_rpc(post, "/v1/claims/renew-session");
    assert_eq!(
        renew.map(|spec| spec.access),
        Some(super::super::model::AccessTier::PeerWrite)
    );
    assert_eq!(
        renew.map(|spec| spec.web_proxy),
        Some(super::super::model::WebProxyPolicy::ExactPath)
    );
}

#[test]
fn lookup_rpc_matches_tokens_remediate_and_merge_routes() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path, expected_id) in [
        (
            post,
            "/v1/workload-identity/token",
            "fleet.workload_identity.token",
        ),
        (get, "/v1/tokens", "fleet.tokens.list"),
        (post, "/v1/tokens", "fleet.tokens.create"),
        (post, "/v1/tokens/tok-1/revoke", "fleet.tokens.revoke"),
        (get, "/v1/approvals", "fleet.approvals.list"),
        (
            post,
            "/v1/approvals/app-1/approve",
            "fleet.approvals.approve",
        ),
        (post, "/v1/remediate/plan", "fleet.remediate.plan"),
        (post, "/v1/config/reload", "fleet.config.reload"),
        (post, "/v1/remediate/apply", "fleet.remediate.apply"),
        (post, "/v1/compute/scale/plan", "fleet.compute.scale_plan"),
        (post, "/v1/compute/scale/apply", "fleet.compute.scale_apply"),
        (get, "/v1/merge-train/status", "fleet.merge_train.status"),
        (post, "/v1/merge-train/enqueue", "fleet.merge_train.enqueue"),
        (post, "/v1/merge-train/dequeue", "fleet.merge_train.dequeue"),
        (post, "/v1/merge-train/pause", "fleet.merge_train.pause"),
        (post, "/v1/merge-train/resume", "fleet.merge_train.resume"),
        (post, "/v1/merge-train/reorder", "fleet.merge_train.reorder"),
        (post, "/v1/merge-train/flush", "fleet.merge_train.flush"),
        (
            post,
            "/v1/merge-train/derivation",
            "fleet.merge_train.attach_derivation",
        ),
        (
            post,
            "/v1/merge-train/proof",
            "fleet.merge_train.record_proof",
        ),
        (get, "/v1/projects", "fleet.projects.list"),
        (post, "/v1/projects/enroll", "fleet.projects.enroll"),
        (post, "/v1/projects/remove", "fleet.projects.remove"),
        (
            post,
            "/v1/projects/sync-cairns",
            "fleet.projects.sync_cairns",
        ),
    ] {
        assert_eq!(
            super::super::resolve::lookup_rpc(method, path).map(|spec| spec.id),
            Some(expected_id)
        );
    }
    for path in [
        "/v1/merge-train/flush",
        "/v1/merge-train/derivation",
        "/v1/merge-train/proof",
        "/v1/projects/sync-cairns",
    ] {
        let spec = super::super::resolve::lookup_rpc(post, path);
        assert_eq!(
            spec.map(|s| s.access),
            Some(super::super::model::AccessTier::OperatorWrite)
        );
        assert_eq!(
            spec.map(|s| s.web_proxy),
            Some(super::super::model::WebProxyPolicy::ExactPath)
        );
    }
}

#[test]
fn lookup_rpc_matches_cairn_and_windows_routes() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path, expected_id) in [
        (get, "/v1/cairn/changes", "fleet.cairn.changes"),
        (get, "/v1/cairn/detail", "fleet.cairn.detail"),
        (post, "/v1/cairn/create", "fleet.cairn.create"),
        (post, "/v1/cairn/artifact", "fleet.cairn.artifact"),
        (post, "/v1/cairn/validate", "fleet.cairn.validate"),
        (post, "/v1/cairn/depend", "fleet.cairn.depend"),
        (post, "/v1/cairn/promote", "fleet.cairn.promote"),
        (post, "/v1/cairn/archive", "fleet.cairn.archive"),
        (get, "/v1/whoami", "fleet.whoami"),
        (get, "/v1/windows", "fleet.windows.list"),
        (
            get,
            "/v1/machines/aspen3/windows/t2p/control",
            "fleet.machines.windows.control.get",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/t2p/control/acquire",
            "fleet.machines.windows.control.acquire",
        ),
        (
            post,
            "/v1/machines/aspen3/windows/t2p/control/release",
            "fleet.machines.windows.control.release",
        ),
        (
            get,
            "/v1/machines/aspen3/windows/w1:p1/stream",
            "fleet.machines.windows.stream",
        ),
        (get, "/v1/presence", "fleet.presence.list"),
        (post, "/v1/presence", "fleet.presence.heartbeat"),
        (get, "/v1/fairness", "fleet.fairness.status"),
    ] {
        assert_eq!(
            super::super::resolve::lookup_rpc(method, path).map(|spec| spec.id),
            Some(expected_id)
        );
    }
}

#[test]
fn lookup_rpc_matches_slurm_and_hc_routes() {
    let get = super::super::model::HttpMethod::Get;
    let post = super::super::model::HttpMethod::Post;
    for (method, path, expected_id) in [
        (get, "/v1/slurm/status", "fleet.slurm.status"),
        (post, "/v1/slurm/submit", "fleet.slurm.submit"),
        (get, "/v1/slurm/jobs/job-42", "fleet.slurm.jobs.get"),
        (
            post,
            "/v1/slurm/jobs/job-42/cancel",
            "fleet.slurm.jobs.cancel",
        ),
        (
            post,
            "/v1/slurm/cairn-dag/launch",
            "fleet.slurm.cairn_dag_launch",
        ),
        (get, "/v1/hc/connections", "fleet.hc.connections.list"),
        (
            post,
            "/v1/hc/connections/register",
            "fleet.hc.connections.register",
        ),
        (
            post,
            "/v1/hc/connections/remove",
            "fleet.hc.connections.remove",
        ),
    ] {
        assert_eq!(
            super::super::resolve::lookup_rpc(method, path).map(|spec| spec.id),
            Some(expected_id)
        );
    }
    let dag = super::super::resolve::lookup_rpc(post, "/v1/slurm/cairn-dag/launch");
    assert_eq!(
        dag.map(|s| s.access),
        Some(super::super::model::AccessTier::OperatorWrite)
    );
    assert_eq!(
        dag.map(|s| s.web_proxy),
        Some(super::super::model::WebProxyPolicy::ExactPath)
    );
    assert_eq!(
        super::super::resolve::lookup_rpc(get, "/v1/hc/connections").map(|s| s.access),
        Some(super::super::model::AccessTier::PublicRead)
    );
    for path in ["/v1/hc/connections/register", "/v1/hc/connections/remove"] {
        assert_eq!(
            super::super::resolve::lookup_rpc(post, path).map(|s| s.access),
            Some(super::super::model::AccessTier::PeerWrite)
        );
    }
}
