type TestResult = Result<(), Box<dyn std::error::Error>>;

const FULL_CONFIG_JSON: &str = r#"{
    "schema": "kiln.factory-workspace.v1",
    "profile": "service.json",
    "access": "/abs/access.json",
    "sources": "sources.json",
    "fleet": "fleet.json",
    "ci": {
        "automation": "ci/automation.json",
        "workers": "/abs/workers.json",
        "cache": "ci/cache.json",
        "runbooks": "ci/runbooks.json",
        "runbooks_dir": "ci/runbooks-dir",
        "execution_artifacts": "ci/artifacts.json"
    },
    "review": {
        "reviews": "review/reviews.json",
        "code_review": "review/code-review.json",
        "work": "review/work.json",
        "cobs": "review/cobs.json",
        "artifact_previews": "review/previews.json",
        "preview_observations": "/abs/preview-obs"
    },
    "cairn": {
        "authoring": "cairn/authoring.json",
        "lattice_authoring": "cairn/lattice-authoring.json",
        "lattice_drafts": "cairn/lattice-drafts.json"
    },
    "observations": {
        "inventory": "obs/inventory.json",
        "implementation_work": "obs/impl.db",
        "campaign_controls": "obs/controls.json",
        "dispatch_recovery": "obs/recovery.json",
        "native_runtime_evidence": "obs/runtime.json",
        "delivery_observations": "obs/delivery.json"
    },
    "repository_roots": ["repos/a", "/srv/repos/b"]
}"#;

fn args(items: &[&str]) -> std::vec::IntoIter<String> {
    items
        .iter()
        .map(|item| (*item).to_owned())
        .collect::<Vec<_>>()
        .into_iter()
}

fn assert_opt_path(actual: &Option<std::path::PathBuf>, expected: &str) {
    assert_eq!(actual.as_deref(), Some(std::path::Path::new(expected)));
}

#[test]
fn minimal_manifest_parses_and_resolves_relative_to_base_dir() -> TestResult {
    let raw = r#"{
        "schema": "kiln.factory-workspace.v1",
        "profile": "service.json"
    }"#;
    let (profile, options) = super::parse_workspace_config(raw, std::path::Path::new("/etc/kiln"))?;
    assert_eq!(profile, std::path::PathBuf::from("/etc/kiln/service.json"));
    assert_eq!(options, crate::server::Options::default());
    Ok(())
}

#[test]
fn full_manifest_resolves_relative_and_preserves_absolute_paths() -> TestResult {
    let base = std::path::Path::new("/var/lib/kiln");
    let (profile, options) = super::parse_workspace_config(FULL_CONFIG_JSON, base)?;
    assert_eq!(
        profile,
        std::path::PathBuf::from("/var/lib/kiln/service.json")
    );
    assert_opt_path(&options.access, "/abs/access.json");
    assert_opt_path(&options.sources, "/var/lib/kiln/sources.json");
    assert_opt_path(&options.fleet, "/var/lib/kiln/fleet.json");
    assert_opt_path(&options.automation, "/var/lib/kiln/ci/automation.json");
    assert_opt_path(&options.workers, "/abs/workers.json");
    assert_opt_path(&options.cache, "/var/lib/kiln/ci/cache.json");
    assert_opt_path(&options.runbooks, "/var/lib/kiln/ci/runbooks.json");
    assert_opt_path(&options.runbooks_dir, "/var/lib/kiln/ci/runbooks-dir");
    assert_opt_path(
        &options.execution_artifacts,
        "/var/lib/kiln/ci/artifacts.json",
    );
    assert_opt_path(&options.reviews, "/var/lib/kiln/review/reviews.json");
    assert_opt_path(
        &options.code_review,
        "/var/lib/kiln/review/code-review.json",
    );
    assert_opt_path(&options.work, "/var/lib/kiln/review/work.json");
    assert_opt_path(&options.cobs, "/var/lib/kiln/review/cobs.json");
    assert_opt_path(
        &options.artifact_previews,
        "/var/lib/kiln/review/previews.json",
    );
    assert_opt_path(&options.preview_observations, "/abs/preview-obs");
    assert_opt_path(
        &options.cairn_authoring,
        "/var/lib/kiln/cairn/authoring.json",
    );
    assert_opt_path(
        &options.lattice_authoring,
        "/var/lib/kiln/cairn/lattice-authoring.json",
    );
    assert_opt_path(
        &options.lattice_drafts,
        "/var/lib/kiln/cairn/lattice-drafts.json",
    );
    assert_opt_path(&options.inventory, "/var/lib/kiln/obs/inventory.json");
    assert_opt_path(&options.implementation_work, "/var/lib/kiln/obs/impl.db");
    assert_opt_path(
        &options.campaign_controls,
        "/var/lib/kiln/obs/controls.json",
    );
    assert_opt_path(
        &options.dispatch_recovery,
        "/var/lib/kiln/obs/recovery.json",
    );
    assert_opt_path(
        &options.native_runtime_evidence,
        "/var/lib/kiln/obs/runtime.json",
    );
    assert_opt_path(
        &options.delivery_observations,
        "/var/lib/kiln/obs/delivery.json",
    );
    assert_eq!(
        options.repository_roots,
        vec![
            std::path::PathBuf::from("/var/lib/kiln/repos/a"),
            std::path::PathBuf::from("/srv/repos/b"),
        ]
    );
    Ok(())
}

#[test]
fn cli_overrides_and_appends_over_loaded_manifest() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cfg_path = dir.path().join("kiln.json");
    std::fs::write(
        &cfg_path,
        r#"{
            "schema": "kiln.factory-workspace.v1",
            "profile": "service.json",
            "access": "access.json",
            "fleet": "fleet.json",
            "repository_roots": ["repos/one"]
        }"#,
    )?;
    let cfg_str = cfg_path.to_string_lossy().into_owned();
    let parsed = super::parse_service_cli_args(args(&[
        "--config",
        &cfg_str,
        "--access",
        "/override/access.json",
        "--repository-root",
        "/override/repos/two",
    ]))
    .map_err(|err| format!("{err:?}"))?;

    assert_eq!(parsed.profile, dir.path().join("service.json"));
    assert_opt_path(&parsed.options.access, "/override/access.json");
    assert_eq!(parsed.options.fleet, Some(dir.path().join("fleet.json")));
    assert_eq!(
        parsed.options.repository_roots,
        vec![
            dir.path().join("repos/one"),
            std::path::PathBuf::from("/override/repos/two"),
        ]
    );
    Ok(())
}

#[test]
fn rejects_unknown_field_wrong_schema_control_char_and_oversized_roots() {
    let base = std::path::Path::new("/etc/kiln");
    for bad in [
        r#"{"schema":"kiln.factory-workspace.v1","profile":"service.json","extra":true}"#,
        r#"{"schema":"kiln.factory-workspace.v99","profile":"service.json"}"#,
        r#"{"schema":"kiln.factory-workspace.v1","profile":"bad\npath.json"}"#,
        r#"{"schema":"kiln.factory-workspace.v1","profile":""}"#,
    ] {
        assert!(super::parse_workspace_config(bad, base).is_err());
    }
    let too_many_roots: Vec<String> = (0..=super::MAX_REPOSITORY_ROOTS)
        .map(|i| format!("\"root-{i}\""))
        .collect();
    let oversized = format!(
        r#"{{"schema":"kiln.factory-workspace.v1","profile":"service.json","repository_roots":[{}]}}"#,
        too_many_roots.join(",")
    );
    assert!(super::parse_workspace_config(&oversized, base).is_err());
}

#[test]
fn rejects_missing_manifest_and_profile_or_duplicate_flags() {
    assert_eq!(
        super::parse_service_cli_args(args(&["--access", "access.json"])),
        Err(super::ServiceCliError::Usage(
            "expected --config <path> or --profile <path>".to_owned()
        ))
    );
    assert_eq!(
        super::parse_service_cli_args(args(&["--help"])),
        Err(super::ServiceCliError::Help)
    );
    for duplicate in [
        &["--profile", "a.json", "--profile", "b.json"][..],
        &["--config", "a.json", "--config", "b.json"][..],
        &[
            "--profile",
            "a.json",
            "--access",
            "x.json",
            "--access",
            "y.json",
        ][..],
    ] {
        assert!(matches!(
            super::parse_service_cli_args(args(duplicate)),
            Err(super::ServiceCliError::Usage(_))
        ));
    }
}

#[test]
fn load_manifest_rejects_oversized_file() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cfg_path = dir.path().join("huge.json");
    std::fs::write(&cfg_path, "a".repeat(super::MAX_WORKSPACE_CONFIG_BYTES + 1))?;
    assert!(super::load_workspace_config(&cfg_path).is_err());
    Ok(())
}
