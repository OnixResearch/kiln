fn retained(
    profile: &kiln_web_service::profile::ServiceProfile,
    pointer: &str,
    replacement: serde_json::Value,
) -> crate::support::TestResult {
    let settings_pointer = pointer
        .strip_prefix("/automation/settings")
        .ok_or_else(|| format!("unexpected pointer {pointer}"))?;
    let connection = rusqlite::Connection::open(profile.state_directory.join("service.sqlite"))
        .map_err(crate::support::err)?;
    let raw: String = connection
        .query_row(
            "SELECT automation_settings_json FROM service_meta WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(crate::support::err)?;
    let mut settings: serde_json::Value =
        serde_json::from_str(&raw).map_err(crate::support::err)?;
    let slot = settings
        .pointer_mut(settings_pointer)
        .ok_or_else(|| "retained field missing".to_owned())?;
    *slot = replacement;
    let encoded = serde_json::to_string(&settings).map_err(crate::support::err)?;
    let updated = connection
        .execute(
            "UPDATE service_meta SET automation_settings_json=?1 WHERE id=1",
            [encoded],
        )
        .map_err(crate::support::err)?;
    assert_eq!(updated, 1);
    Ok(())
}

fn now_ms() -> u64 {
    kiln_web_service::host::wall_ms()
}

fn assert_missed_window_restart(
    profile: &kiln_web_service::profile::ServiceProfile,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    automation: &kiln_web_service::automation::AutomationProfile,
) -> crate::support::TestResult {
    // The service was down across an occurrence: restart must not run it.
    retained(
        profile,
        "/automation/settings/schedule:nightly/next_due_ms",
        serde_json::json!(now_ms().saturating_sub(3_600_000)),
    )?;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    assert!(engine.tick_automation()?.is_empty());
    assert_eq!(backend.lock().dispatches, 0);
    let after_resp = crate::support::client::get(
        &mut engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    let after = crate::support::client::value(&after_resp)?;
    assert_eq!(
        after.pointer("/schedules/0/last_status"),
        Some(&serde_json::json!("missed"))
    );
    let next_due = after
        .pointer("/schedules/0/next_due_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "next due missing".to_owned())?;
    assert!(next_due > now_ms());
    assert!(super::helpers::sources(&mut engine)?.is_empty());
    Ok(())
}

// r[verify kiln.schedules.no_catch_up.scenario.restart]
// r[verify kiln.schedules.replay]
#[test]
fn cron_restart_in_missed_window_never_catches_up_and_fire_binds_exact_revision()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let schedules = serde_json::json!([{
        "id": "nightly",
        "project_id": "fixture",
        "reference": "refs/heads/main",
        "enabled": true,
        "cron": {"expression": "0 2 * * *", "timezone": "America/New_York"},
        "min_interval_ms": 300_000,
        "max_interval_ms": 31_536_000_000_u64,
        "next_due_ms": null
    }]);
    let automation = super::helpers::policy(root.path(), serde_json::json!([]), schedules)?;
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let configured_resp = crate::support::client::get(
        &mut engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?;
    let configured = crate::support::client::value(&configured_resp)?;
    let due = configured
        .pointer("/schedules/0/next_due_ms")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "due missing".to_owned())?;
    assert!(due > now_ms());
    drop(engine);
    assert_missed_window_restart(&profile, &backend, &automation)?;
    // A just-due occurrence fires once with the exact reference revision.
    retained(
        &profile,
        "/automation/settings/schedule:nightly/next_due_ms",
        serde_json::json!(now_ms().saturating_sub(1_000)),
    )?;
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    assert!(engine.tick_automation()?.is_empty());
    assert!(engine.tick_automation()?.is_empty());
    assert_eq!(backend.lock().dispatches, 1);
    let fired = super::helpers::sources(&mut engine)?;
    assert_eq!(fired.len(), 1);
    assert_eq!(
        fired.first().and_then(|item| item.get("source_revision")),
        Some(&serde_json::json!(revision))
    );
    Ok(())
}
