fn sample_plan_input() -> super::blueprint::WorkspacePlanInput {
    super::blueprint::WorkspacePlanInput {
        repo_path: std::path::PathBuf::from("/tmp/sample-repo"),
        out_dir: std::path::PathBuf::from("/tmp/sample-kiln"),
        project_id: "sample-repo".to_owned(),
        project_label: "sample-repo".to_owned(),
        reference: "refs/heads/main".to_owned(),
        owner_uid: 1000,
        listen_port: 9443,
    }
}

#[test]
fn parses_valid_flags_in_any_order() {
    let parsed = super::parse_args(
        [
            "--out",
            "/tmp/out",
            "--project",
            "my-app",
            "--repo",
            "/tmp/repo",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    assert_eq!(
        parsed,
        Ok(super::Action::Create {
            repo: std::path::PathBuf::from("/tmp/repo"),
            out: std::path::PathBuf::from("/tmp/out"),
            project: Some("my-app".to_owned()),
        })
    );
}

#[test]
fn parses_help_and_rejects_missing_or_duplicate_flags() {
    assert_eq!(
        super::parse_args(["--help"].into_iter().map(str::to_owned)),
        Ok(super::Action::Help)
    );
    assert!(matches!(
        super::parse_args(["--repo", "/tmp/repo"].into_iter().map(str::to_owned)),
        Err(super::Error::Usage(_))
    ));
    assert!(matches!(
        super::parse_args(
            ["--repo", "/tmp/a", "--repo", "/tmp/b", "--out", "/tmp/out"]
                .into_iter()
                .map(str::to_owned)
        ),
        Err(super::Error::Usage(_))
    ));
    assert!(matches!(
        super::parse_args(
            ["--repo", "--out", "/tmp/out"]
                .into_iter()
                .map(str::to_owned)
        ),
        Err(super::Error::Usage(_))
    ));
}

#[test]
fn project_id_validation_rejects_invalid_names_and_allows_valid_ones() {
    assert!(super::checks::validate_project_id("kiln-app_01.v2").is_ok());
    assert!(super::checks::validate_project_id("").is_err());
    assert!(super::checks::validate_project_id(".").is_err());
    assert!(super::checks::validate_project_id("..").is_err());
    assert!(super::checks::validate_project_id("bad/name").is_err());
    assert!(super::checks::validate_project_id("bad name").is_err());
    assert!(super::checks::validate_project_id("bad\nname").is_err());
    assert!(super::checks::validate_project_id(&"a".repeat(101)).is_err());
}

#[test]
fn derive_project_id_normalizes_directory_names() {
    assert_eq!(super::checks::derive_project_id("my repo!"), "my-repo");
    assert_eq!(super::checks::derive_project_id("..."), "local-repo");
    assert_eq!(super::checks::derive_project_id("kiln"), "kiln");
}

#[test]
fn validate_path_text_rejects_control_chars() {
    assert!(super::checks::validate_path_text(std::path::Path::new("/tmp/ok"), "--repo").is_ok());
    assert!(
        super::checks::validate_path_text(std::path::Path::new("/tmp/bad\npath"), "--repo")
            .is_err()
    );
    assert!(super::checks::validate_path_text(std::path::Path::new(""), "--out").is_err());
}

#[test]
fn emits_valid_workspace_and_service_schemas() -> Result<(), String> {
    let planned = super::blueprint::plan_workspace(&sample_plan_input())?;

    let kiln_cfg: serde_json::Value =
        serde_json::from_str(&planned.kiln_json).map_err(|error| error.to_string())?;
    assert_eq!(
        kiln_cfg.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.factory-workspace.v1")
    );
    assert_eq!(
        kiln_cfg.get("profile").and_then(serde_json::Value::as_str),
        Some("service.json")
    );
    assert_eq!(
        kiln_cfg.get("access").and_then(serde_json::Value::as_str),
        Some("access.json")
    );
    assert_eq!(
        kiln_cfg.get("sources").and_then(serde_json::Value::as_str),
        Some("sources.json")
    );

    let service: serde_json::Value =
        serde_json::from_str(&planned.service_json).map_err(|error| error.to_string())?;
    assert_eq!(
        service.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.web-service.v1")
    );
    let first_project = service
        .get("projects")
        .and_then(serde_json::Value::as_array)
        .and_then(|projects| projects.first());
    assert_eq!(
        first_project
            .and_then(|project| project.get("id"))
            .and_then(serde_json::Value::as_str),
        Some("sample-repo")
    );
    assert_eq!(
        first_project
            .and_then(|project| project.get("repository_path"))
            .and_then(serde_json::Value::as_str),
        Some("/tmp/sample-repo")
    );
    assert_eq!(
        first_project
            .and_then(|project| project.get("reference"))
            .and_then(serde_json::Value::as_str),
        Some("refs/heads/main")
    );
    Ok(())
}

#[test]
fn emits_access_sources_and_next_steps() -> Result<(), String> {
    let planned = super::blueprint::plan_workspace(&sample_plan_input())?;

    let access: serde_json::Value =
        serde_json::from_str(&planned.access_json).map_err(|error| error.to_string())?;
    assert_eq!(
        access.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.web-access.v1")
    );

    let sources: serde_json::Value =
        serde_json::from_str(&planned.sources_json).map_err(|error| error.to_string())?;
    assert_eq!(
        sources.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.web-sources.v1")
    );
    assert_eq!(
        sources
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("kind"))
            .and_then(serde_json::Value::as_str),
        Some("git")
    );

    for cmd in [
        "kiln doctor --config /tmp/sample-kiln/kiln.json",
        "kiln check --config /tmp/sample-kiln/kiln.json",
        "kiln serve --config /tmp/sample-kiln/kiln.json",
    ] {
        assert!(planned.summary_text.contains(cmd));
        assert!(planned.start_here_txt.contains(cmd));
    }
    assert!(planned.start_here_txt.contains("https://127.0.0.1:9443"));
    Ok(())
}

#[test]
fn plan_workspace_rejects_relative_or_dirty_paths() {
    let mut relative = sample_plan_input();
    relative.repo_path = std::path::PathBuf::from("relative/repo");
    assert!(super::blueprint::plan_workspace(&relative).is_err());

    let mut dirty = sample_plan_input();
    dirty.repo_path = std::path::PathBuf::from("/tmp/repo/../other");
    assert!(super::blueprint::plan_workspace(&dirty).is_err());
}
