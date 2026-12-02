//! Positive incremental watch batch and bookmark cursor unit tests.

pub(super) fn base_snapshot() -> kiln_ui_core::fleet_snapshot::CockpitSnapshot {
    let mut host = super::super::fixture::machine("aspen3", "available");
    host.drift_state = Some("in_sync".to_owned());
    let mut snap = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    snap.machines = vec![host];
    snap.head_rv = 10;
    snap.observed_at_ms = 1_000;
    snap
}

#[test]
fn bookmark_only_batch_advances_cursor() {
    let mut snap = base_snapshot();
    let mut drift_map = std::collections::BTreeMap::new();
    let bm_raw = r#"{
        "head_rv": 14,
        "since_rv": 10,
        "events": [
            { "rv": 14, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
        ],
        "bookmark": { "rv": 14, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
    }"#;
    let Some(bm_batch) = crate::cockpit::sync::watch::decode_batch(bm_raw) else {
        assert!(crate::cockpit::sync::watch::decode_batch(bm_raw).is_some());
        return;
    };
    assert_eq!(bm_batch.bookmark_rv, 14);
    assert_eq!(
        crate::cockpit::sync::delta::apply_batch(&mut snap, &mut drift_map, 10, &bm_batch, 2_000),
        crate::cockpit::core::model::DeltaApplyOutcome::Applied {
            cursor_rv: 14,
            deltas_applied: 0,
            was_bookmark_updated: true,
        }
    );
    assert_eq!(snap.head_rv, 14);
    assert_eq!(snap.observed_at_ms, 2_000);
}

fn multi_resource_batch_json() -> String {
    serde_json::json!({
        "head_rv": 18,
        "events": [
            { "rv": 15, "kind": "added", "resource": "claim", "key": "clm-1", "payload_json": serde_json::json!({
                "identity": "clm-1",
                "scope": { "target": { "repository": "onixresearch/kiln" } },
                "holder": { "tool": "antigravity", "host": "aspen3" },
                "fence": 77,
                "purpose": "verify watch"
            }).to_string() },
            { "rv": 16, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": serde_json::json!({
                "Paused": { "reason": "kernel deploy", "since_ms": 1, "drain_deadline_ms": 2 }
            }).to_string() },
            { "rv": 17, "kind": "modified", "resource": "machine_drift", "key": "aspen3", "payload_json": serde_json::json!({
                "machine": "aspen3",
                "status": { "conditions": [{ "kind": "ready", "status": "false", "reason": "rebooting" }] },
                "drift": { "state": "degraded", "reason": "rebooting" }
            }).to_string() },
            { "rv": 18, "kind": "added", "resource": "finalizer", "key": "att-9", "payload_json": serde_json::json!({
                "phase": { "phase": "finalizer_stuck", "stuck_key": "worktree_pruned", "last_error": "permission denied" },
                "pending": ["worktree_pruned"]
            }).to_string() }
        ],
        "bookmark": { "rv": 19, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
    })
    .to_string()
}

#[test]
fn multi_resource_batch_updates_claims_drift_pause_and_finalizers() {
    let mut snap = base_snapshot();
    snap.head_rv = 14;
    let mut drift_map = std::collections::BTreeMap::new();
    let batch_json = multi_resource_batch_json();
    let Some(batch) = crate::cockpit::sync::watch::decode_batch(&batch_json) else {
        assert!(crate::cockpit::sync::watch::decode_batch(&batch_json).is_some());
        return;
    };
    assert_eq!(
        crate::cockpit::sync::delta::apply_batch(&mut snap, &mut drift_map, 14, &batch, 3_000),
        crate::cockpit::core::model::DeltaApplyOutcome::Applied {
            cursor_rv: 19,
            deltas_applied: 4,
            was_bookmark_updated: true,
        }
    );
    assert_eq!(snap.head_rv, 19);
    assert_eq!(snap.claims.len(), 1);
    assert_eq!(
        snap.claims.first().map(|claim| claim.scope.as_str()),
        Some("onixresearch/kiln")
    );
    assert_eq!(
        snap.machines
            .first()
            .and_then(|host| host.pause_reason.as_deref()),
        Some("kernel deploy")
    );
    assert_eq!(
        snap.machines
            .first()
            .and_then(|host| host.drift_state.as_deref()),
        Some("degraded")
    );
    assert_eq!(
        drift_map
            .get("aspen3")
            .map(crate::cockpit::parse::drift::format_compact)
            .as_deref(),
        Some("ready=F")
    );
    assert_eq!(snap.finalizers.len(), 1);
    assert_eq!(
        snap.finalizers
            .first()
            .and_then(|fin| fin.stuck_key.as_deref()),
        Some("worktree_pruned")
    );
}

#[test]
fn claim_deletion_resume_and_taints_update_incrementally() {
    let mut snap = base_snapshot();
    if let Some(host) = snap.machines.first_mut() {
        host.pause_reason = Some("kernel deploy".to_owned());
    }
    snap.claims
        .push(kiln_ui_core::fleet_snapshot::ClaimSnapshot {
            identity: "clm-1".to_owned(),
            scope: "onixresearch/kiln".to_owned(),
            holder: "antigravity@aspen3".to_owned(),
            fence: 77,
            purpose: "verify".to_owned(),
            expires_ms: None,
            state: Some("open".to_owned()),
        });
    snap.head_rv = 19;
    let mut drift_map = std::collections::BTreeMap::new();

    let cleanup_json = serde_json::json!({
        "head_rv": 22,
        "events": [
            { "rv": 20, "kind": "deleted", "resource": "claim", "key": "clm-1" },
            { "rv": 21, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": "\"Active\"" },
            { "rv": 22, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": "[{\"key\":\"gpu\"}]" }
        ],
        "bookmark": { "rv": 22, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
    })
    .to_string();
    let Some(cleanup_batch) = crate::cockpit::sync::watch::decode_batch(&cleanup_json) else {
        assert!(crate::cockpit::sync::watch::decode_batch(&cleanup_json).is_some());
        return;
    };
    assert_eq!(
        crate::cockpit::sync::delta::apply_batch(
            &mut snap,
            &mut drift_map,
            19,
            &cleanup_batch,
            4_000
        ),
        crate::cockpit::core::model::DeltaApplyOutcome::Applied {
            cursor_rv: 22,
            deltas_applied: 3,
            was_bookmark_updated: true,
        }
    );
    assert!(snap.claims.is_empty());
    assert_eq!(
        snap.machines
            .first()
            .and_then(|host| host.pause_reason.as_deref()),
        None
    );
    assert_eq!(snap.machines.first().map(|host| host.taint_count), Some(1));
}
