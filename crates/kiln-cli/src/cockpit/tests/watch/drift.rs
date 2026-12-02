//! Machine drift and condition parsing/formatting unit tests.

#[test]
fn machine_conditions_parse_and_format_positive() {
    let snapshot_raw = r#"{
        "drift": {
            "aspen3": {
                "machine": "aspen3",
                "status": {
                    "conditions": [
                        { "kind": "ready", "status": "true", "reason": "ok" },
                        { "kind": "synced", "status": "false", "reason": "rev mismatch" }
                    ]
                },
                "drift": {
                    "state": "drifted",
                    "expected_rev": "abcdef1234567890",
                    "observed_rev": "1122334455667788",
                    "expected_generation": 4,
                    "observed_generation": 3
                }
            },
            "aspen1": {
                "machine": "aspen1",
                "status": {
                    "conditions": [
                        { "kind": "degraded", "status": "true", "reason": "smoke\nfailed" }
                    ]
                },
                "drift": {
                    "state": "degraded",
                    "reason": "smoke check failed"
                }
            },
            "empty": {}
        }
    }"#;
    let summaries = crate::cockpit::parse::drift::summaries(snapshot_raw);
    assert_eq!(summaries.len(), 2);
    let Some(aspen3) = summaries.get("aspen3") else {
        assert!(summaries.contains_key("aspen3"));
        return;
    };
    assert_eq!(aspen3.drift_state.as_deref(), Some("drifted"));
    assert_eq!(
        crate::cockpit::parse::drift::format_compact(aspen3),
        "ready=T synced=F"
    );
    let aspen3_summary = crate::cockpit::parse::drift::format_summary(aspen3);
    assert!(
        aspen3_summary.contains("ready=true, synced=false(rev mismatch)"),
        "{aspen3_summary}"
    );
    assert!(
        aspen3_summary.contains("rev 11223344->abcdef12 gen 3/4"),
        "{aspen3_summary}"
    );
    let Some(aspen1) = summaries.get("aspen1") else {
        assert!(summaries.contains_key("aspen1"));
        return;
    };
    let aspen1_summary = crate::cockpit::parse::drift::format_summary(aspen1);
    assert!(
        aspen1_summary.contains("degraded=true(smokefailed)"),
        "{aspen1_summary}"
    );
    assert!(
        aspen1_summary.contains("smoke check failed"),
        "{aspen1_summary}"
    );
}

#[test]
fn machine_endpoint_shape_and_negative_inputs() {
    let mut host = super::super::fixture::machine("aspen3", "available");
    host.drift_state = Some("drifted".to_owned());
    let mut snap = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    snap.machines = vec![host];
    snap.head_rv = 10;

    let summaries = crate::cockpit::parse::drift::summaries(
        r#"{"drift":{"aspen3":{"status":{"conditions":[{"kind":"ready","status":"true","reason":"ok"},{"kind":"synced","status":"false","reason":"rev mismatch"}]},"drift":{"state":"drifted"}}}}"#,
    );
    let plain = crate::cockpit::render::plain::format_snapshot_with_drift(
        "http://127.0.0.1:8095",
        &snap,
        &summaries,
    );
    assert!(plain.contains("[DRIFTED]"), "{plain}");
    assert!(
        plain.contains("drift: cond: ready=true, synced=false(rev mismatch)"),
        "{plain}"
    );

    let endpoint_raw = r#"{
        "observed_ms": 1000,
        "machines": {
            "desktop": {
                "drift": { "state": "in_sync", "rev": "deadbeef9999", "generation": 7 }
            }
        }
    }"#;
    let desktop_map = crate::cockpit::parse::drift::summaries(endpoint_raw);
    let Some(desktop) = desktop_map.get("desktop") else {
        assert!(desktop_map.contains_key("desktop"));
        return;
    };
    assert_eq!(desktop.drift_state.as_deref(), Some("in_sync"));
    assert_eq!(desktop.detail.as_deref(), Some("rev deadbeef gen 7"));

    assert!(crate::cockpit::parse::drift::summaries("not json").is_empty());
    assert!(crate::cockpit::parse::drift::summaries(r#"{"drift": "bad"}"#).is_empty());
    assert!(crate::cockpit::parse::drift::machine_entry(&serde_json::json!("bad")).is_none());
}
