fn mark_terminal(
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    profile: &kiln_web_service::profile::ServiceProfile,
    is_failed: bool,
) -> crate::support::TestResult {
    let mut state = backend.lock();
    state.is_terminal = true;
    state.sequence += 1;
    if is_failed {
        let node_id = profile
            .projects
            .first()
            .ok_or_else(|| "project missing".to_owned())?
            .workflow
            .nodes
            .first()
            .ok_or_else(|| "node missing".to_owned())?
            .id
            .clone();
        state.failed_nodes.insert(node_id);
    }
    Ok(())
}

fn verify_https_delivery(
    engine: &mut kiln_web_service::engine::Engine,
    delivered: &serde_json::Value,
    run_id: &str,
    response_status: Option<u16>,
    is_failed: bool,
) -> crate::support::TestResult<serde_json::Value> {
    assert_eq!(
        super::super::common::helpers::at(delivered, "/run_id"),
        serde_json::json!(run_id)
    );
    let expected_outcome = if is_failed {
        "domain_failure"
    } else {
        "success"
    };
    assert_eq!(
        super::super::common::helpers::at(delivered, "/outcome"),
        expected_outcome
    );
    let status = super::super::common::ops::get_automation(engine)?;
    let expected_delivery_status = match response_status {
        Some(202) => "delivered",
        Some(_) => "rejected",
        None => "ambiguous",
    };
    assert_eq!(
        super::super::common::helpers::at(&status, "/deliveries/0/status"),
        expected_delivery_status
    );
    assert_eq!(
        super::super::common::helpers::at(&status, "/deliveries/0/http_status"),
        serde_json::json!(response_status)
    );
    Ok(status)
}

fn run_https_delivery_case(
    response_status: Option<u16>,
    is_failed: bool,
) -> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let (port, receiver) = super::super::common::net::receiver(response_status)?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .notifications
        .push(super::super::common::net::notification(root.path(), port)?);
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let started = crate::support::client::start(&mut engine, "notified-run")?;
    assert_eq!(started.status, 201);
    let run_id =
        super::super::common::helpers::at(&crate::support::client::value(&started)?, "/id")
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "run id missing".to_owned())?;
    mark_terminal(&backend, &profile, is_failed)?;
    crate::support::env::poll(&mut engine)?;
    let delivered = super::super::common::net::join_receiver(receiver)?;
    let status =
        verify_https_delivery(&mut engine, &delivered, &run_id, response_status, is_failed)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    super::super::common::helpers::tick(&mut engine)?;
    let after = super::super::common::ops::get_automation(&mut engine)?;
    assert_eq!(
        super::super::common::helpers::at(&after, "/deliveries"),
        super::super::common::helpers::at(&status, "/deliveries")
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn real_https_acceptance_and_disconnect_are_durable_and_never_blindly_retried()
-> crate::support::TestResult {
    for (response_status, is_failed) in [
        (Some(202), false),
        (Some(202), true),
        (Some(400), true),
        (None, true),
    ] {
        run_https_delivery_case(response_status, is_failed)?;
    }
    Ok(())
}

#[test]
fn notification_authority_rejects_url_confusion_and_unadmitted_networks()
-> crate::support::TestResult {
    let (root, _, _) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    let receiver = serde_json::json!({
        "id": "completion",
        "project_id": "fixture",
        "enabled": false,
        "on_success": true,
        "on_failure": true,
        "host": "localhost",
        "port": 443,
        "path": "/completion",
        "addresses": ["127.0.0.1"],
        "bearer_secret_file": null,
        "ca_certificate_file": null,
        "allow_loopback": true,
        "allow_private": false,
        "timeout_ms": 1000,
        "max_request_bytes": 4096,
        "max_response_bytes": 4096,
        "max_resolver_candidates": 4
    });
    automation
        .notifications
        .push(serde_json::from_value(receiver.clone()).map_err(crate::support::err)?);
    automation.admit().map_err(crate::support::err)?;
    for (field, replacement) in [
        ("host", serde_json::json!("localhost@attacker.invalid")),
        ("path", serde_json::json!("//attacker.invalid")),
        ("host", serde_json::json!("0x7f000001")),
        ("allow_loopback", serde_json::json!(false)),
        ("addresses", serde_json::json!(["::ffff:127.0.0.1"])),
    ] {
        let mut invalid = receiver.clone();
        crate::support::client::set(&mut invalid, field, replacement)?;
        // Mapped loopback must not evade the loopback flag.
        if field == "addresses" {
            crate::support::client::set(&mut invalid, "allow_loopback", serde_json::json!(false))?;
        }
        *automation
            .notifications
            .first_mut()
            .ok_or_else(|| "notification missing".to_owned())? =
            serde_json::from_value(invalid).map_err(crate::support::err)?;
        assert!(automation.admit().is_err(), "accepted invalid {field}");
    }
    Ok(())
}
