use super::*;

#[test]
fn save_elides_noop_writes_without_bumping_version() {
    let mut conn = match Connection::open_in_memory() {
        Ok(conn) => conn,
        Err(error) => unreachable!("in-memory sqlite failed: {error}"),
    };
    if let Err(error) = conn.execute_batch(
        "CREATE TABLE implementation_state (kind TEXT PRIMARY KEY, version INTEGER NOT NULL, bytes BLOB NOT NULL);",
    ) {
        unreachable!("schema setup failed: {error}");
    }
    let tx = match conn.transaction() {
        Ok(tx) => tx,
        Err(error) => unreachable!("tx failed: {error}"),
    };
    let initial = serde_json::json!({"schema": "test.v1", "items": [1, 2]});
    if let Err(error) = save(&tx, "fleet_state", 0, &initial) {
        unreachable!("initial save failed: {error}");
    }
    let (_, v1) = match load::<serde_json::Value>(&tx, "fleet_state") {
        Ok(loaded) => loaded,
        Err(error) => unreachable!("load v1 failed: {error}"),
    };
    assert_eq!(v1, 1);

    // Saving identical serialized state must not bump version.
    if let Err(error) = save(&tx, "fleet_state", v1, &initial) {
        unreachable!("noop save failed: {error}");
    }
    let (_, v2) = match load::<serde_json::Value>(&tx, "fleet_state") {
        Ok(loaded) => loaded,
        Err(error) => unreachable!("load v2 failed: {error}"),
    };
    assert_eq!(v2, 1);

    // Saving changed state must bump version.
    let changed = serde_json::json!({"schema": "test.v1", "items": [1, 2, 3]});
    if let Err(error) = save(&tx, "fleet_state", v2, &changed) {
        unreachable!("changed save failed: {error}");
    }
    let (_, v3) = match load::<serde_json::Value>(&tx, "fleet_state") {
        Ok(loaded) => loaded,
        Err(error) => unreachable!("load v3 failed: {error}"),
    };
    assert_eq!(v3, 2);
}
