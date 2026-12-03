//! CAS concurrency, read-only checkout, and wire compatibility unit tests.

#[test]
fn cas_update_checks_empty_file_digest_and_missing_cairn_fails_cleanly() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let project = super::test_project(dir.path());

    verify_missing_cairn_errors(&project)?;
    verify_empty_file_cas_roundtrip(&project, dir.path())?;
    Ok(())
}

fn verify_missing_cairn_errors(project: &crate::projects::ProjectRecord) -> Result<(), String> {
    let (listed, repos) = super::super::list_changes(
        std::slice::from_ref(project),
        Some(&project.repository),
        false,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(listed.is_empty());
    assert_eq!(repos, vec!["onixresearch/kiln".to_owned()]);
    assert!(matches!(
        super::super::validate_change(project, "ghost", None),
        Err(super::super::CairnError::NotFound {
            code: "cairn_change_unknown",
            ..
        })
    ));
    assert!(matches!(
        super::super::update_artifact_cas(
            project,
            "ghost",
            super::super::CairnArtifactKind::Tasks,
            "- [ ] a\n",
            None
        ),
        Err(super::super::CairnError::NotFound {
            code: "cairn_change_unknown",
            ..
        })
    ));
    assert!(matches!(
        super::super::archive_change(project, "ghost", 1_796_097_000_000),
        Err(super::super::CairnError::NotFound {
            code: "cairn_change_unknown",
            ..
        })
    ));
    Ok(())
}

fn verify_empty_file_cas_roundtrip(
    project: &crate::projects::ProjectRecord,
    root: &std::path::Path,
) -> Result<(), String> {
    super::super::create_change(project, "cas-test", "Verify empty CAS", None, None)
        .map_err(|err| format!("{err:?}"))?;
    let design_path = root
        .join(".cairn")
        .join("changes")
        .join("cas-test")
        .join("design.md");
    std::fs::remove_file(&design_path).map_err(|err| err.to_string())?;

    let empty_digest = blake3::hash(b"").to_hex().to_string();
    assert!(matches!(
        super::super::update_artifact_cas(
            project,
            "cas-test",
            super::super::CairnArtifactKind::Design,
            "# New Design\n",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        ),
        Err(super::super::CairnError::CasConflict {
            code: "cairn_cas_conflict",
            ref current_blake3,
            ..
        }) if current_blake3 == &empty_digest
    ));

    let (summary, new_hash) = super::super::update_artifact_cas(
        project,
        "cas-test",
        super::super::CairnArtifactKind::Design,
        "# New Design\n",
        Some(&empty_digest),
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(summary.has_design);
    assert_eq!(
        new_hash,
        blake3::hash(b"# New Design\n").to_hex().to_string()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn readonly_checkout_returns_forbidden_not_internal_error() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("ro-repo");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;
    let project = super::test_project(&checkout);
    super::super::create_change(&project, "existing", "Initial", None, None)
        .map_err(|err| format!("{err:?}"))?;

    let change_dir = checkout.join(".cairn").join("changes").join("existing");
    let changes_dir = checkout.join(".cairn").join("changes");
    let cairn_dir = checkout.join(".cairn");

    for path in [&change_dir, &changes_dir, &cairn_dir, &checkout] {
        let mut perms = std::fs::metadata(path)
            .map_err(|err| err.to_string())?
            .permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(path, perms).map_err(|err| err.to_string())?;
    }

    let can_write_probe = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(checkout.join(".probe"))
        .is_ok();
    if !can_write_probe {
        assert_readonly_mutations_forbidden(&project);
    }

    for path in [&checkout, &cairn_dir, &changes_dir, &change_dir] {
        let mut perms = std::fs::metadata(path)
            .map_err(|err| err.to_string())?
            .permissions();
        perms.set_mode(0o755);
        if std::fs::set_permissions(path, perms).is_err() {
            // Best-effort cleanup of temp directory permissions.
        }
    }
    Ok(())
}

#[cfg(unix)]
fn assert_readonly_mutations_forbidden(project: &crate::projects::ProjectRecord) {
    assert!(matches!(
        super::super::create_change(project, "second", "Blocked", None, None),
        Err(super::super::CairnError::Forbidden {
            code: "cairn_checkout_readonly",
            ..
        })
    ));
    assert!(matches!(
        super::super::update_artifact(
            project,
            "existing",
            super::super::CairnArtifactKind::Design,
            "# Blocked\n"
        ),
        Err(super::super::CairnError::Forbidden {
            code: "cairn_checkout_readonly",
            ..
        })
    ));
    assert!(matches!(
        super::super::archive_change(project, "existing", 1_796_097_000_000),
        Err(super::super::CairnError::Forbidden {
            code: "cairn_checkout_readonly",
            ..
        })
    ));
}

#[derive(Debug, serde::Deserialize, PartialEq, Eq)]
struct CompatRow {
    repository: String,
    change_id: String,
    stage: super::super::CairnStage,
    archived: bool,
    task_done: u32,
    task_total: u32,
}

#[test]
fn cairn_change_summary_wire_compat_preserves_ready_stage_and_legacy_subset_dto()
-> Result<(), String> {
    let summary = super::super::CairnChangeSummary {
        repository: "onixresearch/kiln".to_owned(),
        change_id: "done-change".to_owned(),
        stage: super::super::CairnStage::Ready,
        archived: false,
        has_proposal: true,
        has_design: true,
        has_tasks: true,
        task_done: 5,
        task_total: 5,
        tasks_complete: true,
        launchable: false,
        root_ready: false,
        incomplete_ancestors: 0,
        launch_block_reason: Some("All active Cairn tasks complete.".to_owned()),
        depends_on: Vec::new(),
        summary: "Done".to_owned(),
        updated_ms: 42,
    };
    let encoded = serde_json::to_string(&summary).map_err(|err| err.to_string())?;
    assert!(encoded.contains("\"stage\":\"ready\""), "{encoded}");
    assert!(encoded.contains("\"tasks_complete\":true"), "{encoded}");
    assert!(encoded.contains("\"launchable\":false"), "{encoded}");
    assert!(encoded.contains("\"root_ready\":false"), "{encoded}");
    assert!(encoded.contains("\"incomplete_ancestors\":0"), "{encoded}");
    assert!(encoded.contains("\"launch_block_reason\""), "{encoded}");

    let dto: kiln_fleet_core::wire_types::CairnChangeSummaryDto =
        serde_json::from_str(&encoded).map_err(|err| err.to_string())?;
    assert!(!dto.launchable);
    assert!(!dto.root_ready);
    assert_eq!(dto.incomplete_ancestors, 0);

    // Legacy JSON omitting `root_ready` and `incomplete_ancestors` must still deserialize cleanly.
    let legacy_json = serde_json::json!({
        "repository": "onixresearch/kiln",
        "change_id": "legacy-row",
        "stage": "ready",
        "archived": false,
        "has_proposal": true,
        "has_design": true,
        "has_tasks": true,
        "task_done": 1,
        "task_total": 3,
        "tasks_complete": false,
        "launchable": true,
        "depends_on": [],
        "summary": "Legacy",
        "updated_ms": 10
    })
    .to_string();
    let legacy_summary: super::super::CairnChangeSummary =
        serde_json::from_str(&legacy_json).map_err(|err| err.to_string())?;
    assert!(!legacy_summary.root_ready);
    assert_eq!(legacy_summary.incomplete_ancestors, 0);
    let legacy_dto: kiln_fleet_core::wire_types::CairnChangeSummaryDto =
        serde_json::from_str(&legacy_json).map_err(|err| err.to_string())?;
    assert!(!legacy_dto.root_ready);
    assert_eq!(legacy_dto.incomplete_ancestors, 0);

    let decoded: Result<CompatRow, _> = serde_json::from_str(&encoded);
    assert_eq!(
        decoded.ok(),
        Some(CompatRow {
            repository: "onixresearch/kiln".to_owned(),
            change_id: "done-change".to_owned(),
            stage: super::super::CairnStage::Ready,
            archived: false,
            task_done: 5,
            task_total: 5,
        })
    );
    Ok(())
}
