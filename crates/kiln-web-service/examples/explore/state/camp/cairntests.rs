//! Cairn workspace change register and detail integration tests over the synthetic campaign store.

fn read_cairn(
    database: &std::path::Path,
    target: &str,
    observe: &dyn Fn() -> kiln_web_service::cairn_workspace::agents::InventoryObservation,
) -> crate::app::Result<serde_json::Value> {
    let response = kiln_web_service::cairn_workspace::http::response(
        Some(database),
        "GET",
        target,
        kiln_web_service::engine::Role::Viewer,
        observe,
    );
    assert_eq!(response.status, 200, "{target}");
    Ok(serde_json::from_slice(&response.body)?)
}

fn assert_index_lanes(
    database: &std::path::Path,
    inventory_reads: &std::cell::Cell<usize>,
    observe: &dyn Fn() -> kiln_web_service::cairn_workspace::agents::InventoryObservation,
) -> crate::app::Result {
    let index = read_cairn(
        database,
        kiln_web_service::cairn_workspace::http::INDEX_ROUTE,
        observe,
    )?;
    assert_eq!(inventory_reads.get(), 0, "the index reads no inventory");
    let changes: Vec<&str> = index
        .get("changes")
        .and_then(serde_json::Value::as_array)
        .ok_or("index has no changes")?
        .iter()
        .filter_map(|change| change.get("change").and_then(serde_json::Value::as_str))
        .collect();
    assert_eq!(
        changes,
        [
            "synthetic-assurance",
            "synthetic-lifecycle",
            "synthetic-planning",
            "synthetic-ready"
        ]
    );
    let lanes: Vec<(&str, &str, u64)> = index
        .get("changes")
        .and_then(serde_json::Value::as_array)
        .ok_or("index has no changes")?
        .iter()
        .filter_map(|change| {
            Some((
                change.get("change")?.as_str()?,
                change.get("lane")?.as_str()?,
                change.get("open_decisions")?.as_u64()?,
            ))
        })
        .collect();
    assert_eq!(
        lanes,
        [
            ("synthetic-assurance", "ready", 1),
            ("synthetic-lifecycle", "awaiting", 1),
            ("synthetic-planning", "attention", 0),
            ("synthetic-ready", "in_progress", 1)
        ]
    );
    Ok(())
}

fn assert_inventory_refusal(
    database: &std::path::Path,
    target: &str,
    planning: &serde_json::Value,
) -> crate::app::Result {
    let refused_resp = kiln_web_service::cairn_workspace::http::response(
        Some(database),
        "GET",
        target,
        kiln_web_service::engine::Role::Viewer,
        &|| {
            kiln_web_service::cairn_workspace::agents::InventoryObservation::Unavailable(
                "inventory_input_unavailable".into(),
            )
        },
    );
    assert_eq!(refused_resp.status, 200);
    let refused: serde_json::Value = serde_json::from_slice(&refused_resp.body)?;
    assert_eq!(
        (
            refused.pointer("/agents/source"),
            refused.pointer("/agents/reason"),
            refused.pointer("/agents/definitions"),
            refused.pointer("/units/0/native_id"),
        ),
        (
            Some(&serde_json::json!("unavailable")),
            Some(&serde_json::json!("inventory_input_unavailable")),
            Some(&serde_json::json!([])),
            Some(&serde_json::json!("synthetic-planning/task-plan")),
        )
    );
    assert_ne!(refused.get("identity"), planning.get("identity"));
    Ok(())
}

fn assert_planning_and_refusal(
    database: &std::path::Path,
    inventory_reads: &std::cell::Cell<usize>,
    observe: &dyn Fn() -> kiln_web_service::cairn_workspace::agents::InventoryObservation,
) -> crate::app::Result {
    let repo_id = kiln_web_service::inventory::campaign_projection::repository_identity(
        crate::state::camp::REPOSITORY,
    );
    let target = format!(
        "{}?repository={repo_id}&change=synthetic-planning",
        kiln_web_service::cairn_workspace::http::DETAIL_ROUTE
    );
    let planning = read_cairn(database, &target, observe)?;
    assert_eq!(
        planning.pointer("/units/0/native_id"),
        Some(&serde_json::json!("synthetic-planning/task-plan"))
    );
    assert_eq!(
        planning.pointer("/units/0/attempts/0/phase"),
        Some(&serde_json::json!("failed"))
    );
    assert_eq!(planning.pointer("/units/0/attempts/1"), None);
    assert_eq!(inventory_reads.get(), 1);
    assert_eq!(
        planning.pointer("/agents/source"),
        Some(&serde_json::json!("admitted"))
    );
    assert_eq!(
        planning.pointer("/agents/workflow_revisions/source"),
        Some(&serde_json::json!("admitted"))
    );
    assert_eq!(
        planning
            .pointer("/agents/workflow_revisions/definitions/0/selected_for_new_sessions/state"),
        Some(&serde_json::json!("recorded"))
    );
    assert_eq!(
        planning.pointer("/agents/definitions/0/selected_for_new_sessions/state"),
        Some(&serde_json::json!("recorded"))
    );
    let text = planning.to_string();
    assert!(!text.contains("worker-a-session"));
    assert!(!text.contains("worker-a-workspace"));
    for withheld in ["session-a", "session-b", "verify-change", "definition_name"] {
        assert!(!text.contains(withheld), "{withheld} leaked");
    }
    assert_inventory_refusal(database, &target, &planning)
}

fn assert_ready_and_lifecycle(
    detail: &dyn Fn(&str) -> crate::app::Result<serde_json::Value>,
) -> crate::app::Result {
    let ready = detail("synthetic-ready")?;
    assert_eq!(
        (
            ready.pointer("/units/0/attempts/0/applicability"),
            ready.pointer("/units/0/attempts/1/applicability"),
            ready.pointer("/units/0/facets/execution"),
        ),
        (
            Some(&serde_json::json!("historical")),
            Some(&serde_json::json!("current")),
            Some(&serde_json::json!("claimed"))
        )
    );
    assert_eq!(
        ready.pointer("/memberships/0/work_binding"),
        Some(&serde_json::json!("stale"))
    );
    assert!(
        ready
            .get("blockers")
            .and_then(serde_json::Value::as_array)
            .ok_or("detail has no blockers")?
            .iter()
            .any(|blocker| blocker.get("condition")
                == Some(&serde_json::json!("stale_work_binding")))
    );
    let lifecycle = detail("synthetic-lifecycle")?;
    assert_eq!(
        (
            lifecycle.pointer("/units"),
            lifecycle.pointer("/memberships/0/goal"),
            lifecycle.pointer("/memberships/0/stage"),
        ),
        (
            Some(&serde_json::json!([])),
            Some(&serde_json::json!("native_lifecycle_complete")),
            Some(&serde_json::json!("lifecycle"))
        )
    );
    Ok(())
}

fn assert_remaining_changes(
    database: &std::path::Path,
    observe: &dyn Fn() -> kiln_web_service::cairn_workspace::agents::InventoryObservation,
) -> crate::app::Result {
    let repo_id = kiln_web_service::inventory::campaign_projection::repository_identity(
        crate::state::camp::REPOSITORY,
    );
    let detail = |change: &str| {
        read_cairn(
            database,
            &format!(
                "{}?repository={repo_id}&change={change}",
                kiln_web_service::cairn_workspace::http::DETAIL_ROUTE
            ),
            observe,
        )
    };
    let assurance = detail("synthetic-assurance")?;
    assert_eq!(
        assurance.pointer("/units/0/current_work/0/dependencies/0/state"),
        Some(&serde_json::json!("current"))
    );
    assert_eq!(
        assurance.pointer("/units/0/current_work/0/dependencies/0/native_ids"),
        Some(&serde_json::json!(["synthetic-planning/task-plan"]))
    );
    assert!(
        assurance
            .get("decisions")
            .and_then(serde_json::Value::as_array)
            .ok_or("detail has no decisions")?
            .iter()
            .any(|decision| decision.get("category") == Some(&serde_json::json!("required_review")))
    );
    assert_ready_and_lifecycle(&detail)
}

// r[verify kiln.cairn.workspace.scenario.example]
// r[verify kiln.cairn.workspace.agents.scenario.source]
#[test]
fn synthetic_cairn_changes_join_real_work_attempts_and_members() -> crate::app::Result {
    let root = tempfile::tempdir()?;
    let database = crate::state::camp::seed::run(root.path())?;
    let inventory_reads = std::cell::Cell::new(0_usize);
    let observe = || {
        inventory_reads.set(inventory_reads.get() + 1);
        crate::state::inv::cairn_observation()
    };
    assert_index_lanes(&database, &inventory_reads, &observe)?;
    assert_planning_and_refusal(&database, &inventory_reads, &observe)?;
    assert_remaining_changes(&database, &observe)?;
    Ok(())
}
