//! Negative watch batch tests: 410 resync, RV regression, atomic rollback, and malformed JSON.

fn snapshot_with_claim() -> kiln_ui_core::fleet_snapshot::CockpitSnapshot {
    let mut snap = super::apply::base_snapshot();
    snap.head_rv = 50;
    snap.claims
        .push(kiln_ui_core::fleet_snapshot::ClaimSnapshot {
            identity: "clm-1".to_owned(),
            scope: "onixresearch/kiln".to_owned(),
            holder: "omp@aspen3".to_owned(),
            fence: 5,
            purpose: "keep intact".to_owned(),
            expires_ms: None,
            state: None,
        });
    snap
}

#[test]
fn gone_and_regression_fail_closed_without_mutation() {
    let mut snap = snapshot_with_claim();
    let mut drift_map = std::collections::BTreeMap::new();

    let gone_raw = r#"{"code":"resync_required","current_head_rv":200}"#;
    let Some(gone_batch) = crate::cockpit::sync::watch::decode_batch(gone_raw) else {
        assert!(crate::cockpit::sync::watch::decode_batch(gone_raw).is_some());
        return;
    };
    assert!(gone_batch.is_resync_required);
    assert!(matches!(
        crate::cockpit::sync::delta::apply_batch(&mut snap, &mut drift_map, 50, &gone_batch, 2_000),
        crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { .. }
    ));
    assert_eq!(snap.head_rv, 50);
    assert_eq!(snap.claims.len(), 1);

    let regressed = crate::cockpit::core::model::WatchPollBatch {
        head_rv: 12,
        bookmark_rv: 12,
        events: Vec::new(),
        is_resync_required: false,
    };
    assert!(matches!(
        crate::cockpit::sync::delta::apply_batch(&mut snap, &mut drift_map, 50, &regressed, 2_000),
        crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { .. }
    ));
    assert_eq!(snap.head_rv, 50);
}

#[test]
fn atomic_rollback_non_monotonic_and_malformed_json_fail_closed() {
    let mut snap = snapshot_with_claim();
    let mut drift_map = std::collections::BTreeMap::new();

    let partial_batch = crate::cockpit::core::model::WatchPollBatch {
        head_rv: 52,
        bookmark_rv: 52,
        events: vec![
            crate::cockpit::core::model::WatchEventFrame {
                rv: 51,
                kind: "deleted".to_owned(),
                resource: "claim".to_owned(),
                key: "clm-1".to_owned(),
                payload_json: None,
            },
            crate::cockpit::core::model::WatchEventFrame {
                rv: 52,
                kind: "added".to_owned(),
                resource: "work".to_owned(),
                key: "wk-1".to_owned(),
                payload_json: None,
            },
        ],
        is_resync_required: false,
    };
    assert!(matches!(
        crate::cockpit::sync::delta::apply_batch(
            &mut snap,
            &mut drift_map,
            50,
            &partial_batch,
            2_000
        ),
        crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { .. }
    ));
    assert_eq!(snap.claims.len(), 1);
    assert_eq!(snap.head_rv, 50);

    let unordered = crate::cockpit::core::model::WatchPollBatch {
        head_rv: 55,
        bookmark_rv: 55,
        events: vec![crate::cockpit::core::model::WatchEventFrame {
            rv: 49,
            kind: "deleted".to_owned(),
            resource: "claim".to_owned(),
            key: "clm-1".to_owned(),
            payload_json: None,
        }],
        is_resync_required: false,
    };
    assert!(matches!(
        crate::cockpit::sync::delta::apply_batch(&mut snap, &mut drift_map, 50, &unordered, 2_000),
        crate::cockpit::core::model::DeltaApplyOutcome::FullResyncRequired { .. }
    ));
    assert_eq!(snap.claims.len(), 1);
    assert!(crate::cockpit::sync::watch::decode_batch("not-json").is_none());
    assert!(
        crate::cockpit::sync::watch::decode_batch(
            r#"{"head_rv":5,"events":[{"rv":5,"kind":"added","resource":"claim","key":"x","payload_json":123}]}"#
        )
        .is_none()
    );
}
