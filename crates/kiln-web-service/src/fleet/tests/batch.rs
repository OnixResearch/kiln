#[test]
fn work_list_and_watch_queries_validate_multi_user_filters() {
    let max_owner = "a".repeat(super::super::MAX_WORK_OWNER_QUERY_BYTES);
    let max_owner_target = format!("/api/fleet/work?owner={max_owner}");
    let max_owner_expected = format!("/v1/work?owner={max_owner}");
    super::assert_allowed(&[
        ("GET", "/api/fleet/work", "/v1/work"),
        (
            "GET",
            "/api/fleet/work?repo=OnixResearch%2Fkiln&owner=alice@example.com&tenant=Team-Alpha&mine=true",
            "/v1/work?repo=onixresearch/kiln&owner=alice@example.com&tenant=team-alpha&mine=true",
        ),
        (
            "GET",
            "/api/fleet/work?mine=false&tenant=Alice%40Example.com&repo=onixresearch/kiln",
            "/v1/work?repo=onixresearch/kiln&tenant=alice@example.com&mine=false",
        ),
        (
            "GET",
            max_owner_target.as_str(),
            max_owner_expected.as_str(),
        ),
        (
            "GET",
            "/api/fleet/watch?repo=OnixResearch%2Fkiln",
            "/v1/watch?repo=onixresearch/kiln",
        ),
        (
            "GET",
            "/api/fleet/watch?repo=onixresearch/kiln&since=42&format=sse&wait_ms=1000",
            "/v1/watch?since=42&format=sse&wait_ms=1000&repo=onixresearch/kiln",
        ),
    ]);
    let oversized_owner = format!(
        "/api/fleet/work?owner={}",
        "a".repeat(super::super::MAX_WORK_OWNER_QUERY_BYTES + 1)
    );
    super::assert_rejected(&[
        ("GET", "/api/fleet/work?"),
        ("GET", "/api/fleet/work?repo=../bad"),
        ("GET", "/api/fleet/work?repo=no-slash"),
        ("GET", "/api/fleet/work?repo=a/b/c"),
        ("GET", "/api/fleet/work?repo=a%20b/c"),
        (
            "GET",
            "/api/fleet/work?repo=onixresearch/kiln&repo=onixresearch/kiln",
        ),
        ("GET", "/api/fleet/work?owner="),
        ("GET", oversized_owner.as_str()),
        ("GET", "/api/fleet/work?owner=alice=bob"),
        ("GET", "/api/fleet/work?owner=alice?x=1"),
        ("GET", "/api/fleet/work?owner=alice&owner=bob"),
        ("GET", "/api/fleet/work?tenant="),
        ("GET", "/api/fleet/work?tenant=../bad"),
        ("GET", "/api/fleet/work?tenant=.leading"),
        ("GET", "/api/fleet/work?tenant=bad/slash"),
        ("GET", "/api/fleet/work?tenant=bad%20space"),
        ("GET", "/api/fleet/work?tenant=team-a&tenant=team-b"),
        ("GET", "/api/fleet/work?mine=1"),
        ("GET", "/api/fleet/work?mine=yes"),
        ("GET", "/api/fleet/work?mine=true&mine=false"),
        ("GET", "/api/fleet/work?unknown=1"),
        ("GET", "/api/fleet/watch?repo=bad"),
        ("GET", "/api/fleet/watch?repo=../escape"),
        (
            "GET",
            "/api/fleet/watch?repo=onixresearch/kiln&repo=onixresearch/kiln",
        ),
        ("GET", "/api/fleet/watch?repo=onixresearch/kiln&unknown=1"),
    ]);
}

#[test]
fn renewal_and_slurm_routes_are_strictly_allowlisted_and_validate_params() {
    assert_eq!(
        kiln_core::fleet::routes::FleetRpcId::ClaimsRenewSession.id_param_kind(),
        kiln_core::fleet::routes::IdParamKind::None
    );
    assert_eq!(
        kiln_core::fleet::routes::FleetRpcId::SlurmStatus.id_param_kind(),
        kiln_core::fleet::routes::IdParamKind::None
    );
    assert_eq!(
        kiln_core::fleet::routes::FleetRpcId::SlurmSubmit.id_param_kind(),
        kiln_core::fleet::routes::IdParamKind::None
    );
    assert_eq!(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobGet.id_param_kind(),
        kiln_core::fleet::routes::IdParamKind::FinalizerOrTokenId
    );
    assert_eq!(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobCancel.id_param_kind(),
        kiln_core::fleet::routes::IdParamKind::FinalizerOrTokenId
    );
    let id = super::ID;
    super::assert_allowed(&[
        (
            "POST",
            "/api/fleet/claims/renew-session",
            "/v1/claims/renew-session",
        ),
        ("GET", "/api/fleet/slurm/status", "/v1/slurm/status"),
        ("POST", "/api/fleet/slurm/submit", "/v1/slurm/submit"),
        (
            "GET",
            "/api/fleet/slurm/jobs/job-42",
            "/v1/slurm/jobs/job-42",
        ),
        (
            "GET",
            "/api/fleet/slurm/jobs/SLURM_job_123-abc",
            "/v1/slurm/jobs/SLURM_job_123-abc",
        ),
        (
            "GET",
            &format!("/api/fleet/slurm/jobs/{id}"),
            &format!("/v1/slurm/jobs/{id}"),
        ),
        (
            "POST",
            "/api/fleet/slurm/jobs/job-42/cancel",
            "/v1/slurm/jobs/job-42/cancel",
        ),
        (
            "POST",
            "/api/fleet/slurm/jobs/SLURM_job_123-abc/cancel",
            "/v1/slurm/jobs/SLURM_job_123-abc/cancel",
        ),
        (
            "POST",
            &format!("/api/fleet/slurm/jobs/{id}/cancel"),
            &format!("/v1/slurm/jobs/{id}/cancel"),
        ),
    ]);
    assert_slurm_id_param_bounds();
    assert_slurm_route_rejections();
}

fn assert_slurm_id_param_bounds() {
    let max_len = kiln_core::fleet::routes::MAX_FINALIZER_OR_TOKEN_ID_BYTES;
    let max_valid_id = "a".repeat(max_len);
    let oversized_id = "a".repeat(max_len + 1);
    assert!(super::super::validate_rpc_path_params(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobGet,
        &format!("/v1/slurm/jobs/{max_valid_id}")
    ));
    assert!(super::super::validate_rpc_path_params(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobCancel,
        &format!("/v1/slurm/jobs/{max_valid_id}/cancel")
    ));
    assert!(!super::super::validate_rpc_path_params(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobGet,
        &format!("/v1/slurm/jobs/{oversized_id}")
    ));
    assert!(!super::super::validate_rpc_path_params(
        kiln_core::fleet::routes::FleetRpcId::SlurmJobCancel,
        &format!("/v1/slurm/jobs/{oversized_id}/cancel")
    ));
    for bad in [
        "",
        "..",
        "bad.id",
        "bad!id",
        "bad/id",
        "bad\x00id",
        "bad\nid",
    ] {
        assert!(!super::super::validate_rpc_path_params(
            kiln_core::fleet::routes::FleetRpcId::SlurmJobGet,
            &format!("/v1/slurm/jobs/{bad}")
        ));
        assert!(!super::super::validate_rpc_path_params(
            kiln_core::fleet::routes::FleetRpcId::SlurmJobCancel,
            &format!("/v1/slurm/jobs/{bad}/cancel")
        ));
    }
}

fn assert_slurm_route_rejections() {
    let oversized = "a".repeat(kiln_core::fleet::routes::MAX_FINALIZER_OR_TOKEN_ID_BYTES + 1);
    let oversized_get = format!("/api/fleet/slurm/jobs/{oversized}");
    let oversized_cancel = format!("/api/fleet/slurm/jobs/{oversized}/cancel");
    super::assert_rejected(&[
        ("GET", "/api/fleet/claims/renew-session"),
        ("PUT", "/api/fleet/claims/renew-session"),
        ("DELETE", "/api/fleet/claims/renew-session"),
        ("POST", "/api/fleet/slurm/status"),
        ("DELETE", "/api/fleet/slurm/status"),
        ("GET", "/api/fleet/slurm/submit"),
        ("DELETE", "/api/fleet/slurm/submit"),
        ("POST", "/api/fleet/slurm/jobs/job-42"),
        ("DELETE", "/api/fleet/slurm/jobs/job-42"),
        ("GET", "/api/fleet/slurm/jobs/job-42/cancel"),
        ("DELETE", "/api/fleet/slurm/jobs/job-42/cancel"),
        ("POST", "/api/fleet/claims/renew-session?"),
        ("POST", "/api/fleet/claims/renew-session?force=true"),
        ("GET", "/api/fleet/slurm/status?"),
        ("GET", "/api/fleet/slurm/status?partition=gpu"),
        ("POST", "/api/fleet/slurm/submit?"),
        ("POST", "/api/fleet/slurm/submit?dry_run=true"),
        ("GET", "/api/fleet/slurm/jobs/job-42?"),
        ("GET", "/api/fleet/slurm/jobs/job-42?verbose=1"),
        ("POST", "/api/fleet/slurm/jobs/job-42/cancel?"),
        ("POST", "/api/fleet/slurm/jobs/job-42/cancel?signal=KILL"),
        ("POST", "/api/fleet/claims/renew-session/"),
        ("POST", "/api/fleet/claims/renew-session/extra"),
        ("POST", "/api/fleet/claims/renew-session#frag"),
        ("POST", "/api/fleet/claims/renew-session\r\n"),
        ("GET", "/api/fleet/slurm/status/"),
        ("GET", "/api/fleet/slurm/status/extra"),
        ("GET", "/api/fleet/slurm/status#frag"),
        ("GET", "/api/fleet/slurm/status\r\n"),
        ("POST", "/api/fleet/slurm/submit/"),
        ("POST", "/api/fleet/slurm/submit/extra"),
        ("POST", "/api/fleet/slurm/submit#frag"),
        ("POST", "/api/fleet/slurm/submit\r\n"),
        ("GET", "/api/fleet/slurm/jobs/"),
        ("GET", "/api/fleet/slurm/jobs/.."),
        ("GET", "/api/fleet/slurm/jobs/../status"),
        ("GET", "/api/fleet/slurm/jobs/..%2fstatus"),
        ("GET", "/api/fleet/slurm/jobs/job..42"),
        ("GET", "/api/fleet/slurm/jobs/job.42"),
        ("GET", "/api/fleet/slurm/jobs/job/extra"),
        ("GET", "/api/fleet/slurm/jobs/job%20id"),
        ("GET", "/api/fleet/slurm/jobs/job id"),
        ("GET", "/api/fleet/slurm/jobs/job\nid"),
        ("GET", "/api/fleet/slurm/jobs/job\r\nid"),
        ("GET", "/api/fleet/slurm/jobs/job\x00id"),
        ("GET", "/api/fleet/slurm/jobs/job!42"),
        ("GET", "/api/fleet/slurm/jobs/job-42#frag"),
        ("GET", oversized_get.as_str()),
        ("POST", "/api/fleet/slurm/jobs//cancel"),
        ("POST", "/api/fleet/slurm/jobs/../cancel"),
        ("POST", "/api/fleet/slurm/jobs/..%2fcancel/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job..42/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job.42/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job/extra/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job%20id/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job id/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job\nid/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job\r\nid/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job\x00id/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job!42/cancel"),
        ("POST", "/api/fleet/slurm/jobs/job-42/cancel#frag"),
        ("POST", oversized_cancel.as_str()),
    ]);
}
