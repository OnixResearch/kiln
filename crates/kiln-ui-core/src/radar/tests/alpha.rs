//! Unified snapshot, drift, watch batch, and rich/legacy work parser tests.

use alloc::string::ToString;

const RICH_WORK_JSON: &str = r#"{
    "ready_unclaimed": 1,
    "total_ranked": 120,
    "total_blocked": 2,
    "truncated": true,
    "ranked": [
        {
            "repository": "onixresearch/kiln",
            "title": "greet-by-name",
            "priority": 10,
            "interactive": true,
            "exhausted": true,
            "attempt_count": 2,
            "dispatch_target": "fleet",
            "deferral_reason": "attempt budget exhausted",
            "permitted_paths": ["src/main.rs", "tests/"],
            "sources": [{ "kind": "cairn_task", "native_id": "greet-by-name" }]
        },
        {
            "repository": "onixresearch/lattice",
            "title": "background-sweep",
            "priority": 30,
            "interactive": false,
            "exhausted": false,
            "attempt_count": 0,
            "dispatch_target": "lattice",
            "deferral_reason": "work does not permit interactive_agent; left for Lattice",
            "permitted_paths": ["docs/"],
            "source_kind": "github_issue"
        }
    ],
    "blocked": []
}"#;

#[test]
fn parses_unified_snapshot_drift_pause_finalizers_and_watch_batches() {
    let unified = r#"{
        "head_rv": 17,
        "machines": {
            "machines": [{
                "machine": "aspen3",
                "health": "available",
                "draining": true,
                "pause": { "Paused": { "reason": "deploy", "since_ms": 1, "drain_deadline_ms": 2 } },
                "taints": [{ "key": "gpu", "value": "rocm", "effect": "NoSchedule" }]
            }]
        },
        "drift": {
            "aspen3": { "drift": { "state": "drifted" } }
        },
        "claims": { "claims": [] },
        "work": { "ranked": [], "blocked": [] },
        "finalizers": {
            "attempt-1": {
                "phase": { "phase": "finalizer_stuck", "stuck_key": "worktree_pruned", "last_error": "dirty tree" },
                "pending": ["worktree_pruned"]
            }
        }
    }"#;
    let snap = crate::radar::parse_unified_snapshot_json(unified, 555)
        .unwrap_or_else(|| unreachable!("unified snapshot should parse"));
    assert_eq!(snap.head_rv, 17);
    assert_eq!(snap.machines.len(), 1);
    let m = snap.machines.first().unwrap_or_else(|| unreachable!());
    assert_eq!(m.drift_state.as_deref(), Some("drifted"));
    assert_eq!(m.pause_reason.as_deref(), Some("deploy"));
    assert_eq!(m.taint_count, 1);
    assert!(m.matches("DRIFT"));
    assert_eq!(snap.finalizers.len(), 1);
    let fin = snap.finalizers.first().unwrap_or_else(|| unreachable!());
    assert_eq!(fin.phase, "finalizer_stuck");
    assert_eq!(fin.stuck_key.as_deref(), Some("worktree_pruned"));

    let watch_ok = r#"{"head_rv":18,"events":[{"rv":18,"kind":"modified","resource":"machine_drift","key":"aspen3"}]}"#;
    let batch = crate::radar::parse_watch_json(watch_ok).unwrap_or_else(|| unreachable!());
    assert!(!batch.resync_required);
    assert_eq!(batch.head_rv, 18);
    assert_eq!(batch.events.len(), 1);

    let watch_410 = r#"{"code":"resync_required","current_head_rv":99}"#;
    let stale = crate::radar::parse_watch_json(watch_410).unwrap_or_else(|| unreachable!());
    assert!(stale.resync_required);
    assert_eq!(stale.head_rv, 99);
}

#[test]
fn parses_rich_work_and_linear_intake_payloads() {
    let parsed = crate::radar::parse_work_json(RICH_WORK_JSON);
    assert_eq!(parsed.len(), 2);
    let first = parsed.first().unwrap_or_else(|| unreachable!());
    assert!(first.exhausted);
    assert_eq!(first.attempt_count, 2);
    assert_eq!(first.dispatch_target, "fleet");
    assert_eq!(
        first.deferral_reason.as_deref(),
        Some("attempt budget exhausted")
    );
    assert_eq!(
        first.permitted_paths,
        alloc::vec!["src/main.rs".to_string(), "tests/".to_string()]
    );
    assert_eq!(first.source_kind, "cairn_task");
    assert!(first.matches("exhausted"));
    assert!(first.matches("fleet"));
    assert!(first.matches("cairn_task"));

    let second = parsed.get(1).unwrap_or_else(|| unreachable!());
    assert!(!second.exhausted);
    assert_eq!(second.dispatch_target, "lattice");
    assert_eq!(second.source_kind, "github_issue");
    assert!(second.matches("lattice"));

    let linear_work = r#"{
        "ready_unclaimed": 1,
        "total_ranked": 1,
        "ranked": [{
            "repository": "onixresearch/kiln",
            "title": "ENG-123: Linear intake",
            "priority": 100,
            "interactive": true,
            "sources": [{ "kind": "linear_issue", "native_id": "ENG-123" }]
        }],
        "blocked": []
    }"#;
    let linear_parsed = crate::radar::parse_work_json(linear_work);
    assert_eq!(linear_parsed.len(), 1);
    let linear_item = linear_parsed.first().unwrap_or_else(|| unreachable!());
    assert_eq!(linear_item.source_kind, "linear_issue");
    assert!(linear_item.matches("linear_issue"));
    assert_eq!(
        crate::radar::parse_work_summary_json(RICH_WORK_JSON),
        (1, 120, true)
    );
}

#[test]
fn unified_and_legacy_work_snapshots_propagate_counters_and_handle_bad_types() {
    let unified_rich = alloc::format!(
        r#"{{
            "head_rv": 42,
            "machines": {{ "machines": [] }},
            "claims": {{ "claims": [] }},
            "work": {RICH_WORK_JSON}
        }}"#
    );
    let snap = crate::radar::parse_unified_snapshot_json(&unified_rich, 999)
        .unwrap_or_else(|| unreachable!("rich unified snapshot should parse"));
    assert_eq!(snap.work_ready_unclaimed, 1);
    assert_eq!(snap.work_total_ranked, 120);
    assert!(snap.work_truncated);
    assert_eq!(snap.work.len(), 2);

    let unified_legacy = r#"{
        "head_rv": 5,
        "machines": { "machines": [] },
        "claims": { "claims": [] },
        "work": {
            "ready_unclaimed": 1,
            "ranked": [{ "repository": "kiln", "title": "old-item", "priority": 5, "interactive": true }],
            "blocked": []
        }
    }"#;
    let legacy_snap = crate::radar::parse_unified_snapshot_json(unified_legacy, 100)
        .unwrap_or_else(|| unreachable!("legacy unified snapshot should parse"));
    assert_eq!(legacy_snap.work_ready_unclaimed, 1);
    assert_eq!(legacy_snap.work_total_ranked, 1);
    assert!(!legacy_snap.work_truncated);
    let legacy_item = legacy_snap.work.first().unwrap_or_else(|| unreachable!());
    assert!(!legacy_item.exhausted);
    assert_eq!(legacy_item.attempt_count, 0);
    assert_eq!(legacy_item.dispatch_target, "");
    assert_eq!(legacy_item.deferral_reason, None);
    assert!(legacy_item.permitted_paths.is_empty());
    assert_eq!(legacy_item.source_kind, "");
}

#[test]
fn malformed_work_field_types_fall_back_safely() {
    let malformed_fields = r#"{
        "ready_unclaimed": "not-a-number",
        "total_ranked": -10,
        "truncated": "yes",
        "ranked": [
            {
                "repository": "kiln",
                "title": "bad-types",
                "priority": 1,
                "interactive": "true",
                "exhausted": 123,
                "attempt_count": -5,
                "dispatch_target": 99,
                "deferral_reason": false,
                "permitted_paths": ["ok", 42, null],
                "sources": "wrong"
            }
        ]
    }"#;
    assert_eq!(
        crate::radar::parse_work_summary_json(malformed_fields),
        (0, 1, false)
    );
    let bad_parsed = crate::radar::parse_work_json(malformed_fields);
    assert_eq!(bad_parsed.len(), 1);
    let item = bad_parsed.first().unwrap_or_else(|| unreachable!());
    assert!(!item.interactive);
    assert!(!item.exhausted);
    assert_eq!(item.attempt_count, 0);
    assert_eq!(item.dispatch_target, "");
    assert_eq!(item.deferral_reason, None);
    assert_eq!(item.permitted_paths, alloc::vec!["ok".to_string()]);
    assert_eq!(item.source_kind, "");
}
