#[test]
fn user_hc_connections_validates_positive_profile() -> Result<(), String> {
    let base_bytes = serde_json::to_vec(&super::document()).map_err(|error| error.to_string())?;
    let base_report = super::super::validate_config_bundle(&base_bytes, None, None, true)?;
    assert_eq!(base_report.user_hc_connections, 0);

    let mut cfg = super::document();
    super::set(
        &mut cfg,
        "/user_hc_connections",
        serde_json::json!({
            "alice-local": {
                "owner": "alice@onix.dev",
                "label": "Alice Local HC",
                "executable": "/run/current-system/sw/bin/hc",
                "socket_path": "/run/user/1001/herdr-core/daemon.sock",
                "herdr_machine": "alice-workstation",
                "machine": "britton-desktop",
                "environment": { "CUSTOM_TAG": "alice" }
            }
        }),
    );
    let parsed = super::parse(&cfg)?;
    assert_eq!(parsed.user_hc_connections.len(), 1);
    let bytes = serde_json::to_vec(&cfg).map_err(|error| error.to_string())?;
    let report = super::super::validate_config_bundle(&bytes, None, None, true)?;
    assert_eq!(report.user_hc_connections, 1);
    Ok(())
}

#[test]
fn user_hc_connections_rejects_reserved_duplicates_and_bad_fields() {
    for bad_map in [
        serde_json::json!({ "all": { "owner": "alice@onix.dev", "label": "Reserved", "executable": "/usr/bin/hc" } }),
        serde_json::json!({ "ALL": { "owner": "alice@onix.dev", "label": "Reserved Upper", "executable": "/usr/bin/hc" } }),
        serde_json::json!({
            "Alice": { "owner": "alice@onix.dev", "label": "Dup 1", "executable": "/usr/bin/hc" },
            "alice": { "owner": "alice@onix.dev", "label": "Dup 2", "executable": "/usr/bin/hc" }
        }),
        serde_json::json!({ "../bad": { "owner": "alice@onix.dev", "label": "Bad Id", "executable": "/usr/bin/hc" } }),
        serde_json::json!({ "alice-local": { "owner": "bad owner!", "label": "Bad Owner", "executable": "/usr/bin/hc" } }),
        serde_json::json!({ "alice-local": { "owner": "alice@onix.dev", "label": "   ", "executable": "/usr/bin/hc" } }),
        serde_json::json!({ "alice-local": { "owner": "alice@onix.dev", "label": "Relative Exec", "executable": "relative/hc" } }),
        serde_json::json!({ "alice-local": { "owner": "alice@onix.dev", "label": "Traversal Socket", "executable": "/usr/bin/hc", "socket_path": "/run/../etc/passwd" } }),
        serde_json::json!({ "alice-local": { "owner": "alice@onix.dev", "label": "Bad Env Key", "executable": "/usr/bin/hc", "environment": { "1BAD": "val" } } }),
        serde_json::json!({ "alice-local": { "owner": "alice@onix.dev", "label": "Bad Alias", "executable": "/usr/bin/hc", "herdr_machine": "../escape" } }),
    ] {
        let mut bad_cfg = super::document();
        super::set(&mut bad_cfg, "/user_hc_connections", bad_map.clone());
        assert!(
            super::parse(&bad_cfg).is_err(),
            "expected reject for user_hc_connections={bad_map}"
        );
    }
}

#[test]
fn merge_train_hooks_validates_positive_hooks() -> Result<(), String> {
    let base_bytes = serde_json::to_vec(&super::document()).map_err(|error| error.to_string())?;
    let base_report = super::super::validate_config_bundle(&base_bytes, None, None, true)?;
    assert_eq!(base_report.merge_train_hooks, 0);

    let mut cfg = super::document();
    super::set(
        &mut cfg,
        "/merge_train_hooks",
        serde_json::json!([
            {
                "id": "notify.conflicts_v1",
                "events": ["paused", "culprit_ejected", "logic_conflict_kickback"],
                "executable": "/run/current-system/sw/bin/mt-notify",
                "args": ["--channel", "ops"]
            },
            {
                "id": "audit-all",
                "executable": "/run/current-system/sw/bin/mt-audit",
                "timeout_ms": 5_000,
                "enabled": false
            }
        ]),
    );
    let parsed = super::parse(&cfg)?;
    assert_eq!(parsed.merge_train_hooks.len(), 2);
    let first = parsed
        .merge_train_hooks
        .first()
        .ok_or_else(|| "expected first hook".to_owned())?;
    assert!(first.enabled);
    assert_eq!(
        first.timeout_ms,
        super::super::DEFAULT_MERGE_TRAIN_HOOK_TIMEOUT_MS
    );
    assert!(first.matches(kiln_review_core::merge_train::MergeTrainEventKind::Paused));
    assert!(!first.matches(kiln_review_core::merge_train::MergeTrainEventKind::Enqueued));
    let second = parsed
        .merge_train_hooks
        .get(1)
        .ok_or_else(|| "expected second hook".to_owned())?;
    assert!(!second.enabled);
    assert!(!second.matches(kiln_review_core::merge_train::MergeTrainEventKind::Paused));

    let bytes = serde_json::to_vec(&cfg).map_err(|error| error.to_string())?;
    let report = super::super::validate_config_bundle(&bytes, None, None, true)?;
    assert_eq!(report.merge_train_hooks, 2);
    Ok(())
}

#[test]
fn merge_train_hooks_rejects_invalid_and_oversized_entries() {
    let too_many_hooks: Vec<serde_json::Value> = (0..=super::super::MAX_MERGE_TRAIN_HOOKS)
        .map(
            |idx| serde_json::json!({ "id": format!("hook-{idx}"), "executable": "/usr/bin/true" }),
        )
        .collect();
    let too_many_args: Vec<String> = (0..=super::super::MAX_MERGE_TRAIN_HOOK_ARGS)
        .map(|idx| format!("--arg-{idx}"))
        .collect();
    let oversized_id = "a".repeat(super::super::MAX_MERGE_TRAIN_HOOK_ID_BYTES.saturating_add(1));

    for bad_hooks in [
        serde_json::json!([
            { "id": "dup", "executable": "/usr/bin/true" },
            { "id": "dup", "executable": "/usr/bin/false" }
        ]),
        serde_json::json!(too_many_hooks),
        serde_json::json!([{ "id": "", "executable": "/usr/bin/true" }]),
        serde_json::json!([{ "id": oversized_id, "executable": "/usr/bin/true" }]),
        serde_json::json!([{ "id": "bad id", "executable": "/usr/bin/true" }]),
        serde_json::json!([{ "id": "..", "executable": "/usr/bin/true" }]),
        serde_json::json!([{ "id": "slash/id", "executable": "/usr/bin/true" }]),
        serde_json::json!([{ "id": "rel", "executable": "bin/hook" }]),
        serde_json::json!([{ "id": "trav", "executable": "/usr/local/../bin/hook" }]),
        serde_json::json!([{ "id": "ctrl", "executable": "/usr/bin/hook\n" }]),
        serde_json::json!([{ "id": "zero", "executable": "/usr/bin/true", "timeout_ms": 0 }]),
        serde_json::json!([{ "id": "huge", "executable": "/usr/bin/true", "timeout_ms": super::super::MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS.saturating_add(1) }]),
        serde_json::json!([{ "id": "args", "executable": "/usr/bin/true", "args": too_many_args }]),
        serde_json::json!([{ "id": "nul", "executable": "/usr/bin/true", "args": ["ok\0bad"] }]),
        serde_json::json!([{ "id": "ev", "executable": "/usr/bin/true", "events": ["not_a_real_event"] }]),
        serde_json::json!([{ "id": "unk", "executable": "/usr/bin/true", "extra": 1 }]),
    ] {
        let mut bad_cfg = super::document();
        super::set(&mut bad_cfg, "/merge_train_hooks", bad_hooks.clone());
        assert!(
            super::parse(&bad_cfg).is_err(),
            "expected reject for merge_train_hooks={bad_hooks}"
        );
    }
}
