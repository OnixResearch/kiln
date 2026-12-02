pub(super) fn assert_valid_and_mismatched_reads(
    db: &std::path::Path,
    loaded: &super::super::ExecutionArtifactsProfile,
    artifact_file: &std::path::Path,
    ids: (
        &kiln_core::types::ContentId,
        &kiln_core::types::ContentId,
        u64,
    ),
    exec: &kiln_core::types::ExternalRef,
) -> super::support::TestResult {
    let (work, attempt, fence) = ids;
    let target = format!(
        "{}?attempt={}&fence={fence}&work={}",
        super::super::ROUTE,
        attempt.as_str(),
        work.as_str()
    );
    let mismatched_payload = serde_json::to_vec(&serde_json::json!({
        "schema": super::super::ARTIFACT_SCHEMA,
        "work_identity": work,
        "attempt_identity": attempt,
        "fence": fence,
        "execution": super::support::ext_ref("lattice", "workflow", "exec-stale")?,
        "observed_at_ms": crate::engine::host_time_ms().unwrap_or(10_000),
    }))?;
    std::fs::write(artifact_file, mismatched_payload)?;
    assert_eq!(
        super::endpoint::get_artifacts(Some(db), Some(loaded), &target, false).status,
        409
    );
    let stale_target = format!(
        "{}?attempt={}&fence={}&work={}",
        super::super::ROUTE,
        attempt.as_str(),
        fence + 1,
        work.as_str()
    );
    assert_eq!(
        super::endpoint::get_artifacts(Some(db), Some(loaded), &stale_target, false).status,
        409
    );
    assert_valid_read(db, loaded, artifact_file, ids, exec)
}

fn assert_valid_read(
    db: &std::path::Path,
    loaded: &super::super::ExecutionArtifactsProfile,
    artifact_file: &std::path::Path,
    ids: (
        &kiln_core::types::ContentId,
        &kiln_core::types::ContentId,
        u64,
    ),
    exec: &kiln_core::types::ExternalRef,
) -> super::support::TestResult {
    let (work, attempt, fence) = ids;
    let target = format!(
        "{}?attempt={}&fence={fence}&work={}",
        super::super::ROUTE,
        attempt.as_str(),
        work.as_str()
    );
    let now = crate::engine::host_time_ms().unwrap_or(10_000);
    let valid_payload = serde_json::to_vec(&serde_json::json!({
        "schema": super::super::ARTIFACT_SCHEMA,
        "work_identity": work,
        "attempt_identity": attempt,
        "fence": fence,
        "execution": exec,
        "observed_at_ms": now,
        "execution_state": "failed",
        "graph": {
            "nodes": [{ "id": "build", "kind": "agent", "state": "failed", "terminal": true, "successful": false }],
            "edges": []
        },
        "logs": {
            "entries": [{ "node_id": "build", "stream": "stderr", "cursor": 0, "text": "compiler failed" }]
        }
    }))?;
    std::fs::write(artifact_file, valid_payload)?;
    let ok_res = super::endpoint::get_artifacts(Some(db), Some(loaded), &target, false);
    assert_eq!(ok_res.status, 200);
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_res.body)?;
    assert_eq!(
        ok_json.pointer("/status"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(
        ok_json.pointer("/graph/status"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(
        ok_json.pointer("/graph/nodes/0/id"),
        Some(&serde_json::json!("build"))
    );
    assert_eq!(
        ok_json.pointer("/logs/status"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(
        ok_json.pointer("/logs/entries/0/text"),
        Some(&serde_json::json!("compiler failed"))
    );
    assert_eq!(
        super::endpoint::get_artifacts(Some(db), Some(loaded), &target, true).status,
        403
    );
    Ok(())
}

pub(super) fn assert_unadmitted_and_unstarted_routes(
    root: &std::path::Path,
    artifacts_dir: &std::path::Path,
) -> super::support::TestResult {
    let db2 = root.join("owner2.sqlite");
    let other_exec = super::support::ext_ref("other-provider", "session", "sess-9")?;
    let (work2, attempt2, fence2) = super::support::seed_ledger_db(&db2, Some(&other_exec))?;
    let profile2 = super::support::sample_profile(&db2, artifacts_dir);
    let target2 = format!(
        "{}?attempt={}&fence={fence2}&work={}",
        super::super::ROUTE,
        attempt2.as_str(),
        work2.as_str()
    );
    let unsupported_res =
        super::endpoint::get_artifacts(Some(&db2), Some(&profile2), &target2, false);
    assert_eq!(unsupported_res.status, 200);
    let unsupported_json: serde_json::Value = serde_json::from_slice(&unsupported_res.body)?;
    assert_eq!(
        unsupported_json.pointer("/status"),
        Some(&serde_json::json!("unsupported"))
    );
    assert_eq!(
        unsupported_json.pointer("/reason"),
        Some(&serde_json::json!("artifact_route_not_admitted"))
    );
    assert_eq!(
        unsupported_json.pointer("/graph/status"),
        Some(&serde_json::json!("unsupported"))
    );
    assert_eq!(
        unsupported_json.pointer("/logs/status"),
        Some(&serde_json::json!("unsupported"))
    );
    let db3 = root.join("owner3.sqlite");
    let (work3, attempt3, fence3) = super::support::seed_ledger_db(&db3, None)?;
    let profile3 = super::support::sample_profile(&db3, artifacts_dir);
    let target3 = format!(
        "{}?attempt={}&fence={fence3}&work={}",
        super::super::ROUTE,
        attempt3.as_str(),
        work3.as_str()
    );
    let unstarted_res =
        super::endpoint::get_artifacts(Some(&db3), Some(&profile3), &target3, false);
    assert_eq!(unstarted_res.status, 200);
    let unstarted_json: serde_json::Value = serde_json::from_slice(&unstarted_res.body)?;
    assert_eq!(
        unstarted_json.pointer("/status"),
        Some(&serde_json::json!("unavailable"))
    );
    assert_eq!(
        unstarted_json.pointer("/reason"),
        Some(&serde_json::json!("execution_not_observed"))
    );
    Ok(())
}
