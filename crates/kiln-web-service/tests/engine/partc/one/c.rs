fn assert_partial_retry_graph(
    retried: &serde_json::Value,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
) -> crate::support::TestResult {
    assert_eq!(
        super::helpers::ptr(retried, "/selected_nodes")?,
        &serde_json::json!(["publish", "test"])
    );
    let node_ids = super::helpers::ptr(retried, "/nodes")?
        .as_array()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| node.pointer("/id").cloned())
                .collect::<Vec<_>>()
        });
    assert_eq!(
        node_ids,
        Some(vec![
            serde_json::json!("publish"),
            serde_json::json!("test"),
        ])
    );
    assert_eq!(
        super::helpers::ptr(retried, "/edges")?,
        &serde_json::json!([{"source": "test", "target": "publish"}])
    );
    let plan = backend
        .lock()
        .plan
        .clone()
        .ok_or_else(|| "fixture plan missing".to_owned())?;
    assert_eq!(plan.nodes.len(), 2);
    assert!(!plan.nodes.iter().any(|node| node.id.as_str() == "build"));
    Ok(())
}

fn tamper_selected_nodes(
    profile: &kiln_web_service::profile::ServiceProfile,
    retried: &serde_json::Value,
) -> crate::support::TestResult {
    let connection = super::helpers::open_state_db(profile)?;
    let changed = connection
        .execute(
            "UPDATE runs SET selected_nodes_json=?1 WHERE run_id=?2",
            rusqlite::params![
                serde_json::json!(["build", "test", "publish"]).to_string(),
                super::helpers::run_id(retried)?,
            ],
        )
        .map_err(crate::support::err)?;
    assert_eq!(changed, 1);
    Ok(())
}

#[test]
fn failed_retry_executes_only_failed_downstream_graph_and_restore_rejects_tampering()
-> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::helpers::configure_dag(&mut profile)?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let original =
        crate::support::client::value(&crate::support::client::start(&mut engine, "original")?)?;
    {
        let mut state = backend.lock();
        state.failed_nodes.insert("test".into());
        state.skipped_nodes.insert("publish".into());
    }
    super::helpers::finish(&mut engine, &backend)?;
    {
        let mut state = backend.lock();
        state.is_terminal = false;
        state.failed_nodes.clear();
        state.skipped_nodes.clear();
    }
    let retried = crate::support::client::value(&super::helpers::rerun(
        &mut engine,
        &original,
        "failed-only",
        "failed",
    )?)?;
    assert_partial_retry_graph(&retried, &backend)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::env::poll(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 2);
    drop(engine);
    tamper_selected_nodes(&profile, &retried)?;
    assert!(crate::support::env::try_open(profile, backend).is_err());
    Ok(())
}

#[test]
fn missing_subset_provider_route_is_not_a_full_graph_fallback_or_success()
-> crate::support::TestResult {
    let (_root, mut profile, _) = crate::support::env::fixture()?;
    super::helpers::configure_dag(&mut profile)?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        registered_node_sets: Some([vec!["build".into(), "publish".into(), "test".into()]].into()),
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let original =
        crate::support::client::value(&crate::support::client::start(&mut engine, "original")?)?;
    backend.lock().failed_nodes.insert("test".into());
    backend.lock().skipped_nodes.insert("publish".into());
    super::helpers::finish(&mut engine, &backend)?;
    let retried = crate::support::client::value(&super::helpers::rerun(
        &mut engine,
        &original,
        "missing-route",
        "failed",
    )?)?;
    assert_eq!(super::helpers::ptr(&retried, "/outcome")?, "Unknown");
    assert_eq!(
        super::helpers::ptr(&retried, "/error_code")?,
        "provider_rejected"
    );
    assert_eq!(super::helpers::ptr(&retried, "/phase")?, "unknown");
    assert_eq!(backend.lock().dispatches, 2);
    let plan = backend
        .lock()
        .plan
        .clone()
        .ok_or_else(|| "fixture plan missing".to_owned())?;
    assert_eq!(plan.nodes.len(), 2);
    assert_eq!(
        super::helpers::rerun(&mut engine, &retried, "unsafe-again", "failed")?.status,
        409
    );
    Ok(())
}
