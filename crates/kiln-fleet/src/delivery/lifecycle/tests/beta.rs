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
    let created =
        super::super::create_change(project, "feature-one", "Build dynamic projects", None, None)
            .map_err(|err| format!("{err:?}"))?;
    assert_eq!(created.stage, super::super::CairnStage::Proposal);
    assert!(created.has_proposal);
    assert!(!created.has_design);
    assert!(!created.has_tasks);

    let fail_gate = super::super::validate_change(project, "feature-one", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(!fail_gate.passed);
    assert!(fail_gate.errors.len() >= 2);

    let after_design = super::super::update_artifact(
        project,
        "feature-one",
        super::super::CairnArtifactKind::Design,
        "# Design\nPure core.",
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(after_design.stage, super::super::CairnStage::Design);

    let after_tasks = super::super::update_artifact(
        project,
        "feature-one",
        super::super::CairnArtifactKind::Tasks,
        "- [ ] Implement\n- [x] Plan\n",
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(after_tasks.stage, super::super::CairnStage::Ready);
    assert_eq!(after_tasks.task_done, 1);
    assert_eq!(after_tasks.task_total, 2);

    let pass_gate = super::super::validate_change(project, "feature-one", None)
        .map_err(|err| format!("{err:?}"))?;
    assert!(pass_gate.passed);
    assert!(pass_gate.errors.is_empty());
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
