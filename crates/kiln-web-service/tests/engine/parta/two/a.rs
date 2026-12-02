use std::os::unix::fs::PermissionsExt as _;

fn assert_timed_out_dispatch() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        timeout: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "timeout")?)?;
    assert_eq!(crate::support::client::field(&run, "outcome")?, "Unknown");
    assert_eq!(
        crate::support::client::field(&run, "error_code")?,
        "provider_timed_out"
    );
    assert_eq!(
        crate::support::client::start(&mut engine, "new-after-timeout")?.status,
        202
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

// r[verify kiln.web.lifecycle.scenario.replay]
#[test]
fn timed_out_dispatch_remains_unknown_and_control_disconnect_never_replays_mutation()
-> crate::support::TestResult {
    assert_timed_out_dispatch()?;
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend {
        control_disconnect: true,
        ..crate::support::stub::Backend::new()
    }));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run = crate::support::client::value(&crate::support::client::start(&mut engine, "start")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let path = format!("/api/runs/{id}/control");
    let request = serde_json::json!({
        "request_id": "ambiguous-control",
        "attempt_id": crate::support::client::field(&run, "attempt_id")?,
        "expected_revision": crate::support::client::field(&run, "revision")?,
        "expected_sequence": crate::support::client::field(&run, "sequence")?,
        "execution": crate::support::client::field(&run, "execution")?,
        "action": "cancel",
    });
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        &path,
        request.clone(),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 503);
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            request.clone(),
            kiln_web_service::engine::Role::Operator,
        )?
        .body,
        response.body
    );
    crate::support::env::poll(&mut engine)?;
    let updated = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        &format!("/api/runs/{id}"),
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        crate::support::client::field(&updated, "outcome")?,
        "Cancelled"
    );
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            request,
            kiln_web_service::engine::Role::Operator,
        )?
        .body,
        response.body
    );
    assert_eq!(backend.lock().controls, 1);
    Ok(())
}

// r[verify kiln.web.feeds.bounds]
#[test]
fn feed_token_writer_creates_private_hex_and_refuses_overwrite() -> crate::support::TestResult {
    let root = tempfile::tempdir().map_err(crate::support::err)?;
    let path = root.path().join("feed.token");
    kiln_web_service::profile::write_feed_token(&path).map_err(crate::support::err)?;
    let token = std::fs::read_to_string(&path).map_err(crate::support::err)?;
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let mode = std::fs::metadata(&path)
        .map_err(crate::support::err)?
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(kiln_web_service::profile::write_feed_token(&path).is_err());
    assert!(kiln_web_service::profile::write_feed_token(std::path::Path::new("relative")).is_err());
    Ok(())
}

#[test]
fn feeds_refresh_cadence_rejects_fast_intervals_and_accepts_manual_refresh()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let mut value = serde_json::to_value(&profile).map_err(crate::support::err)?;
    crate::support::client::set(
        &mut value,
        "feeds",
        serde_json::json!({
            "token_file": "/tmp/kiln-feed.token",
            "max_subscriptions": 4,
            "max_entries_per_feed": 10,
            "max_feed_bytes": kiln_web_service::feeds::ABSOLUTE_MAX_FEED_BYTES,
            "max_redirects": 1,
            "timeout_seconds": 5,
        }),
    )?;
    let feeds = value
        .pointer_mut("/feeds")
        .ok_or_else(|| "fixture feeds missing".to_owned())?;
    crate::support::client::set(feeds, "refresh_interval_ms", serde_json::json!(1_000))?;
    let too_fast: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(value.clone()).map_err(crate::support::err)?;
    assert!(too_fast.admit().is_err());
    let feeds = value
        .pointer_mut("/feeds")
        .ok_or_else(|| "fixture feeds missing".to_owned())?;
    crate::support::client::set(feeds, "refresh_interval_ms", serde_json::json!(0))?;
    let manual: kiln_web_service::profile::ServiceProfile =
        serde_json::from_value(value).map_err(crate::support::err)?;
    assert!(manual.admit().is_ok());
    Ok(())
}
