#[test]
fn ttl_requires_multiple_heartbeat_intervals() {
    let mut profile = super::HeartbeatProfile {
        worker_id: "local".into(),
        target_id: "a".repeat(64),
        interval_ms: 1000,
        ttl_ms: 3000,
        slots: 1,
    };
    assert!(profile.admit().is_ok());
    profile.ttl_ms = 2999;
    assert!(profile.admit().is_err());
}
