fn scale_plan_call(
    service: &kiln_fleet::api::Service,
    machine: &str,
    spec: serde_json::Value,
    observation: serde_json::Value,
) -> kiln_fleet::http::Response {
    crate::fixture::call(
        service,
        crate::fixture::ApiCall {
            machine,
            method: "POST",
            path: "/v1/compute/scale/plan",
            body: Some(serde_json::json!({ "spec": spec, "observation": observation })),
            now_ms: 100_000,
        },
    )
}

pub fn assert_scale_method_and_plan_basics(service: &kiln_fleet::api::Service) {
    for path in ["/v1/compute/scale/plan", "/v1/compute/scale/apply"] {
        assert_eq!(
            crate::fixture::call(
                service,
                crate::fixture::ApiCall {
                    machine: crate::fixture::COORDINATOR,
                    method: "GET",
                    path,
                    body: None,
                    now_ms: 10_000,
                },
            )
            .status,
            405
        );
    }

    let plan_up = scale_plan_call(
        service,
        crate::fixture::PEER,
        crate::fixture::sample_autoscale_spec(1_000),
        serde_json::json!({
            "queue_depth": 6,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 400
        }),
    );
    assert_eq!(plan_up.status, 200, "body: {:?}", plan_up.body);
    assert_eq!(
        plan_up
            .body
            .pointer("/decision/action")
            .and_then(serde_json::Value::as_str),
        Some("scale_up")
    );
    assert_eq!(
        plan_up
            .body
            .pointer("/decision/delta")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );

    let plan_hold = scale_plan_call(
        service,
        crate::fixture::PEER,
        crate::fixture::sample_autoscale_spec(1_000),
        serde_json::json!({
            "queue_depth": 2,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 200
        }),
    );
    assert_eq!(plan_hold.status, 200);
    assert_eq!(
        plan_hold
            .body
            .pointer("/decision/action")
            .and_then(serde_json::Value::as_str),
        Some("hold")
    );
}

pub fn assert_scale_plan_edge_cases(service: &kiln_fleet::api::Service) {
    let plan_cooldown = scale_plan_call(
        service,
        crate::fixture::PEER,
        crate::fixture::sample_autoscale_spec(1_000),
        serde_json::json!({
            "queue_depth": 6,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 400,
            "last_scale_ms": 90_000
        }),
    );
    assert_eq!(plan_cooldown.status, 200);
    assert_eq!(
        plan_cooldown
            .body
            .pointer("/decision/action")
            .and_then(serde_json::Value::as_str),
        Some("cooldown_active")
    );

    let plan_budget = scale_plan_call(
        service,
        crate::fixture::PEER,
        crate::fixture::sample_autoscale_spec(100),
        serde_json::json!({
            "queue_depth": 6,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 400
        }),
    );
    assert_eq!(plan_budget.status, 200);
    assert_eq!(
        plan_budget
            .body
            .pointer("/decision/action")
            .and_then(serde_json::Value::as_str),
        Some("budget_capped")
    );

    let mut bad_spec = crate::fixture::sample_autoscale_spec(1_000);
    if let Some(obj) = bad_spec.as_object_mut() {
        obj.insert("max_scale_step".to_owned(), serde_json::json!(0));
    }
    let bad_resp = scale_plan_call(
        service,
        crate::fixture::COORDINATOR,
        bad_spec,
        serde_json::json!({
            "queue_depth": 2,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": 100
        }),
    );
    assert_eq!(bad_resp.status, 400);
}
