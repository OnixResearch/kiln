use std::os::unix::fs::PermissionsExt;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn init_git_repo(repository_path: &std::path::Path) -> TestResult<git2::Oid> {
    std::fs::create_dir(repository_path)?;
    let repository = git2::Repository::init(repository_path)?;
    std::fs::write(repository_path.join("input.txt"), b"committed source\n")?;
    std::fs::write(
        repository_path.join("reviewed.sh"),
        b"IFS= read -r input < input.txt\ntest \"$input\" = 'committed source' || exit 29\ntest -z \"$LATTICE_SOURCE_REVISION$KILN_WORKER_TOKEN\" || exit 30\nprintf '%s\\n' \"$input\" > product.txt\nprintf 'actual stdout\\n'\nprintf 'actual stderr\\n' >&2\n",
    )?;
    let mut index = repository.index()?;
    index.add_path(std::path::Path::new("input.txt"))?;
    index.add_path(std::path::Path::new("reviewed.sh"))?;
    let tree_id = index.write_tree()?;
    let tree = repository.find_tree(tree_id)?;
    let signature = git2::Signature::now("Worker fixture", "worker@example.invalid")?;
    let oid = repository.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "reviewed source",
        &tree,
        &[],
    )?;
    Ok(oid)
}

fn base_profile(
    root: &std::path::Path,
    repository_path: std::path::PathBuf,
    work_root: std::path::PathBuf,
) -> crate::jobrunner::exec::cfg::WorkerProfile {
    crate::jobrunner::exec::cfg::WorkerProfile {
        schema: "kiln.web-worker.v2".into(),
        project_id: "fixture".into(),
        source_repository: String::new(),
        repository_path,
        service_origin: "https://localhost:9443".into(),
        token_file: root.join("worker.token"),
        tls_ca_path: root.join("ca.pem"),
        work_root,
        snapshot_limits: kiln_core::source::GitSnapshotLimits {
            max_entries: 128,
            max_path_bytes: 1024,
            max_file_bytes: 8192,
            max_total_bytes: 65536,
        },
        command_timeout_ms: 2000,
        maximum_output_bytes: 4096,
        teardown_timeout_ms: 1000,
        poll_interval_ms: 10,
        http_timeout_ms: 1000,
        lookup_timeout_ms: 1000,
        maximum_response_bytes: 65536,
        maximum_artifact_bytes: 8192,
        maximum_total_artifact_bytes: 16384,
        maximum_artifacts: 4,
        execution: None,
        heartbeat: None,
        untrusted_capable: false,
        build_graph: None,
        changed_paths: Vec::new(),
        base_revision: None,
        max_step_concurrency: None,
        state_dir: None,
        fleet_origin: None,
        mneme_memories: Vec::new(),
        steps: vec![crate::jobrunner::exec::cfg::Step {
            node_id: "build".into(),
            program: "/bin/sh".into(),
            argv: vec!["reviewed.sh".into()],
            environment: std::collections::BTreeMap::new(),
            artifacts: vec!["product.txt".into()],
            reports: Vec::new(),
            cache: None,
            depends_on: Vec::new(),
            target_id: None,
            effect: None,
            retry_limit: 0,
        }],
    }
}

pub(super) fn fixture() -> TestResult<(
    tempfile::TempDir,
    crate::jobrunner::exec::cfg::WorkerProfile,
    crate::jobrunner::exec::cfg::SourceContext,
)> {
    let root = tempfile::tempdir()?;
    let repository_path = root.path().join("repository");
    let oid = init_git_repo(&repository_path)?;
    let work_root = root.path().join("work");
    std::fs::create_dir(&work_root)?;
    std::fs::set_permissions(&work_root, std::fs::Permissions::from_mode(0o700))?;
    let mut profile = base_profile(root.path(), repository_path, work_root);
    let id = kiln_core::types::ProviderProfileId::new("fixture-git")
        .map_err(|error| format!("{error:?}"))?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        profile.repository_path.clone(),
        oid.to_string(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            id.clone(),
            profile.snapshot_limits.clone(),
        ),
    )
    .map_err(|error| format!("{error:?}"))?;
    let resolution = kiln_adapter_git::resolve_and_acquire(&adapter, id)
        .map_err(|error| format!("{error:?}"))?;
    profile.source_repository = resolution.repository.native_id.as_str().into();
    let context = crate::jobrunner::exec::cfg::SourceContext {
        provider: "git".into(),
        repository: resolution.repository.native_id.as_str().into(),
        revision: oid.to_string(),
    };
    Ok((root, profile, context))
}

pub(super) fn independent_clone_fixture() -> TestResult<(
    tempfile::TempDir,
    crate::jobrunner::exec::cfg::WorkerProfile,
    crate::jobrunner::exec::cfg::SourceContext,
)> {
    let (root, mut profile, context) = fixture()?;
    let clone = root.path().join("worker-clone");
    let source_path = profile
        .repository_path
        .to_str()
        .ok_or("repository path not utf-8")?;
    let _repo = git2::Repository::clone(source_path, &clone)?;
    profile.repository_path = clone;
    Ok((root, profile, context))
}

pub(super) fn binding_fixture(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_core::source::SourceResolution,
) -> TestResult<crate::jobrunner::rpc::http::RunBinding> {
    let repository =
        kiln_core::types::ExternalRef::new("git", "repository", &profile.source_repository)
            .map_err(|error| format!("{error:?}"))?;
    let execution = kiln_core::types::ExternalRef::new("lattice", "execution", "native-1")
        .map_err(|error| format!("{error:?}"))?;
    Ok(crate::jobrunner::rpc::http::RunBinding {
        id: "run-fixture".into(),
        project_id: profile.project_id.clone(),
        repository: serde_json::to_value(repository)?,
        source_revision: source.exact_revision.native_id.as_str().into(),
        canonical_tree: source.canonical_tree.as_str().into(),
        attempt_id: "attempt-1".into(),
        execution: serde_json::to_value(execution)?,
        outcome: "Pending".into(),
        nodes: vec![crate::jobrunner::rpc::http::Node { id: "build".into() }],
        log_bounds: crate::jobrunner::rpc::LogBounds {
            maximum_chunk_bytes: 4,
            maximum_total_bytes: 4096,
            maximum_chunks: 128,
        },
        project_root: None,
        untrusted: None,
        runbook: None,
    })
}
