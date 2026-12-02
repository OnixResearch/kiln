pub(super) fn get_artifacts(
    db: Option<&std::path::Path>,
    profile: Option<&super::super::ExecutionArtifactsProfile>,
    target: &str,
    is_restricted_projection: bool,
) -> crate::engine::ApiResponse {
    super::super::handle(&super::super::ArtifactHttpRequest {
        database: db,
        profile,
        method: "GET",
        target,
        role: crate::engine::Role::Operator,
        is_restricted_projection,
        body: &[],
    })
}

fn ptr<'a>(value: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    value.pointer(path)
}

fn assert_disk_failures(
    root: &std::path::Path,
    db: &std::path::Path,
    loaded: &super::super::ExecutionArtifactsProfile,
    artifacts_dir: &std::path::Path,
    target: &str,
) -> super::support::TestResult {
    assert_eq!(get_artifacts(Some(db), None, target, false).status, 503);

    let absent = get_artifacts(Some(db), Some(loaded), target, false);
    assert_eq!(absent.status, 200);
    let absent_json: serde_json::Value = serde_json::from_slice(&absent.body)?;
    assert_eq!(
        ptr(&absent_json, "/status"),
        Some(&serde_json::json!("unavailable"))
    );
    assert_eq!(
        ptr(&absent_json, "/reason"),
        Some(&serde_json::json!("artifact_absent"))
    );
    assert_eq!(
        ptr(&absent_json, "/graph/status"),
        Some(&serde_json::json!("unavailable"))
    );
    assert_eq!(
        ptr(&absent_json, "/logs/status"),
        Some(&serde_json::json!("unavailable"))
    );

    let outside = root.join("outside.json");
    std::fs::write(&outside, b"{}")?;
    let artifact_file = artifacts_dir.join("execution-exec-real-1.json");
    std::os::unix::fs::symlink(&outside, &artifact_file)?;
    let symlink_res = get_artifacts(Some(db), Some(loaded), target, false);
    assert_eq!(symlink_res.status, 503);
    let symlink_json: serde_json::Value = serde_json::from_slice(&symlink_res.body)?;
    assert_eq!(
        ptr(&symlink_json, "/code"),
        Some(&serde_json::json!("execution_artifacts_unsafe_path"))
    );
    std::fs::remove_file(&artifact_file)?;

    let mut oversized_profile = loaded.clone();
    oversized_profile.bounds.max_artifact_bytes = 64;
    std::fs::write(&artifact_file, vec![b' '; 65])?;
    let oversized_res = get_artifacts(Some(db), Some(&oversized_profile), target, false);
    assert_eq!(oversized_res.status, 503);
    let oversized_json: serde_json::Value = serde_json::from_slice(&oversized_res.body)?;
    assert_eq!(
        ptr(&oversized_json, "/code"),
        Some(&serde_json::json!("execution_artifacts_oversized"))
    );

    std::fs::write(&artifact_file, b"{not-json")?;
    let malformed_res = get_artifacts(Some(db), Some(loaded), target, false);
    assert_eq!(malformed_res.status, 503);
    let malformed_json: serde_json::Value = serde_json::from_slice(&malformed_res.body)?;
    assert_eq!(
        ptr(&malformed_json, "/code"),
        Some(&serde_json::json!("execution_artifacts_malformed"))
    );
    Ok(())
}

fn assert_route_capabilities_and_edge_cases(
    root: &std::path::Path,
    db: &std::path::Path,
    loaded: &super::super::ExecutionArtifactsProfile,
    artifacts_dir: &std::path::Path,
    ids: (
        &kiln_core::types::ContentId,
        &kiln_core::types::ContentId,
        u64,
    ),
) -> super::support::TestResult {
    super::checks::assert_unadmitted_and_unstarted_routes(root, artifacts_dir)?;
    let (work, attempt, fence) = ids;
    let target = format!(
        "{}?attempt={}&fence={fence}&work={}",
        super::super::ROUTE,
        attempt.as_str(),
        work.as_str()
    );
    let mut unsafe_attempt = super::support::sample_attempt(
        work,
        attempt,
        fence,
        Some(super::support::ext_ref(
            "lattice",
            "workflow",
            "../etc/passwd",
        )?),
    )?;
    unsafe_attempt.workflow = Some(super::support::ext_ref(
        "lattice",
        "workflow",
        "../etc/passwd",
    )?);
    assert_eq!(
        super::super::select_admitted_route(loaded, &unsafe_attempt),
        super::super::RouteSelection::UnsafeIdentity
    );

    let mut partial_profile = loaded.clone();
    if let Some(first) = partial_profile.routes.first_mut() {
        first.supports_graph = false;
        first.supports_logs = true;
    }
    let partial_res = get_artifacts(Some(db), Some(&partial_profile), &target, false);
    assert_eq!(partial_res.status, 200);
    let partial_json: serde_json::Value = serde_json::from_slice(&partial_res.body)?;
    assert_eq!(
        ptr(&partial_json, "/status"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(
        ptr(&partial_json, "/graph/status"),
        Some(&serde_json::json!("unsupported"))
    );
    assert_eq!(
        ptr(&partial_json, "/graph/reason"),
        Some(&serde_json::json!("graph_unsupported"))
    );
    assert_eq!(
        ptr(&partial_json, "/graph/nodes"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        ptr(&partial_json, "/logs/status"),
        Some(&serde_json::json!("available"))
    );

    let wrong_db = root.join("other.sqlite");
    assert_eq!(
        get_artifacts(Some(&wrong_db), Some(loaded), &target, false).status,
        503
    );
    Ok(())
}

// r[verify kiln.fleet.operator_plane.scenario.stuck]
#[test]
fn http_route_serves_admitted_and_refuses_unadmitted_symlinks_and_mismatches()
-> super::support::TestResult {
    let root = tempfile::tempdir()?;
    let db = root.path().join("owner.sqlite");
    let artifacts_dir = root.path().join("artifacts");
    std::fs::create_dir(&artifacts_dir)?;
    let exec = super::support::ext_ref("lattice", "workflow", "exec-real-1")?;
    let (work, attempt, fence) = super::support::seed_ledger_db(&db, Some(&exec))?;
    let profile = super::support::sample_profile(&db, &artifacts_dir);
    let profile_path = root.path().join("artifacts-profile.json");
    std::fs::write(&profile_path, serde_json::to_vec(&profile)?)?;
    let loaded = super::super::ExecutionArtifactsProfile::load(&profile_path)?;
    let target = format!(
        "{}?attempt={}&fence={fence}&work={}",
        super::super::ROUTE,
        attempt.as_str(),
        work.as_str()
    );
    let artifact_file = artifacts_dir.join("execution-exec-real-1.json");
    assert_disk_failures(root.path(), &db, &loaded, &artifacts_dir, &target)?;
    super::checks::assert_valid_and_mismatched_reads(
        &db,
        &loaded,
        &artifact_file,
        (&work, &attempt, fence),
        &exec,
    )?;
    assert_route_capabilities_and_edge_cases(
        root.path(),
        &db,
        &loaded,
        &artifacts_dir,
        (&work, &attempt, fence),
    )?;
    Ok(())
}
