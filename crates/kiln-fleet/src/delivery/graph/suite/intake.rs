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
            capture: None,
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
            capture: None,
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
            capture: None,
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
            capture: None,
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
            capture: None,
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
            verification_profile: None,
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

fn run_git_test_cmd(checkout: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(checkout)
        .output()
        .map_err(|err| format!("git {args:?} failed: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?} exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn commit_test_file(
    checkout: &std::path::Path,
    filename: &str,
    content: &str,
    message: &str,
) -> Result<String, String> {
    std::fs::write(checkout.join(filename), content).map_err(|err| err.to_string())?;
    run_git_test_cmd(checkout, &["add", filename])?;
    run_git_test_cmd(
        checkout,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            message,
        ],
    )?;
    run_git_test_cmd(checkout, &["rev-parse", "--verify", "HEAD"])
}

#[test]
fn select_canonical_checkout_rev_prefers_origin_main_only_when_head_is_ancestor() {
    let head = "1111111111111111111111111111111111111111";
    let origin = "2222222222222222222222222222222222222222";

    assert_eq!(
        super::super::select_canonical_checkout_rev(head.to_owned(), None, false),
        head
    );
    assert_eq!(
        super::super::select_canonical_checkout_rev(head.to_owned(), None, true),
        head
    );
    assert_eq!(
        super::super::select_canonical_checkout_rev(
            head.to_owned(),
            Some(origin.to_owned()),
            true
        ),
        origin
    );
    assert_eq!(
        super::super::select_canonical_checkout_rev(
            head.to_owned(),
            Some(origin.to_owned()),
            false
        ),
        head
    );
}

#[test]
fn resolve_checkout_git_head_tracks_origin_main_when_behind_and_keeps_head_when_ahead_or_diverged()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(&checkout).map_err(|err| err.to_string())?;
    run_git_test_cmd(&checkout, &["init", "-q"])?;

    let commit_a = commit_test_file(&checkout, "a.txt", "a\n", "commit A")?;
    // 1. No remote ref -> returns local HEAD.
    assert_eq!(
        super::super::resolve_checkout_git_head(&checkout).as_deref(),
        Some(commit_a.as_str())
    );

    // 2. origin/main ahead of local HEAD (HEAD is ancestor of origin/main) -> returns origin/main.
    let commit_b = commit_test_file(&checkout, "b.txt", "b\n", "commit B")?;
    run_git_test_cmd(
        &checkout,
        &["update-ref", "refs/remotes/origin/main", &commit_b],
    )?;
    run_git_test_cmd(&checkout, &["reset", "--hard", "-q", &commit_a])?;
    assert_eq!(
        super::super::resolve_checkout_git_head(&checkout).as_deref(),
        Some(commit_b.as_str())
    );

    // 3. Local HEAD ahead of origin/main -> returns local HEAD.
    run_git_test_cmd(&checkout, &["reset", "--hard", "-q", &commit_b])?;
    let commit_c = commit_test_file(&checkout, "c.txt", "c\n", "commit C")?;
    assert_eq!(
        super::super::resolve_checkout_git_head(&checkout).as_deref(),
        Some(commit_c.as_str())
    );

    // 4. Local HEAD diverged from origin/main -> returns local HEAD.
    run_git_test_cmd(&checkout, &["reset", "--hard", "-q", &commit_a])?;
    let commit_d = commit_test_file(&checkout, "d.txt", "d\n", "commit D diverged")?;
    assert_eq!(
        super::super::resolve_checkout_git_head(&checkout).as_deref(),
        Some(commit_d.as_str())
    );
    Ok(())
}

#[test]
fn infer_cairn_permitted_paths_uses_claim_units_manifest_and_docs_and_sorts_dedups()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(checkout.join("crates/kiln-fleet/src"))
        .map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join("crates/kiln-core/src"))
        .map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join("pkgs/kiln-cli")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join("modules/fleet")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join(".cairn/changes/infer-narrow"))
        .map_err(|err| err.to_string())?;

    std::fs::write(
        checkout.join(".cairn/claim-units.ncl"),
        r#"{
  schema_version = 1,
  units = [
    "crates/*",
    "pkgs/*",
    "modules/*",
    "docs",
  ],
  generated = [
    "Cargo.lock",
    "flake.lock",
  ],
  shared_append = [
    "Cargo.toml",
    "flake.nix",
  ],
}"#,
    )
    .map_err(|err| err.to_string())?;

    let change_dir = checkout.join(".cairn/changes/infer-narrow");
    std::fs::write(
        change_dir.join("proposal.md"),
        "# Proposal: infer-narrow\n\n\
         ## Impact\n\
         - Crates: `Cargo.toml`, `Cargo.lock`, `crates/kiln-fleet/src/delivery/graph/draft.rs:145`, `crates/kiln-core`\n\
         - Packages: pkgs/kiln-cli/default.nix and modules/fleet/service.nix.\n\
         - Ignored ghost: `crates/does-not-exist/src/lib.rs`, `docs/missing.md`\n\n\
         ```sh\n\
         # Code fences must be ignored:\n\
         echo `docs` crates/kiln-ghost\n\
         ```\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(
        change_dir.join("design.md"),
        "# Design\nTouches `crates/kiln-fleet` and `crates/kiln-core/src/lib.rs`.\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(
        change_dir.join("tasks.md"),
        "- [x] Inspect `crates/kiln-fleet/src/delivery/graph/draft.rs`\n\
         - [ ] Update `pkgs/kiln-cli`\n",
    )
    .map_err(|err| err.to_string())?;

    let inferred = super::super::infer_cairn_permitted_paths(&checkout, "infer-narrow");
    assert_eq!(
        inferred,
        vec![
            "crates/kiln-core".to_owned(),
            "crates/kiln-fleet".to_owned(),
            "modules/fleet".to_owned(),
            "pkgs/kiln-cli".to_owned(),
        ]
    );

    // Syncing into Implementer populates permitted_paths on the admitted work item.
    let project = dispatchable_project(checkout.clone());
    let (mut implementer, actors) = open_test_implementer(dir.path())?;
    let summary = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 20_000,
            capture: None,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(summary.imported, vec!["infer-narrow"]);
    let current: Vec<_> = implementer.work()?.current().cloned().collect();
    assert_eq!(current.len(), 1);
    let admitted = current
        .first()
        .ok_or_else(|| "expected admitted work item".to_owned())?;
    assert_eq!(admitted.permitted_paths, inferred);

    // Second sweep is strictly idempotent (no redundant supersede).
    let second = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: false,
            now_ms: 21_000,
            capture: None,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(second.imported.is_empty());
    assert_eq!(second.skipped, vec!["infer-narrow"]);
    Ok(())
}

#[test]
fn infer_cairn_permitted_paths_fails_closed_on_forbidden_wildcards_traversal_and_empty_matches()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(checkout.join("crates/kiln-fleet")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join("crates/.hidden")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join(".env")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join(".ssh")).map_err(|err| err.to_string())?;
    std::fs::create_dir_all(checkout.join(".git")).map_err(|err| err.to_string())?;
    let change_dir = checkout.join(".cairn/changes/bad-paths");
    std::fs::create_dir_all(&change_dir).map_err(|err| err.to_string())?;

    std::fs::write(
        change_dir.join("proposal.md"),
        "# Proposal: bad-paths\n\n\
         ## Impact\n\
         - Forbidden: `.`, `..`, `./`, `../escape`, `/etc/passwd`, `crates/*`, `crates/kiln-?`, `crates/{a,b}`\n\
         - Hidden & metadata: `.git/config`, `.cairn/changes/bad-paths/proposal.md`, `.env`, `.ssh/id_ed25519`, `crates/.hidden/secret.txt`\n\
         - Bare container without manifest: `crates`\n\
         - Nonexistent crate: `crates/ghost-crate/src/lib.rs`, `pkgs/missing-pkg`\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(change_dir.join("design.md"), "# Design\nNo concrete paths.\n")
        .map_err(|err| err.to_string())?;
    std::fs::write(change_dir.join("tasks.md"), "- [ ] Verify fail-closed\n")
        .map_err(|err| err.to_string())?;

    let inferred = super::super::infer_cairn_permitted_paths(&checkout, "bad-paths");
    assert!(
        inferred.is_empty(),
        "forbidden/hidden/unknown/ambiguous paths must fail closed to empty Vec, got {inferred:?}"
    );

    // Symlinked intermediate `.cairn` directory must fail closed.
    #[cfg(unix)]
    {
        let external = dir.path().join("external-cairn");
        std::fs::create_dir_all(external.join("changes/sym-change"))
            .map_err(|err| err.to_string())?;
        std::fs::write(
            external.join("changes/sym-change/proposal.md"),
            "## Impact\n- `crates/kiln-fleet`\n",
        )
        .map_err(|err| err.to_string())?;
        let sym_repo = dir.path().join("sym-repo");
        std::fs::create_dir_all(sym_repo.join("crates/kiln-fleet"))
            .map_err(|err| err.to_string())?;
        std::os::unix::fs::symlink(&external, sym_repo.join(".cairn"))
            .map_err(|err| err.to_string())?;
        assert!(
            super::super::infer_cairn_permitted_paths(&sym_repo, "sym-change").is_empty(),
            "symlinked intermediate .cairn directory must fail closed"
        );
    }

    // Pure bound check: inference caps output at MAX_WORK_PATHS deterministically.
    let mut big_doc = String::from("## Impact\n");
    for idx in 0..(super::super::MAX_WORK_PATHS + 16) {
        big_doc.push_str(&format!("- `crates/unit-{idx:03}/src/lib.rs`\n"));
    }
    let bounded = super::super::infer_permitted_paths_from_docs(None, &[&big_doc], |_| true);
    assert_eq!(bounded.len(), super::super::MAX_WORK_PATHS);
    assert_eq!(bounded.first().map(String::as_str), Some("crates/unit-000"));
    Ok(())
}

#[test]
fn sync_heals_legacy_empty_permitted_paths_and_skips_all_tasks_checked_cairn_changes()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let checkout = dir.path().join("repo");
    std::fs::create_dir_all(checkout.join("crates/kiln-fleet")).map_err(|err| err.to_string())?;

    // Active change with real unit reference.
    let active_dir = checkout.join(".cairn/changes/active-heal");
    std::fs::create_dir_all(&active_dir).map_err(|err| err.to_string())?;
    std::fs::write(
        active_dir.join("proposal.md"),
        "# Proposal: active-heal\n\n## Impact\n- `crates/kiln-fleet/src/delivery/graph/draft.rs`\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(active_dir.join("design.md"), "# Design\n")
        .map_err(|err| err.to_string())?;
    std::fs::write(
        active_dir.join("tasks.md"),
        "- [x] First task\n- [ ] Remaining task\n",
    )
    .map_err(|err| err.to_string())?;

    // Completed change: >= 1 checked task and 0 unchecked tasks (even with fenced `- [ ]`).
    let done_dir = checkout.join(".cairn/changes/already-done");
    std::fs::create_dir_all(&done_dir).map_err(|err| err.to_string())?;
    std::fs::write(
        done_dir.join("proposal.md"),
        "# Proposal: already-done\n\n## Impact\n- `crates/kiln-fleet`\n",
    )
    .map_err(|err| err.to_string())?;
    std::fs::write(done_dir.join("design.md"), "# Design\n")
        .map_err(|err| err.to_string())?;
    let done_tasks = "- [x] Done one\n- [X] Done two\n```md\n- [ ] example inside fence\n```\n";
    std::fs::write(done_dir.join("tasks.md"), done_tasks).map_err(|err| err.to_string())?;

    assert!(super::super::is_cairn_tasks_ready_to_archive(done_tasks));
    assert_eq!(
        super::super::classify_tasks_markdown(done_tasks),
        super::super::CairnTasksStatus::AllComplete { done: 2 }
    );
    assert!(!super::super::is_cairn_tasks_ready_to_archive(
        "Notes without checkboxes.\n"
    ));

    let project = dispatchable_project(checkout);
    let (mut implementer, actors) = open_test_implementer(dir.path())?;

    // Seed legacy auto-imported work item for `active-heal` with empty permitted_paths.
    let legacy_change = super::summary(
        "active-heal",
        crate::cairn_lifecycle::CairnStage::Ready,
        false,
        &[],
    );
    let profile = super::super::draft::default_cairn_verification_profile()
        .map_err(|err| format!("{err:?}"))?;
    let legacy_work =
        super::super::build_cairn_auto_import_work(&project, &legacy_change, "operator", profile)
            .map_err(|err| format!("{err:?}"))?;
    assert!(legacy_work.permitted_paths.is_empty());
    implementer.admit(&legacy_work, None)?;

    // Plan + sync must skip `already-done` and heal `active-heal` to rev 2 with inferred paths.
    let planned = super::super::plan_project_cairn_sync(
        &project,
        &implementer.work()?,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: true,
            now_ms: 30_000,
            capture: None,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(planned.skipped, vec!["already-done"]);
    assert_eq!(planned.works.len(), 1);
    let (planned_id, planned_work) = planned
        .works
        .first()
        .ok_or_else(|| "expected healed planned work".to_owned())?;
    assert_eq!(planned_id, "active-heal");
    assert_eq!(planned_work.revision, 2);
    assert_eq!(planned_work.permitted_paths, vec!["crates/kiln-fleet"]);

    let synced = super::super::sync_project_cairns(
        &project,
        &mut implementer,
        super::super::CairnSyncOptions {
            enrolled_actors: &actors,
            caller_actor: "operator",
            include_incomplete: true,
            now_ms: 31_000,
            capture: None,
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    assert_eq!(synced.imported, vec!["active-heal"]);
    assert_eq!(synced.skipped, vec!["already-done"]);
    assert_eq!(implementer.work()?.current().count(), 1);
    let healed = implementer
        .work()?
        .current()
        .next()
        .cloned()
        .ok_or_else(|| "expected 1 healed work item".to_owned())?;
    assert_eq!(healed.revision, 2);
    assert_eq!(healed.permitted_paths, vec!["crates/kiln-fleet"]);
    Ok(())
}
