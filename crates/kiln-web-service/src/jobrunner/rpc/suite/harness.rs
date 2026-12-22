use std::os::unix::fs::PermissionsExt;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct FixtureData {
    pub(super) _root: tempfile::TempDir,
    pub(super) root_path: std::path::PathBuf,
    pub(super) profile: crate::jobrunner::exec::cfg::WorkerProfile,
    pub(super) source: kiln_ci_core::source::SourceResolution,
    pub(super) binding: crate::jobrunner::rpc::http::RunBinding,
}

fn init_fixture_repo(
    repository_path: &std::path::Path,
    limits: &kiln_ci_core::source::GitSnapshotLimits,
) -> TestResult<kiln_ci_core::source::SourceResolution> {
    let repository = git2::Repository::init(repository_path)?;
    let tree_id = repository.index()?.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let signature = git2::Signature::new(
        "Deadline fixture",
        "deadline@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let commit = repository.commit(Some("HEAD"), &signature, &signature, "source", &tree, &[])?;
    let provider =
        kiln_types::ProviderProfileId::new("deadline-git").map_err(|error| format!("{error:?}"))?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        repository_path.to_path_buf(),
        commit.to_string(),
        kiln_adapter_git::GitSourceProfile::pinned_local(provider.clone(), limits.clone()),
    )
    .map_err(|error| format!("{error:?}"))?;
    let source = kiln_adapter_git::resolve_and_acquire(&adapter, provider)
        .map_err(|error| format!("{error:?}"))?;
    Ok(source)
}

pub(super) fn fixture() -> TestResult<FixtureData> {
    let root = tempfile::tempdir()?;
    let root_path = root.path().to_path_buf();
    let mut profile: crate::jobrunner::exec::cfg::WorkerProfile =
        serde_json::from_slice(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/web-worker/profile.json"
        )))?;
    profile.repository_path = root_path.join("repository");
    profile.work_root = root_path.join("work");
    profile.token_file = root_path.join("worker.token");
    profile.tls_ca_path = root_path.join("ca.pem");
    std::fs::write(&profile.token_file, "ab".repeat(32))?;
    std::fs::set_permissions(&profile.token_file, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(
        &profile.tls_ca_path,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/http-observation/tls/ca-cert.pem"
        )),
    )?;
    let source = init_fixture_repo(&profile.repository_path, &profile.snapshot_limits)?;
    profile.source_repository = source.repository.native_id.as_str().into();
    let binding = build_run_binding(&profile, &source)?;
    crate::jobrunner::rpc::http::admit_binding(&profile, &source, &binding)?;
    Ok(FixtureData {
        _root: root,
        root_path,
        profile,
        source,
        binding,
    })
}

pub(in crate::jobrunner) fn build_test_run_binding(
    project_id: &str,
    repository: &kiln_types::ExternalRef,
    source: &kiln_ci_core::source::SourceResolution,
    run_id: &str,
    attempt_id: &str,
    execution_id: &str,
    log_bounds: crate::jobrunner::rpc::LogBounds,
) -> TestResult<crate::jobrunner::rpc::http::RunBinding> {
    let execution = kiln_types::ExternalRef::new("lattice", "execution", execution_id)
        .map_err(|error| format!("{error:?}"))?;
    Ok(crate::jobrunner::rpc::http::RunBinding {
        id: run_id.into(),
        project_id: project_id.into(),
        repository: serde_json::to_value(repository)?,
        source_revision: source.exact_revision.native_id.as_str().into(),
        canonical_tree: source.canonical_tree.as_str().into(),
        attempt_id: attempt_id.into(),
        execution: serde_json::to_value(execution)?,
        outcome: "Pending".into(),
        nodes: vec![crate::jobrunner::rpc::http::Node { id: "build".into() }],
        log_bounds,
        project_root: None,
        untrusted: None,
        runbook: None,
    })
}

fn build_run_binding(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_ci_core::source::SourceResolution,
) -> TestResult<crate::jobrunner::rpc::http::RunBinding> {
    build_test_run_binding(
        &profile.project_id,
        &source.repository,
        source,
        "deadline-run",
        "deadline-attempt",
        "deadline-execution",
        crate::jobrunner::rpc::LogBounds {
            maximum_chunk_bytes: 1024,
            maximum_total_bytes: 4096,
            maximum_chunks: 4,
        },
    )
}

pub(super) fn execution_fixture(
    source: &kiln_ci_core::source::SourceResolution,
    run: &crate::jobrunner::rpc::http::RunBinding,
) -> TestResult<crate::jobrunner::rpc::ExecutionBinding> {
    let revision =
        kiln_types::ExternalRef::new("git", "revision", source.exact_revision.native_id.as_str())
            .map_err(|error| format!("{error:?}"))?;
    let plan = serde_json::from_value(serde_json::json!({
        "effect_id": "effect",
        "attempt_id": run.attempt_id,
        "candidate_id": "candidate",
        "pipeline_revision_id": "pipeline",
        "workflow_policy_id": "policy",
        "provider_profile": "lattice",
        "idempotency_key": "a".repeat(64),
        "platform": "linux",
        "source": {
            "provider": "git",
            "repository": source.repository,
            "revision": revision
        },
        "nodes": [{
            "id": "build",
            "kind": "build",
            "effect_class": "Build",
            "adapter_kind": "lattice",
            "operation_identity": "b".repeat(64)
        }],
        "edges": [],
        "controls": {"cancel": true, "pause": false, "resume": false},
        "bounds": {
            "max_nodes": 1,
            "max_edges": 1,
            "max_log_references": 1,
            "max_log_read_bytes": 4096,
            "max_total_log_bytes": 4096
        }
    }))?;
    Ok(crate::jobrunner::rpc::ExecutionBinding {
        plan,
        binding: kiln_provider_api::WorkflowDispatchBinding {
            run_id: run.id.clone(),
            project_id: run.project_id.clone(),
            source: source.clone(),
            untrusted: None,
        },
        execution: Some(serde_json::from_value(run.execution.clone())?),
        phase: "active".into(),
        outcome: kiln_ci_core::domain::Outcome::Pending,
        cancel_requested: false,
        log_bounds: run.log_bounds.clone(),
        runbook: None,
    })
}
