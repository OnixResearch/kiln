//! End-to-end create, edit, validate, dependency, and archive flow test.

#[test]
fn cairn_end_to_end_create_edit_validate_depend_and_archive() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let project = super::test_project(dir.path());

    exercise_create_edit_and_validate(&project)?;
    exercise_dependencies_and_archive(&project)?;
    Ok(())
}

fn exercise_create_edit_and_validate(
    project: &crate::projects::ProjectRecord,
) -> Result<(), String> {
    let created = super::super::create_change(
        project,
        "feature-one",
        "Build dynamic projects",
        Some("fleet"),
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(created.stage, super::super::CairnStage::Ready);
    assert!(created.has_proposal);
    assert!(created.has_design);
    assert!(created.has_tasks);

    // Policy-compliant native scaffold must immediately pass real cairn-core validation
    // even in a checkout lacking `cairn-policy/generated/cairn-policy.json` (embedded fallback).
    let initial_gate = super::super::validate_change(project, "feature-one", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(
        initial_gate.passed,
        "native scaffolded change must pass real cairn-core validation, got errors: {:?}",
        initial_gate.errors
    );
    assert!(initial_gate.errors.is_empty());

    // Clearing design.md must fail real cairn-core validation closed.
    let _ = super::super::update_artifact(
        project,
        "feature-one",
        super::super::CairnArtifactKind::Design,
        "",
    )
    .map_err(|err| format!("{err:?}"))?;
    let fail_gate = super::super::validate_change(project, "feature-one", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(!fail_gate.passed);
    assert!(!fail_gate.errors.is_empty());

    let after_design = super::super::update_artifact(
        project,
        "feature-one",
        super::super::CairnArtifactKind::Design,
        "# Design\nPure deterministic core boundary satisfying r[fleet.feature_one].\n",
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(after_design.has_design);

    let after_tasks = super::super::update_artifact(
        project,
        "feature-one",
        super::super::CairnArtifactKind::Tasks,
        "- [ ] [serial] Implement fleet dynamic projects r[fleet.feature_one]\n- [x] [parallel] Plan dynamic project storage r[fleet.feature_one]\n",
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(after_tasks.stage, super::super::CairnStage::Ready);
    assert_eq!(after_tasks.task_done, 1);
    assert_eq!(after_tasks.task_total, 2);

    let pass_gate = super::super::validate_change(project, "feature-one", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(
        pass_gate.passed,
        "expected policy-compliant change to pass, got errors: {:?}",
        pass_gate.errors
    );
    assert!(pass_gate.errors.is_empty());
    Ok(())
}

#[test]
fn real_cairn_core_validator_rejects_bad_metadata_unmarked_tasks_and_unresolved_external_deps()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let kiln_checkout = dir.path().join("kiln");
    let vein_checkout = dir.path().join("vein");
    std::fs::create_dir_all(&kiln_checkout).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(&vein_checkout).map_err(|err| err.to_string())?;
    let kiln_project = super::test_project(&kiln_checkout);
    let vein_project = crate::projects::ProjectRecord {
        repository: "onixresearch/vein".to_owned(),
        project: "vein".to_owned(),
        checkout: Some(vein_checkout.clone()),
        mode: crate::projects::ProjectMode::Dispatchable,
        source: crate::projects::ProjectSource::Dynamic,
        enabled: true,
        cairn_detected: true,
        added_at_ms: 1,
    };

    super::super::create_change(
        &kiln_project,
        "spine-check",
        "Verify real cairn-core validation",
        Some("spine"),
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let change_dir = kiln_checkout.join(".cairn/changes/spine-check");

    // 1. Malformed metadata.json with typo key `depend_on` must fail closed.
    std::fs::write(
        change_dir.join("metadata.json"),
        r#"{"depend_on": ["prereq"], "status": "planned"}"#,
    )
    .map_err(|err| err.to_string())?;
    let bad_meta = super::super::validate_change(&kiln_project, "spine-check", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(!bad_meta.passed);
    assert!(
        bad_meta
            .errors
            .iter()
            .any(|msg| msg.contains("unknown field `depend_on`")),
        "expected unknown field `depend_on` diagnostic, got {:?}",
        bad_meta.errors
    );

    // 2. Restore valid metadata, break tasks.md by omitting `[serial]`/`[parallel]` markers.
    std::fs::write(
        change_dir.join("metadata.json"),
        super::super::markdown::render_native_metadata(),
    )
    .map_err(|err| err.to_string())?;
    super::super::update_artifact(
        &kiln_project,
        "spine-check",
        super::super::CairnArtifactKind::Tasks,
        "- [ ] Missing concurrency marker r[spine.spine_check]\n",
    )
    .map_err(|err| format!("{err:?}"))?;
    let unmarked = super::super::validate_change(&kiln_project, "spine-check", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(!unmarked.passed);
    assert!(
        unmarked
            .errors
            .iter()
            .any(|msg| msg.contains("missing concurrency markers")),
        "expected concurrency marker diagnostic, got {:?}",
        unmarked.errors
    );

    // 3. Restore compliant tasks.md, add an unresolved `external_depends_on` blocker.
    super::super::update_artifact(
        &kiln_project,
        "spine-check",
        super::super::CairnArtifactKind::Tasks,
        "- [ ] [serial] Deliver core spine check r[spine.spine_check]\n",
    )
    .map_err(|err| format!("{err:?}"))?;
    std::fs::write(
        change_dir.join("metadata.json"),
        r#"{
  "groups": ["current"],
  "status": "planned",
  "external_depends_on": ["OnixResearch/vein:fleet-index"],
  "workflow_profile": { "id": "spec-driven", "source": "change_create", "version": 1 }
}"#,
    )
    .map_err(|err| err.to_string())?;

    let blocked = super::super::validate_change_with_projects(
        &kiln_project,
        &[kiln_project.clone(), vein_project.clone()],
        "spine-check",
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(!blocked.passed);
    assert_eq!(
        blocked.unresolved_external_deps,
        vec!["OnixResearch/vein:fleet-index".to_owned()]
    );
    assert!(
        blocked
            .errors
            .iter()
            .any(|msg| msg.contains("external_depends_on blocker unresolved")),
        "expected unresolved external_depends_on diagnostic, got {:?}",
        blocked.errors
    );

    // 4. Archiving `fleet-index` in the enrolled `OnixResearch/vein` checkout resolves the blocker.
    std::fs::create_dir_all(vein_checkout.join(".cairn/archive/2026-12-21-fleet-index"))
        .map_err(|err| err.to_string())?;
    let unblocked = super::super::validate_change_with_projects(
        &kiln_project,
        &[kiln_project.clone(), vein_project],
        "spine-check",
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(
        unblocked.passed,
        "expected resolved external_depends_on to pass, got errors: {:?}",
        unblocked.errors
    );
    assert!(unblocked.unresolved_external_deps.is_empty());
    Ok(())
}

fn exercise_dependencies_and_archive(
    project: &crate::projects::ProjectRecord,
) -> Result<(), String> {
    super::super::create_change(project, "feature-two", "Second change", None, None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(matches!(
        super::super::update_dependency(
            project,
            "feature-one",
            "feature-one",
            super::super::CairnDependAction::Add
        ),
        Err(super::super::CairnError::Invalid {
            code: "cairn_depend_self",
            ..
        })
    ));
    assert!(matches!(
        super::super::update_dependency(
            project,
            "feature-one",
            "missing-target",
            super::super::CairnDependAction::Add
        ),
        Err(super::super::CairnError::Invalid {
            code: "cairn_depend_missing",
            ..
        })
    ));
    let deps = super::super::update_dependency(
        project,
        "feature-two",
        "feature-one",
        super::super::CairnDependAction::Add,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(deps, vec!["feature-one".to_owned()]);
    assert!(matches!(
        super::super::update_dependency(
            project,
            "feature-one",
            "feature-two",
            super::super::CairnDependAction::Add
        ),
        Err(super::super::CairnError::Conflict {
            code: "cairn_depend_cycle",
            ..
        })
    ));

    let archived_id = super::super::archive_change(project, "feature-one", 1_796_097_000_000)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(archived_id, "2026-12-01-feature-one");
    let detail =
        super::super::get_detail(project, "feature-one", true).map_err(|err| format!("{err:?}"))?;
    assert_eq!(detail.stage, super::super::CairnStage::Archived);
    assert!(detail.archived);
    assert!(matches!(
        super::super::archive_change(project, "feature-one", 1_796_097_000_000),
        Err(super::super::CairnError::Conflict {
            code: "cairn_already_archived",
            ..
        })
    ));
    Ok(())
}
