//! Unit tests for core observation staleness and listing constants.

#[test]
fn core_counts_expire_and_missing_hosts_are_not_idle() {
    let mut view = crate::gateway::core::HostObservations::empty();
    assert_eq!(
        view.project("local", 1)
            .get("state")
            .and_then(serde_json::Value::as_str),
        Some("unreachable")
    );
    view.update(
        Some(std::collections::BTreeMap::from([(
            "local".to_owned(),
            crate::core_observer::CoreHost {
                connected: true,
                terminals: Some(0),
                statuses: Some(std::collections::BTreeMap::new()),
            },
        )])),
        2,
    );
    assert_eq!(
        view.project("local", 2)
            .get("terminals")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );
    assert_eq!(
        view.project("absent", 2)
            .get("state")
            .and_then(serde_json::Value::as_str),
        Some("not_reporting")
    );
    assert_eq!(
        view.project("local", 2 + crate::gateway::core::CORE_STALE_MS)
            .get("state")
            .and_then(serde_json::Value::as_str),
        Some("stale")
    );
    view.update(None, 3);
    let stale = view.project("local", 3);
    assert_eq!(
        stale.get("state").and_then(serde_json::Value::as_str),
        Some("stale")
    );
    assert_eq!(
        stale
            .get("last_seen_at_ms")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert!(
        stale
            .get("terminals")
            .is_some_and(serde_json::Value::is_null)
    );
    assert!(
        stale
            .get("statuses")
            .is_some_and(serde_json::Value::is_null)
    );
}

#[test]
fn max_listed_work_is_five_hundred() {
    assert_eq!(crate::gateway::core::MAX_LISTED_WORK, 500);
}
