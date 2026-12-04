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
                panes: Vec::new(),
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

#[test]
fn live_panes_returns_mirror_snapshot_only_when_fresh_and_connected() {
    let mut view = crate::gateway::core::HostObservations::empty();
    assert!(view.live_panes("aspen3", 10).is_none());

    let sample_pane = kiln_fleet_core::wire_types::WireHerdrPane {
        pane_id: "t11".to_owned(),
        workspace_id: "hc".to_owned(),
        tab_id: "hc:t1".to_owned(),
        agent_status: Some("blocked".to_owned()),
        agent: Some("claude".to_owned()),
        name: Some("kiln-worker".to_owned()),
        pane_label: None,
        cwd: Some("/home/brittonr/git/kiln".to_owned()),
        foreground_cwd: Some("/home/brittonr/git/kiln".to_owned()),
        focused: None,
        seen: Some(false),
        terminal_title_stripped: Some("Needs approval".to_owned()),
        scroll: None,
        revision: Some(42),
        terminal_id: Some("aspen3/t11".to_owned()),
        status_kind: Some("permission".to_owned()),
        status_msg: Some("Approve cargo test?".to_owned()),
        status_progress: Some(75),
        status_ms: Some(1_700_000_000_000),
        turn: Some(42),
        unseen_turns: Some(3),
        foreground_cmd: Some("claude".to_owned()),
        parent_pane_id: Some("t1".to_owned()),
        osc7501_reported: Some(true),
        backend: Some("hc".to_owned()),
        listening_ports: None,
        resume_program: None,
        status_records_count: None,
    };

    view.update(
        Some(std::collections::BTreeMap::from([
            (
                "aspen3".to_owned(),
                crate::core_observer::CoreHost {
                    connected: true,
                    terminals: Some(1),
                    statuses: Some(std::collections::BTreeMap::from([("blocked", 1)])),
                    panes: vec![sample_pane.clone()],
                },
            ),
            (
                "aspen1".to_owned(),
                crate::core_observer::CoreHost {
                    connected: false,
                    terminals: None,
                    statuses: None,
                    panes: vec![sample_pane.clone()],
                },
            ),
        ])),
        1_000,
    );

    // Fresh + connected returns the live snapshot.
    assert_eq!(
        view.live_panes("aspen3", 1_000 + crate::gateway::core::CORE_STALE_MS - 1),
        Some((vec![sample_pane], 1_000))
    );
    // Disconnected or unknown hosts return None so caller falls back cleanly.
    assert!(view.live_panes("aspen1", 1_050).is_none());
    assert!(view.live_panes("missing", 1_050).is_none());
    // Expired snapshot returns None.
    assert!(
        view.live_panes("aspen3", 1_000 + crate::gateway::core::CORE_STALE_MS)
            .is_none()
    );
    // Invalidated snapshot returns None.
    view.update(None, 1_100);
    assert!(view.live_panes("aspen3", 1_100).is_none());
}
