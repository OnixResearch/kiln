fn assert_reload_guards_and_invalid_patches(service: &kiln_fleet::api::Service) {
    let forbidden = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::PEER,
            method: "POST",
            path: "/v1/config/reload",
            body: Some(serde_json::json!({ "autonomous_reconcile": true })),
            now_ms: 10_000,
        },
    );
    assert_eq!(forbidden.status, 403);
    let wrong_method = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "GET",
            path: "/v1/config/reload",
            body: None,
            now_ms: 10_000,
        },
    );
    assert_eq!(wrong_method.status, 405);

    for bad_body in [
        serde_json::json!({ "machine_slots": [{ "machine": crate::fixture::PEER, "max_slots": 999 }] }),
        serde_json::json!({ "tick_ms": 100 }),
        serde_json::json!({ "machine_slots": [
            { "machine": crate::fixture::PEER, "max_slots": 2 },
            { "machine": crate::fixture::PEER, "max_slots": 4 }
        ] }),
        serde_json::json!({ "unknown_field": true }),
    ] {
        let resp = crate::fixture::call(
            service,
            crate::fixture::ApiCall {
                machine: crate::fixture::COORDINATOR,
                method: "POST",
                path: "/v1/config/reload",
                body: Some(bad_body),
                now_ms: 10_500,
            },
        );
        assert_eq!(
            resp.status, 400,
            "unexpected status for bad patch: {:?}",
            resp.body
        );
        assert_eq!(service.live_policy_snapshot().generation, 0);
        assert_eq!(service.effective_machine_slots(crate::fixture::PEER), 2);
    }
}

fn assert_inline_patch_and_audience(service: &kiln_fleet::api::Service) {
    let patched = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/config/reload",
            body: Some(serde_json::json!({
                "machine_slots": [{ "machine": crate::fixture::PEER, "max_slots": 6 }],
                "autonomous_reconcile": true,
                "auto_remediate": true,
                "tick_ms": 5_000,
                "workload_identity_audiences": ["custom-builder"]
            })),
            now_ms: 20_000,
        },
    );
    assert_eq!(patched.status, 200, "body: {:?}", patched.body);
    assert_eq!(
        patched
            .body
            .pointer("/policy/generation")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(service.effective_machine_slots(crate::fixture::PEER), 6);
    let snap = service.live_policy_snapshot();
    assert!(snap.autonomous_reconcile);
    assert!(snap.auto_remediate);
    assert_eq!(snap.tick_ms, Some(5_000));

    let token_resp = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/workload-identity/token",
            body: Some(serde_json::json!({
                "audience": "custom-builder",
                "repository": "OnixResearch/kiln",
                "revision": "0123456789abcdef0123456789abcdef01234567",
                "branch": "main",
                "candidate_id": "cand-aud-reload"
            })),
            now_ms: 20_100,
        },
    );
    assert_eq!(token_resp.status, 200, "body: {:?}", token_resp.body);
}

fn assert_disk_reload_and_sighup(
    service: &kiln_fleet::api::Service,
    doc: &mut serde_json::Value,
    config_path: &std::path::Path,
) -> crate::fixture::TestResult {
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("autonomous_reconcile".to_owned(), serde_json::json!(false));
        obj.insert("auto_remediate".to_owned(), serde_json::json!(false));
        obj.insert(
            "policy".to_owned(),
            serde_json::json!({ "tick_ms": 12_000 }),
        );
        obj.insert(
            "cloud_hypervisor_endpoints".to_owned(),
            serde_json::json!([{
                "machine": crate::fixture::PEER,
                "api_socket": "/run/cloud-hypervisor/aspen3.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            }]),
        );
    }
    std::fs::write(config_path, serde_json::to_vec_pretty(doc)?)?;
    let reloaded = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/config/reload",
            body: Some(serde_json::json!({})),
            now_ms: 30_000,
        },
    );
    assert_eq!(reloaded.status, 200, "body: {:?}", reloaded.body);
    assert_eq!(
        reloaded
            .body
            .pointer("/policy/generation")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    assert_eq!(service.effective_machine_slots(crate::fixture::PEER), 4);
    assert!(!service.live_policy_snapshot().autonomous_reconcile);
    assert_eq!(service.live_policy_snapshot().tick_ms, Some(12_000));

    let sighup = service.reload_config_from_disk(40_000)?;
    assert_eq!(sighup.generation, 3);
    assert_eq!(sighup.updated_ms, 40_000);
    Ok(())
}

#[test]
fn config_reload_updates_slots_toggles_audiences_disk_and_refuses_invalid()
-> crate::fixture::TestResult {
    let dir = tempfile::tempdir()?;
    crate::fixture::write_enrollment(dir.path())?;
    let tailscale = crate::fixture::fake_tailscale()?;
    let mut doc = crate::fixture::config(dir.path(), &tailscale);
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "cloud_hypervisor_endpoints".to_owned(),
            serde_json::json!([{
                "machine": crate::fixture::PEER,
                "api_socket": "/run/cloud-hypervisor/aspen3.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 2
            }]),
        );
    }
    let config_path = dir.path().join("fleet.json");
    std::fs::write(&config_path, serde_json::to_vec_pretty(&doc)?)?;
    let loaded = kiln_fleet::config::FleetConfig::load(&config_path)?;
    assert_eq!(loaded.source_path.as_deref(), Some(config_path.as_path()));

    let service = kiln_fleet::api::Service::new(loaded)?;
    assert_eq!(service.effective_machine_slots(crate::fixture::PEER), 2);
    assert!(!service.live_policy_snapshot().autonomous_reconcile);
    assert_eq!(service.live_policy_snapshot().generation, 0);

    assert_reload_guards_and_invalid_patches(&service);
    assert_inline_patch_and_audience(&service);
    assert_disk_reload_and_sighup(&service, &mut doc, &config_path)
}

#[test]
fn dispatcher_autonomous_reconcile_and_wal_mode_wiring() -> crate::fixture::TestResult {
    let dir = tempfile::tempdir()?;
    crate::fixture::write_enrollment(dir.path())?;
    let tailscale = crate::fixture::fake_tailscale()?;
    let doc = crate::fixture::config(dir.path(), &tailscale);

    let rollback_service = kiln_fleet::api::Service::new(
        kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&doc)?)?,
    )?;
    assert!(!rollback_service.store.wal_mode());

    let wal_service = std::sync::Arc::new(kiln_fleet::api::Service::new_with_wal(
        kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&doc)?)?,
        true,
    )?);
    assert!(wal_service.store.wal_mode());

    let mut dispatcher =
        kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&wal_service))?;
    dispatcher.set_pressure_sampling_enabled(false);

    let tick_off = dispatcher.tick(50_000)?;
    assert_eq!(tick_off.free_slots, 0);

    let toggle = crate::fixture::call(
        &wal_service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/config/reload",
            body: Some(serde_json::json!({ "autonomous_reconcile": true })),
            now_ms: 51_000,
        },
    );
    assert_eq!(toggle.status, 200);
    assert!(wal_service.live_policy_snapshot().autonomous_reconcile);

    let tick_on = dispatcher.tick(52_000)?;
    assert_eq!(tick_on.free_slots, 0);
    Ok(())
}
