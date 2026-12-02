//! Unit tests for Cairn auto-import idempotency, git HEAD base grounding, and promotion.

fn open_test_implementer(
    dir: &std::path::Path,
) -> Result<
    (
        kiln_implementer::Implementer,
        std::collections::BTreeSet<String>,
    ),
    String,
> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let actors = enrollment.actors.clone();
    let db = dir.join("impl.sqlite");
    let implementer = kiln_implementer::Implementer::open(&db, enrollment)?;
    Ok((implementer, actors))
}

fn dispatchable_project(checkout: std::path::PathBuf) -> crate::projects::ProjectRecord {
    crate::projects::ProjectRecord {
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        checkout: Some(checkout),
        mode: crate::projects::ProjectMode::Dispatchable,
        source: crate::projects::ProjectSource::Dynamic,
        enabled: true,
        cairn_detected: true,
        added_at_ms: 1_000,
    }
}

fn seed_three_stage_changes(checkout: &std::path::Path) -> Result<(), String> {
    super::write_cairn_change(
        checkout,
        "ready-a",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        false,
    )?;
    super::write_cairn_change(
        checkout,
        "design-b",
        crate::cairn_lifecycle::CairnStage::Design,
        &[],
        false,
    )?;
    super::write_cairn_change(
        checkout,
        "proposal-c",
        crate::cairn_lifecycle::CairnStage::Proposal,
        &[],
        false,
    )
}

#[test]
fn sync_project_cairns_imports_idempotently_and_honors_include_incomplete() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    seed_three_stage_changes(&checkout)?;

    let project = dispatchable_project(checkout);
    let (mut implementer, actors) = open_test_implementer(dir.path())?;

    let first = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 5_000,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(first.total_scanned, 3);
    assert_eq!(first.imported, vec!["ready-a"]);
    assert_eq!(first.skipped, vec!["design-b", "proposal-c"]);
    assert!(first.failed.is_empty());

    let second = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 6_000,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(second.imported.is_empty());
    assert_eq!(second.skipped, vec!["design-b", "proposal-c", "ready-a"]);
    assert_eq!(implementer.work()?.current().count(), 1);

    let third = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: true,
            now_ms: 7_000,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(third.imported, vec!["design-b"]);
    assert_eq!(third.skipped, vec!["proposal-c", "ready-a"]);
    assert_eq!(implementer.work()?.current().count(), 2);
    Ok(())
}

fn init_committed_git_repo(checkout: &std::path::Path) -> Result<String, String> {
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(checkout)
        .status()
        .map_err(|err| format!("git init failed: {err}"))?;
    assert!(init.success());
    let add = std::process::Command::new("git")
        .args(["add", "."])
        .current_dir(checkout)
        .status()
        .map_err(|err| format!("git add failed: {err}"))?;
    assert!(add.success());
    let commit = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "initial",
        ])
        .current_dir(checkout)
        .status()
        .map_err(|err| format!("git commit failed: {err}"))?;
    assert!(commit.success());
    super::super::resolve_checkout_git_head(checkout)
        .ok_or_else(|| "expected resolved git HEAD".to_owned())
}

fn verify_heal_and_promote(
    project: &crate::projects::ProjectRecord,
    implementer: &mut kiln_implementer::Implementer,
    actors: &std::collections::BTreeSet<String>,
    expected_head: &str,
) -> Result<(), String> {
    let healed = super::super::sync_project_cairns(
        project,
        implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 10_000,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(healed.imported, vec!["ready-git"]);
    assert!(healed.failed.is_empty());
    let current: Vec<_> = implementer.work()?.current().cloned().collect();
    assert_eq!(current.len(), 1);
    let first = current
        .first()
        .ok_or_else(|| "expected 1 current item".to_owned())?;
    assert_eq!(first.revision, 2);
    assert_eq!(
        crate::dispatch::git_base(first).as_deref(),
        Some(expected_head)
    );

    let again = super::super::sync_project_cairns(
        project,
        implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 11_000,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(again.imported.is_empty());
    assert_eq!(again.skipped, vec!["ready-git"]);

    let (_work_id, decision, promoted_work) = super::super::promote_cairn_change_work(
        project,
        super::super::PromoteCairnChangeRequest {
            change_id: "ready-git",
            summary: "Implement ready-git.",
            priority: 90,
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            interactive: true,
            budget_attempts: 4,
            caller_actor: "operator",
        },
        implementer,
        actors,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(matches!(
        decision,
        kiln_impl_core::AdmissionDecision::Superseded { .. }
    ));
    assert_eq!(promoted_work.revision, 3);
    assert_eq!(promoted_work.priority, 90);
    assert_eq!(
        crate::dispatch::git_base(&promoted_work).as_deref(),
        Some(expected_head)
    );
    assert_eq!(implementer.work()?.current().count(), 1);
    Ok(())
}

#[test]
fn sync_and_promote_bind_exact_git_head_base_commit_and_heal_ungrounded_work() -> Result<(), String>
{
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("git-repo");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;
    super::write_cairn_change(
        &checkout,
        "ready-git",
        crate::cairn_lifecycle::CairnStage::Ready,
        &[],
        false,
    )?;
    let expected_head = init_committed_git_repo(&checkout)?;
    assert_eq!(expected_head.len(), 40);

    let project = dispatchable_project(checkout);
    let (mut implementer, actors) = open_test_implementer(dir.path())?;

    let legacy_change = super::summary(
        "ready-git",
        crate::cairn_lifecycle::CairnStage::Ready,
        false,
        &[],
    );
    let profile = super::super::draft::default_cairn_verification_profile()
        .map_err(|err| format!("{err:?}"))?;
    let legacy_work =
        super::super::build_cairn_auto_import_work(&project, &legacy_change, "operator", profile)
            .map_err(|err| format!("{err:?}"))?;
    assert!(crate::dispatch::git_base(&legacy_work).is_none());
    let legacy_decision = implementer.admit(&legacy_work, None)?;
    assert!(matches!(
        legacy_decision,
        kiln_impl_core::AdmissionDecision::Admitted { .. }
    ));

    verify_heal_and_promote(&project, &mut implementer, &actors, &expected_head)?;

    let plain_dir = dir.path().join("not-a-git-repo");
    std::fs::create_dir_all(&plain_dir).map_err(|err| err.to_string())?;
    assert_eq!(super::super::resolve_checkout_git_head(&plain_dir), None);
    Ok(())
}
