fn build_ci_facts(repository_key: &str) -> kiln_web_service::work::ci::CiFacts {
    kiln_web_service::work::ci::CiFacts::new(
        [
            kiln_web_service::work::ci::CiProjectFact {
                id: "project-a".into(),
                label: "Alpha project".into(),
                repository: "/repo".into(),
                repository_key: repository_key.to_owned(),
                scope_root: Some("crates/alpha".into()),
            },
            kiln_web_service::work::ci::CiProjectFact {
                id: "project-b".into(),
                label: "Beta project".into(),
                repository: "/repo".into(),
                repository_key: repository_key.to_owned(),
                scope_root: Some("crates/beta".into()),
            },
        ],
        [
            ("run-a".to_owned(), "project-a".to_owned()),
            ("run-b".to_owned(), "project-b".to_owned()),
        ],
    )
}

fn create_linked_issue(
    workspace: &kiln_web_service::work::Workspace,
    request: &str,
    title: &str,
    run: &str,
) -> super::super::helpers::TestResult<serde_json::Value> {
    super::super::helpers::accepted(super::super::helpers::post(
        workspace,
        &super::super::helpers::create(
            request,
            "issue",
            serde_json::json!({"title": title, "links": [{"kind": "run", "id": run}]}),
        ),
        super::super::helpers::ALICE,
        110,
    )?)
}

fn check_ci_listing(
    workspace: &kiln_web_service::work::Workspace,
    ci: &kiln_web_service::work::ci::CiFacts,
    issues: [&serde_json::Value; 4],
) -> super::super::helpers::TestResult {
    let [alpha, beta, lost, unlinked] = issues;
    let listing = super::super::helpers::body(&workspace.response_with_ci(
        "GET",
        "/api/work",
        &[],
        kiln_web_service::engine::Role::Viewer,
        super::super::helpers::ALICE,
        999,
        ci,
    ))?;
    assert_eq!(
        super::super::helpers::field(&listing, "/ci/schema")?,
        "kiln.work.ci.v1"
    );
    assert_eq!(
        super::super::helpers::field(&listing, "/ci/projects/0/id")?,
        "project-a"
    );
    assert_eq!(
        super::super::helpers::field(
            &listing,
            &format!(
                "/ci/records/{}/0",
                super::super::helpers::text(alpha, "/id")?
            )
        )?,
        "project-a"
    );
    assert_eq!(
        super::super::helpers::field(
            &listing,
            &format!(
                "/ci/records/{}/0",
                super::super::helpers::text(beta, "/id")?
            )
        )?,
        "project-b"
    );
    let records = super::super::helpers::field(&listing, "/ci/records")?
        .as_object()
        .ok_or("ci records missing")?;
    assert!(!records.contains_key(super::super::helpers::text(lost, "/id")?));
    assert!(!records.contains_key(super::super::helpers::text(unlinked, "/id")?));
    Ok(())
}

fn check_monorepo_lanes(
    workspace: &kiln_web_service::work::Workspace,
    ci: &kiln_web_service::work::ci::CiFacts,
    view_id: &str,
    issues: [&serde_json::Value; 4],
) -> super::super::helpers::TestResult {
    let [alpha, beta, lost, unlinked] = issues;
    let board = super::super::helpers::body(&super::super::kit::board_with_ci(
        workspace,
        &format!("view={view_id}"),
        super::super::helpers::ALICE,
        ci,
    ))?;
    assert_eq!(
        super::super::helpers::field(&board, "/lane_by")?,
        "ci_project"
    );
    assert_eq!(
        super::super::kit::column_statuses(&board)?,
        ["project-a", "project-b"]
    );
    assert_eq!(
        super::super::helpers::field(&board, "/columns/0/ci/label")?,
        "Alpha project"
    );
    assert_eq!(
        super::super::helpers::field(&board, "/columns/0/ci/repository")?,
        "/repo"
    );
    assert_eq!(
        super::super::kit::card_ids(super::super::helpers::field(&board, "/columns/0")?)?,
        [super::super::helpers::text(alpha, "/id")?]
    );
    assert_eq!(
        super::super::kit::card_ids(super::super::helpers::field(&board, "/columns/1")?)?,
        [super::super::helpers::text(beta, "/id")?]
    );
    assert_eq!(super::super::helpers::field(&board, "/columns/1/total")?, 1);
    let other = super::super::kit::card_ids(super::super::helpers::field(&board, "/other")?)?;
    assert!(other.contains(&super::super::helpers::text(lost, "/id")?.to_owned()));
    assert!(other.contains(&super::super::helpers::text(unlinked, "/id")?.to_owned()));
    assert_eq!(
        super::super::helpers::field(&board, "/move_columns/0/status")?,
        "triage"
    );
    assert!(board.pointer("/move_columns/0/ci").is_none());
    Ok(())
}

fn check_monorepo_filters(
    workspace: &kiln_web_service::work::Workspace,
    ci: &kiln_web_service::work::ci::CiFacts,
    view_id: &str,
    repository_key: &str,
    alpha: &serde_json::Value,
) -> super::super::helpers::TestResult {
    let alice = super::super::helpers::ALICE;
    let filtered = super::super::helpers::body(&super::super::kit::board_with_ci(
        workspace,
        &format!("view={view_id}&ci_project=project-a"),
        alice,
        ci,
    ))?;
    assert_eq!(
        filtered.pointer("/matched_issues"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        super::super::kit::column_statuses(&filtered)?,
        ["project-a"]
    );
    assert_eq!(
        super::super::kit::card_ids(super::super::helpers::field(&filtered, "/columns/0")?)?,
        [super::super::helpers::text(alpha, "/id")?]
    );
    let repository = super::super::helpers::body(&super::super::kit::board_with_ci(
        workspace,
        &format!("view={view_id}&ci_repository={repository_key}"),
        alice,
        ci,
    ))?;
    assert_eq!(
        super::super::kit::column_statuses(&repository)?,
        ["project-a", "project-b"]
    );
    assert_eq!(
        repository.pointer("/matched_issues"),
        Some(&serde_json::json!(2))
    );
    Ok(())
}

// r[verify kiln.work.monorepo.facts.scenario.resolved] r[verify kiln.work.monorepo.facts.scenario.unknown] r[verify kiln.work.monorepo.board.scenario.lanes] r[verify kiln.work.monorepo.filter.scenario.project] r[verify kiln.work.monorepo.filter.scenario.repository] r[verify kiln.work.monorepo.grouping.scenario.grouped]
#[test]
fn monorepo_work_views_join_exact_runs_group_and_lane_the_board()
-> super::super::helpers::TestResult {
    let fixture = super::super::helpers::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let alpha = create_linked_issue(&workspace, "linked-alpha", "Alpha work", "run-a")?;
    let beta = create_linked_issue(&workspace, "linked-beta", "Beta work", "run-b")?;
    let lost = create_linked_issue(&workspace, "linked-lost", "Lost work", "run-lost")?;
    let unlinked = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "unlinked",
            "issue",
            serde_json::json!({"title": "Unlinked work"}),
        ),
        super::super::helpers::ALICE,
        111,
    )?)?;
    let repository_key = "a".repeat(64);
    let ci = build_ci_facts(&repository_key);
    let issues = [&alpha, &beta, &lost, &unlinked];
    check_ci_listing(&workspace, &ci, issues)?;
    let view = super::super::helpers::accepted(super::super::helpers::post(
        &workspace,
        &super::super::helpers::create(
            "monorepo-view",
            "view",
            serde_json::json!({
                "title": "Monorepo board",
                "view": {
                    "filters": {}, "sort": "updated", "group_by": "ci_project",
                    "layout": "board", "shared": true,
                    "board": {"columns": [], "lane_by": "ci_project"}
                }
            }),
        ),
        super::super::helpers::ALICE,
        120,
    )?)?;
    let view_id = super::super::helpers::text(&view, "/id")?;
    check_monorepo_lanes(&workspace, &ci, view_id, issues)?;
    check_monorepo_filters(&workspace, &ci, view_id, &repository_key, &alpha)?;
    Ok(())
}
