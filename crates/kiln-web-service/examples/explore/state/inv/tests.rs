//! Unit tests for synthetic disconnected inventory projection and fail-closed query checks.

#[test]
fn normalized_example_has_distinct_inventories_and_no_live_readiness() -> crate::app::Result {
    let inventory: serde_json::Value =
        serde_json::from_slice(&crate::state::inv::response("GET", "/api/inventory")?.body)?;
    assert_eq!(
        inventory.get("schema"),
        Some(&serde_json::json!("kiln.observe.inventory.v2"))
    );
    assert_eq!(
        inventory.pointer("/snapshot/synthetic"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        inventory
            .pointer("/snapshot/agents")
            .and_then(serde_json::Value::as_array)
            .ok_or("agents array missing")?
            .len(),
        1
    );
    assert_eq!(
        inventory
            .pointer("/snapshot/workers")
            .and_then(serde_json::Value::as_array)
            .ok_or("workers array missing")?
            .len(),
        2
    );
    assert_eq!(
        inventory
            .pointer("/snapshot/models")
            .and_then(serde_json::Value::as_array)
            .ok_or("models array missing")?
            .len(),
        1
    );
    assert_eq!(
        inventory.get("work_requirements_unknown"),
        Some(&serde_json::json!(true))
    );
    let target = format!("/api/inventory?work={}", crate::state::inv::SYNTHETIC_WORK);
    let explained: serde_json::Value =
        serde_json::from_slice(&crate::state::inv::response("GET", &target)?.body)?;
    assert_eq!(
        explained.pointer("/explanation/work_version"),
        Some(&serde_json::json!(crate::state::inv::SYNTHETIC_WORK))
    );
    assert_eq!(
        explained.pointer("/explanation/dispatch_authorized"),
        Some(&serde_json::json!(false))
    );
    assert!(
        explained
            .pointer("/explanation/blockers")
            .and_then(serde_json::Value::as_array)
            .ok_or("blockers array missing")?
            .iter()
            .any(
                |blocker| blocker.get("code") == Some(&serde_json::json!("synthetic_disconnected"))
            )
    );
    assert!(
        explained
            .pointer("/explanation/candidates")
            .and_then(serde_json::Value::as_array)
            .ok_or("candidates array missing")?
            .iter()
            .all(|candidate| candidate.get("observed_eligible") == Some(&serde_json::json!(false)))
    );
    Ok(())
}

#[test]
fn unknown_malformed_queries_and_mutation_fail_closed() -> crate::app::Result {
    assert_eq!(
        crate::state::inv::response("POST", "/api/inventory")?.status,
        405
    );
    assert_eq!(
        crate::state::inv::response("GET", "/api/inventory?work=invalid")?.status,
        400
    );
    assert_eq!(
        crate::state::inv::response("GET", &format!("/api/inventory?work={}", "c".repeat(64)))?
            .status,
        404
    );
    assert_eq!(
        crate::state::inv::response(
            "GET",
            &format!(
                "/api/inventory?work={}&extra=1",
                crate::state::inv::SYNTHETIC_WORK
            )
        )?
        .status,
        400
    );
    Ok(())
}
