fn spawn_process_writer(
    executable: &std::path::Path,
    directory: &std::path::Path,
    slot: &str,
) -> crate::codereview::env::TestResult<std::process::Child> {
    let slot_dir = directory.join(format!("slot-{slot}"));
    std::fs::create_dir_all(&slot_dir)?;
    let marker = serde_json::json!({
        "directory": directory.to_str().ok_or("fixture dir utf8")?,
        "slot": slot
    });
    std::fs::write(
        slot_dir.join(".kiln-review-process-fixture.json"),
        serde_json::to_vec(&marker)?,
    )?;
    Ok(std::process::Command::new(executable)
        .args(["--exact", "process_writer", "--nocapture"])
        .current_dir(&slot_dir)
        .spawn()?)
}

#[test]
fn separate_processes_cannot_overwrite_the_same_expected_version()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "create")?;
    let directory = fixture.profile.database.parent().ok_or("fixture parent")?;
    std::fs::write(
        directory.join("profile.json"),
        serde_json::to_vec(&fixture.profile)?,
    )?;
    for slot in ["one", "two"] {
        std::fs::write(
            directory.join(format!("request-{slot}.json")),
            serde_json::to_vec(&crate::codereview::rpc::update(
                slot,
                &change,
                serde_json::json!({"type": "edit", "title": slot, "description": ""}),
            )?)?,
        )?;
    }
    let executable = std::env::current_exe()?;
    let mut first = spawn_process_writer(&executable, directory, "one")?;
    let mut second = spawn_process_writer(&executable, directory, "two")?;
    assert!(first.wait()?.success());
    assert!(second.wait()?.success());
    let mut statuses = Vec::with_capacity(2);
    for slot in ["one", "two"] {
        let result: serde_json::Value = serde_json::from_slice(&std::fs::read(
            directory.join(format!("result-{slot}.json")),
        )?)?;
        statuses.push(
            crate::codereview::rpc::field(&result, "/status")?
                .as_u64()
                .ok_or("status")?,
        );
    }
    assert_eq!(statuses.iter().filter(|status| **status == 200).count(), 1);
    assert!(
        statuses
            .iter()
            .all(|status| matches!(status, 200 | 409 | 503))
    );
    let result =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&result, "/change/version")?,
        &serde_json::json!(2)
    );
    assert!(matches!(
        crate::codereview::rpc::field(&result, "/change/title")?.as_str(),
        Some("one" | "two")
    ));
    Ok(())
}

fn create_dependent_child(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    parent: &serde_json::Value,
) -> crate::codereview::env::TestResult<serde_json::Value> {
    let created = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::global(
            "child",
            serde_json::json!({
                "type": "create",
                "commit": fixture.second,
                "target_ref": crate::codereview::env::MAIN,
                "title": "Dependent patch",
                "description": "",
                "wip": false
            }),
        ),
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    let created = crate::codereview::rpc::detail(
        workspace,
        crate::codereview::rpc::field(&created, "/change")?,
        crate::codereview::env::ALICE,
        &[],
    )?;
    let child = crate::codereview::rpc::field(&created, "/change")?.clone();
    let child = crate::codereview::rpc::change_after(
        workspace,
        &child,
        crate::codereview::rpc::Step {
            request: "child-reviewer",
            action: serde_json::json!({"type": "set_reviewer", "principal": crate::codereview::env::BOB, "role": "reviewer"}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let child = crate::codereview::rpc::change_after(
        workspace,
        &child,
        crate::codereview::rpc::Step {
            request: "child-vote",
            action: serde_json::json!({"type": "vote", "value": "approve"}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    crate::codereview::rpc::change_after(
        workspace,
        &child,
        crate::codereview::rpc::Step {
            request: "child-dependency",
            action: serde_json::json!({
                "type": "set_dependencies",
                "dependencies": [{
                    "change": crate::codereview::rpc::field(parent, "/id")?,
                    "revision": crate::codereview::rpc::field(parent, "/revisions/0/id")?
                }]
            }),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )
}

#[test]
fn declared_stack_submits_in_dependency_order_with_fresh_exact_target_candidates()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let parent = crate::codereview::rpc::approved(&workspace, &fixture)?;
    let child = create_dependent_child(&fixture, &workspace, &parent)?;
    assert_eq!(
        crate::codereview::rpc::post(
            &workspace,
            &crate::codereview::rpc::update(
                "cycle",
                &parent,
                serde_json::json!({
                    "type": "set_dependencies",
                    "dependencies": [{
                        "change": crate::codereview::rpc::field(&child, "/id")?,
                        "revision": crate::codereview::rpc::field(&child, "/revisions/0/id")?
                    }]
                }),
            )?,
            crate::codereview::env::ALICE,
            &[],
        )?
        .status,
        409
    );
    let child_ci = fixture.ci(&fixture.second, 2, true);
    assert_eq!(
        crate::codereview::rpc::post(
            &workspace,
            &crate::codereview::rpc::update(
                "dependency-open",
                &child,
                serde_json::json!({"type": "prepare_submit"}),
            )?,
            crate::codereview::env::CAROL,
            std::slice::from_ref(&child_ci),
        )?
        .status,
        409
    );
    let parent_ci = fixture.ci(&fixture.first, 1, true);
    let parent = crate::codereview::rpc::change_after(
        &workspace,
        &parent,
        crate::codereview::rpc::Step {
            request: "parent-prepare",
            action: serde_json::json!({"type": "prepare_submit"}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&parent_ci),
        },
    )?;
    let parent = crate::codereview::rpc::change_after(
        &workspace,
        &parent,
        crate::codereview::rpc::Step {
            request: "parent-submit",
            action: serde_json::json!({"type": "submit", "candidate_id": crate::codereview::rpc::field(&parent, "/candidate/id")?}),
            actor: crate::codereview::env::CAROL,
            ci: &[parent_ci],
        },
    )?;
    assert_eq!(fixture.target(crate::codereview::env::MAIN)?, fixture.first);
    submit_dependent_child(&fixture, &workspace, &parent, &child, child_ci)
}

fn submit_dependent_child(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
    parent: &serde_json::Value,
    child: &serde_json::Value,
    child_ci: kiln_review_core::change_review::CiFact,
) -> crate::codereview::env::TestResult {
    let child = crate::codereview::rpc::change_after(
        workspace,
        child,
        crate::codereview::rpc::Step {
            request: "child-prepare",
            action: serde_json::json!({"type": "prepare_submit"}),
            actor: crate::codereview::env::CAROL,
            ci: std::slice::from_ref(&child_ci),
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&child, "/candidate/target")?,
        &serde_json::json!(fixture.first)
    );
    assert_eq!(
        crate::codereview::rpc::field(&child, "/revisions/0/base")?,
        &serde_json::json!(fixture.base)
    );
    assert_eq!(
        crate::codereview::rpc::field(&child, "/candidate/dependencies/0/revision")?,
        crate::codereview::rpc::field(parent, "/revisions/0/id")?
    );
    let child = crate::codereview::rpc::change_after(
        workspace,
        &child,
        crate::codereview::rpc::Step {
            request: "child-submit",
            action: serde_json::json!({"type": "submit", "candidate_id": crate::codereview::rpc::field(&child, "/candidate/id")?}),
            actor: crate::codereview::env::CAROL,
            ci: &[child_ci],
        },
    )?;
    assert_eq!(
        crate::codereview::rpc::field(&child, "/state")?,
        "submitted"
    );
    assert_eq!(
        fixture.target(crate::codereview::env::MAIN)?,
        fixture.second
    );
    let stack =
        crate::codereview::rpc::detail(workspace, &child, crate::codereview::env::BOB, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&stack, "/stack/dependencies/0/id")?,
        crate::codereview::rpc::field(parent, "/id")?
    );
    assert_eq!(
        crate::codereview::rpc::field(&stack, "/stack/dependencies/0/state")?,
        "submitted"
    );
    Ok(())
}
