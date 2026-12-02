fn assert_fail_closed_scale_apply(service: &kiln_fleet::api::Service) {
    let scale_up_body = serde_json::json!({
        "spec": crate::fixture::sample_autoscale_spec(1_000),
        "observation": {
            "queue_depth": 6,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 400
        }
    });
    let forbidden = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::PEER,
            method: "POST",
            path: "/v1/compute/scale/apply",
            body: Some(scale_up_body.clone()),
            now_ms: 100_000,
        },
    );
    assert_eq!(forbidden.status, 403);

    let refused = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/compute/scale/apply",
            body: Some(scale_up_body),
            now_ms: 100_000,
        },
    );
    assert_eq!(refused.status, 409, "body: {:?}", refused.body);
    assert_eq!(
        refused.body.get("code").and_then(serde_json::Value::as_str),
        Some("compute_provisioner_unavailable")
    );

    let hold_apply = crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/compute/scale/apply",
            body: Some(serde_json::json!({
                "spec": crate::fixture::sample_autoscale_spec(1_000),
                "observation": {
                    "queue_depth": 2,
                    "active_workers": 1,
                    "idle_workers": 0,
                    "pressure_permille": 200
                }
            })),
            now_ms: 100_000,
        },
    );
    assert_eq!(hold_apply.status, 200);
    assert_eq!(
        hold_apply
            .body
            .pointer("/report/applied")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
}

fn assert_microvm_scale_up(
    live_service: &kiln_fleet::api::Service,
    inspector: &kiln_fleet::autoscaler::LocalMicroVmProvisioner,
) -> crate::fixture::TestResult {
    let scaled_up = crate::fixture::call(
        live_service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/compute/scale/apply",
            body: Some(serde_json::json!({
                "spec": crate::fixture::sample_autoscale_spec(1_000),
                "observation": {
                    "queue_depth": 6,
                    "active_workers": 0,
                    "idle_workers": 0,
                    "pressure_permille": 400
                }
            })),
            now_ms: 200_000,
        },
    );
    assert_eq!(scaled_up.status, 200, "body: {:?}", scaled_up.body);
    assert_eq!(
        scaled_up
            .body
            .pointer("/report/applied")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        scaled_up
            .body
            .pointer("/report/provisioned")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(3)
    );
    assert_eq!(inspector.active_workers("nix-builders")?.len(), 3);
    Ok(())
}

fn assert_microvm_scale_down(
    live_service: &kiln_fleet::api::Service,
    inspector: &kiln_fleet::autoscaler::LocalMicroVmProvisioner,
) -> crate::fixture::TestResult {
    let scaled_down = crate::fixture::call(
        live_service,
        crate::fixture::ApiCall {
            machine: crate::fixture::COORDINATOR,
            method: "POST",
            path: "/v1/compute/scale/apply",
            body: Some(serde_json::json!({
                "spec": crate::fixture::sample_autoscale_spec(1_000),
                "observation": {
                    "queue_depth": 0,
                    "active_workers": 1,
                    "idle_workers": 2,
                    "pressure_permille": 50,
                    "last_scale_ms": 200_000
                }
            })),
            now_ms: 300_000,
        },
    );
    assert_eq!(scaled_down.status, 200, "body: {:?}", scaled_down.body);
    assert_eq!(
        scaled_down
            .body
            .pointer("/report/applied")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        scaled_down
            .body
            .pointer("/report/retired")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(inspector.active_workers("nix-builders")?.len(), 1);
    Ok(())
}

fn assert_live_microvm_scale_apply(
    dir: &std::path::Path,
    mut live_doc: serde_json::Value,
) -> crate::fixture::TestResult {
    let autoscale_dir = dir.join("autoscale-state");
    if let Some(obj) = live_doc.as_object_mut() {
        obj.insert(
            "autoscale_state_dir".to_owned(),
            serde_json::json!(autoscale_dir),
        );
    }
    let live_service = kiln_fleet::api::Service::new(kiln_fleet::config::FleetConfig::from_json(
        &serde_json::to_vec(&live_doc)?,
    )?)?;
    let inspector = kiln_fleet::autoscaler::LocalMicroVmProvisioner::new(autoscale_dir)?;
    assert_microvm_scale_up(&live_service, &inspector)?;
    assert_microvm_scale_down(&live_service, &inspector)
}

#[test]
fn compute_scale_plan_and_apply_cover_fail_closed_and_live_microvm_leases()
-> crate::fixture::TestResult {
    let dir = tempfile::tempdir()?;
    crate::fixture::write_enrollment(dir.path())?;
    let tailscale = crate::fixture::fake_tailscale()?;
    let base_doc = crate::fixture::config(dir.path(), &tailscale);
    let fail_closed_service = kiln_fleet::api::Service::new(
        kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&base_doc)?)?,
    )?;

    crate::partc::assert_scale_method_and_plan_basics(&fail_closed_service);
    crate::partc::assert_scale_plan_edge_cases(&fail_closed_service);
    assert_fail_closed_scale_apply(&fail_closed_service);
    assert_live_microvm_scale_apply(dir.path(), base_doc)
}
