//! Rich Herdr window parser and attention ordering contract tests.

const RICH_WINDOWS_JSON: &str = r#"{
    "machine": "aspen3",
    "windows": [
        {
            "pane_id": "w1:p1",
            "workspace_id": "w1",
            "tab_id": "w1:t1",
            "agent_status": "working",
            "agent": "claude",
            "pane_label": "backend",
            "cwd": "/srv/kiln",
            "focused": true,
            "seen": false,
            "terminal_title_stripped": "cargo test --offline",
            "scroll": {
                "offset_from_bottom": 18,
                "max_offset_from_bottom": 300,
                "viewport_rows": 42
            }
        },
        {
            "pane_id": "w2:p2",
            "workspace_id": "w2",
            "tab_id": "w2:t2",
            "agent_status": "blocked",
            "agent": "omp",
            "label": "legacy-label-key",
            "foreground_cwd": "/srv/herdr"
        },
        {
            "pane_id": "w3:p3",
            "workspace_id": 123,
            "tab_id": false,
            "agent_status": 99,
            "agent": null,
            "pane_label": [],
            "cwd": {},
            "focused": "yes",
            "seen": "no",
            "terminal_title_stripped": 42,
            "scroll": {
                "offset_from_bottom": 99999999999999,
                "max_offset_from_bottom": -1,
                "viewport_rows": 70000
            }
        }
    ]
}"#;

#[test]
fn parses_rich_herdr_window_primary_fields() {
    let panes = crate::radar::parse_windows_json("aspen3", RICH_WINDOWS_JSON);
    assert_eq!(panes.len(), 3);

    let first = panes.first().unwrap_or_else(|| unreachable!());
    assert_eq!(first.machine, "aspen3");
    assert_eq!(first.pane_id, "w1:p1");
    assert_eq!(first.workspace_id.as_deref(), Some("w1"));
    assert_eq!(first.tab_id.as_deref(), Some("w1:t1"));
    assert_eq!(first.agent_status.as_deref(), Some("working"));
    assert_eq!(first.agent.as_deref(), Some("claude"));
    assert_eq!(first.pane_label.as_deref(), Some("backend"));
    assert_eq!(first.cwd.as_deref(), Some("/srv/kiln"));
    assert!(first.focused);
    assert_eq!(first.seen, Some(false));
    assert_eq!(
        first.terminal_title_stripped.as_deref(),
        Some("cargo test --offline")
    );
    assert_eq!(first.title, "cargo test --offline");
    assert_eq!(first.command, "claude");
    assert_eq!(first.scroll_offset_from_bottom, Some(18));
    assert_eq!(first.scroll_max_offset, Some(300));
    assert_eq!(first.viewport_rows, Some(42));
    assert!(first.matches("w1:t1"));
    assert!(first.matches("CLAUDE"));
    assert!(first.matches("WORKING"));
    assert!(first.matches("backend"));
    assert!(first.matches("/srv/kiln"));
    assert!(first.matches("cargo test"));
    assert!(!first.matches("nonexistent"));
}

#[test]
fn parses_legacy_and_malformed_herdr_window_fields_safely() {
    let panes = crate::radar::parse_windows_json("aspen3", RICH_WINDOWS_JSON);

    let second = panes.get(1).unwrap_or_else(|| unreachable!());
    assert_eq!(second.pane_label.as_deref(), Some("legacy-label-key"));
    assert_eq!(second.cwd.as_deref(), Some("/srv/herdr"));
    assert_eq!(second.title, "legacy-label-key");
    assert_eq!(second.command, "omp");
    assert!(!second.focused);
    assert_eq!(second.seen, None);

    let third = panes.get(2).unwrap_or_else(|| unreachable!());
    assert_eq!(third.pane_id, "w3:p3");
    assert_eq!(third.workspace_id, None);
    assert_eq!(third.tab_id, None);
    assert_eq!(third.agent_status, None);
    assert_eq!(third.agent, None);
    assert_eq!(third.pane_label, None);
    assert_eq!(third.cwd, None);
    assert!(!third.focused);
    assert_eq!(third.seen, None);
    assert_eq!(third.terminal_title_stripped, None);
    assert_eq!(third.scroll_offset_from_bottom, None);
    assert_eq!(third.scroll_max_offset, None);
    assert_eq!(third.viewport_rows, None);
}

#[test]
fn herdr_state_indicators_match_contract() {
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("blocked"), Some(true)),
        ("●", "blocked")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("WORKING"), None),
        ("●", "working")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("done"), Some(true)),
        ("●", "done")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("idle"), Some(false)),
        ("●", "done")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("idle"), Some(true)),
        ("○", "idle")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("idle"), None),
        ("○", "idle")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("unknown"), Some(false)),
        ("·", "idle")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(None, None),
        ("·", "idle")
    );
    assert_eq!(
        crate::radar::herdr_state_dot_and_label(Some("unexpected"), None),
        ("·", "idle")
    );
}

#[test]
fn herdr_attention_ordering_matches_contract() {
    let mut rows = [
        crate::radar::PaneSnapshot {
            pane_id: "shell".into(),
            agent_status: Some("unknown".into()),
            ..crate::radar::PaneSnapshot::default()
        },
        crate::radar::PaneSnapshot {
            pane_id: "idle-seen".into(),
            agent_status: Some("idle".into()),
            seen: Some(true),
            ..crate::radar::PaneSnapshot::default()
        },
        crate::radar::PaneSnapshot {
            pane_id: "done-unseen".into(),
            agent_status: Some("idle".into()),
            seen: Some(false),
            ..crate::radar::PaneSnapshot::default()
        },
        crate::radar::PaneSnapshot {
            pane_id: "done-explicit".into(),
            agent_status: Some("done".into()),
            ..crate::radar::PaneSnapshot::default()
        },
        crate::radar::PaneSnapshot {
            pane_id: "working".into(),
            agent_status: Some("working".into()),
            ..crate::radar::PaneSnapshot::default()
        },
        crate::radar::PaneSnapshot {
            pane_id: "blocked".into(),
            agent_status: Some("blocked".into()),
            ..crate::radar::PaneSnapshot::default()
        },
    ];
    rows.sort_by_key(crate::radar::PaneSnapshot::herdr_attention_rank);
    let ordered: alloc::vec::Vec<&str> = rows.iter().map(|r| r.pane_id.as_str()).collect();
    assert_eq!(
        ordered,
        alloc::vec![
            "blocked",
            "working",
            "done-unseen",
            "done-explicit",
            "idle-seen",
            "shell"
        ]
    );
    assert_eq!(
        rows.first()
            .map(crate::radar::PaneSnapshot::herdr_state_dot_and_label),
        Some(("●", "blocked"))
    );
    assert_eq!(
        rows.last()
            .map(crate::radar::PaneSnapshot::herdr_state_dot_and_label),
        Some(("·", "idle"))
    );
}
