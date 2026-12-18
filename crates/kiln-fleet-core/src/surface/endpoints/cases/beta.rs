#[test]
fn multi_user_window_query_kinds_expose_expected_keys() {
    assert_eq!(
        super::super::codes::FleetRpcId::Whoami.query_kind(),
        super::super::forms::QueryKind::None
    );
    assert_eq!(
        super::super::codes::FleetRpcId::WindowsList.query_kind(),
        super::super::forms::QueryKind::WindowsList
    );
    assert_eq!(
        super::super::forms::QueryKind::WindowsList.allowed_keys(),
        &["machine", "connection", "owner"]
    );
    assert_eq!(
        super::super::codes::FleetRpcId::MachinesWindowsStream.query_kind(),
        super::super::forms::QueryKind::WindowsStream
    );
    assert_eq!(
        super::super::forms::QueryKind::WindowsStream.allowed_keys(),
        &["history", "observe", "connection"]
    );
    assert_eq!(
        super::super::codes::FleetRpcId::MachinesWindowsCapture.query_kind(),
        super::super::forms::QueryKind::WindowCapture
    );
    assert_eq!(
        super::super::forms::QueryKind::WindowCapture.allowed_keys(),
        &["lines", "format", "source", "connection"]
    );
    assert_eq!(
        super::super::forms::QueryKind::WindowsConnection.allowed_keys(),
        &["connection"]
    );
    for route in [
        super::super::codes::FleetRpcId::MachinesWindowsList,
        super::super::codes::FleetRpcId::MachinesWindowsSend,
        super::super::codes::FleetRpcId::MachinesWindowsKeys,
        super::super::codes::FleetRpcId::MachinesWindowsInterrupt,
    ] {
        assert_eq!(
            route.query_kind(),
            super::super::forms::QueryKind::WindowsConnection
        );
    }
}

#[test]
fn multi_user_work_watch_and_claims_query_kinds() {
    assert_eq!(
        super::super::codes::FleetRpcId::WorkList.query_kind(),
        super::super::forms::QueryKind::WorkList
    );
    assert_eq!(
        super::super::forms::QueryKind::WorkList.allowed_keys(),
        &["repo", "owner", "tenant", "mine"]
    );
    assert_eq!(
        super::super::codes::FleetRpcId::Watch.query_kind(),
        super::super::forms::QueryKind::Watch
    );
    assert_eq!(
        super::super::forms::QueryKind::Watch.allowed_keys(),
        &["since", "format", "wait_ms", "repo"]
    );
    for route in [
        super::super::codes::FleetRpcId::PresenceList,
        super::super::codes::FleetRpcId::PresenceHeartbeat,
        super::super::codes::FleetRpcId::FairnessStatus,
        super::super::codes::FleetRpcId::ClaimsRenewSession,
        super::super::codes::FleetRpcId::ClaimsTouched,
        super::super::codes::FleetRpcId::ClaimsReleaseSession,
    ] {
        assert_eq!(route.query_kind(), super::super::forms::QueryKind::None);
    }
    assert_eq!(
        super::super::codes::FleetRpcId::ClaimsUnits.query_kind(),
        super::super::forms::QueryKind::ClaimsUnits
    );
    assert_eq!(
        super::super::forms::QueryKind::ClaimsUnits.allowed_keys(),
        &["repo", "repository"]
    );
    assert_eq!(
        super::super::codes::FleetRpcId::RolloutStatus.query_kind(),
        super::super::forms::QueryKind::RolloutStatus
    );
    assert_eq!(
        super::super::forms::QueryKind::RolloutStatus.allowed_keys(),
        &["since_seq"]
    );
    assert_eq!(
        super::super::codes::FleetRpcId::ClaimsTouched.id_param_kind(),
        super::super::forms::IdParamKind::HexIdentity
    );
    let hex = "0123456789abcdef".repeat(4);
    assert!(
        super::super::codes::FleetRpcId::ClaimsTouched
            .validate_path_params(&alloc::format!("/v1/claims/{hex}/touched"))
    );
    assert!(super::super::codes::FleetRpcId::ClaimsUnits.validate_path_params("/v1/claims/units"));
    assert!(
        super::super::codes::FleetRpcId::ClaimsReleaseSession
            .validate_path_params("/v1/claims/release-session")
    );
    assert_eq!(
        super::super::codes::FleetRpcId::ClaimsRenewSession.id_param_kind(),
        super::super::forms::IdParamKind::None
    );
    assert!(
        super::super::codes::FleetRpcId::ClaimsRenewSession
            .validate_path_params("/v1/claims/renew-session")
    );
    assert!(
        !super::super::codes::FleetRpcId::ClaimsRenewSession
            .validate_path_params("/v1/claims/other")
    );
}

#[test]
fn multi_user_slurm_routes_match_expected_params() {
    for (route, expected_id_kind) in [
        (
            super::super::codes::FleetRpcId::SlurmStatus,
            super::super::forms::IdParamKind::None,
        ),
        (
            super::super::codes::FleetRpcId::SlurmSubmit,
            super::super::forms::IdParamKind::None,
        ),
        (
            super::super::codes::FleetRpcId::SlurmJobGet,
            super::super::forms::IdParamKind::FinalizerOrTokenId,
        ),
        (
            super::super::codes::FleetRpcId::SlurmJobCancel,
            super::super::forms::IdParamKind::FinalizerOrTokenId,
        ),
    ] {
        assert_eq!(route.query_kind(), super::super::forms::QueryKind::None);
        assert_eq!(route.id_param_kind(), expected_id_kind);
    }
    let valid_hex = "0123456789abcdef".repeat(4);
    assert!(
        super::super::codes::FleetRpcId::SlurmJobGet
            .validate_path_params(&alloc::format!("/v1/slurm/jobs/{valid_hex}"))
    );
    assert!(
        super::super::codes::FleetRpcId::SlurmJobGet
            .validate_path_params("/v1/slurm/jobs/job-42_ok")
    );
    assert!(
        !super::super::codes::FleetRpcId::SlurmJobGet.validate_path_params("/v1/slurm/jobs/bad!id")
    );
    assert!(
        super::super::codes::FleetRpcId::SlurmJobCancel
            .validate_path_params("/v1/slurm/jobs/job-42/cancel")
    );
    assert!(
        !super::super::codes::FleetRpcId::SlurmJobCancel
            .validate_path_params("/v1/slurm/jobs/bad!id/cancel")
    );
}

#[test]
fn multi_user_hc_and_dag_exact_routes_validate_cleanly() {
    for (route, valid_path, bad_path) in [
        (
            super::super::codes::FleetRpcId::HcConnectionsList,
            "/v1/hc/connections",
            "/v1/hc/connections/extra",
        ),
        (
            super::super::codes::FleetRpcId::HcConnectionsRegister,
            "/v1/hc/connections/register",
            "/v1/hc/connections/other",
        ),
        (
            super::super::codes::FleetRpcId::HcConnectionsRemove,
            "/v1/hc/connections/remove",
            "/v1/hc/connections/delete",
        ),
        (
            super::super::codes::FleetRpcId::MergeTrainFlush,
            "/v1/merge-train/flush",
            "/v1/merge-train/flush/extra",
        ),
        (
            super::super::codes::FleetRpcId::MergeTrainAttachDerivation,
            "/v1/merge-train/derivation",
            "/v1/merge-train/derivation/extra",
        ),
        (
            super::super::codes::FleetRpcId::MergeTrainRecordProof,
            "/v1/merge-train/proof",
            "/v1/merge-train/proof/extra",
        ),
        (
            super::super::codes::FleetRpcId::ProjectsSyncCairns,
            "/v1/projects/sync-cairns",
            "/v1/projects/sync-cairns/extra",
        ),
        (
            super::super::codes::FleetRpcId::SlurmCairnDagLaunch,
            "/v1/slurm/cairn-dag/launch",
            "/v1/slurm/cairn-dag/launch/extra",
        ),
    ] {
        assert_eq!(route.query_kind(), super::super::forms::QueryKind::None);
        assert_eq!(
            route.id_param_kind(),
            super::super::forms::IdParamKind::None
        );
        assert!(route.validate_path_params(valid_path));
        assert!(!route.validate_path_params(bad_path));
    }
}
