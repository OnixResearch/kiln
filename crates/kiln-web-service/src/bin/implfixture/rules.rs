pub(super) fn validate_request_grants(
    request: &serde_json::Value,
    envelope: &serde_json::Map<String, serde_json::Value>,
    projected: Option<&kiln_review_core::projection::materialization::ProjectedWorkspaceRoute>,
) -> Result<String, String> {
    let broker = request
        .pointer("/omp/model_broker")
        .and_then(serde_json::Value::as_object)
        .ok_or("prepared request lacks its model broker")?;
    let routes = request
        .pointer("/execution_binding/model_routes/routes")
        .and_then(serde_json::Value::as_array)
        .ok_or("prepared request lacks its model routes")?;
    let [route] = routes.as_slice() else {
        return Err("prepared request must declare exactly the primary model route".into());
    };
    let route_identity = route
        .get("route_identity")
        .and_then(serde_json::Value::as_str)
        .filter(|_| route.get("name").and_then(serde_json::Value::as_str) == Some("primary"))
        .ok_or("prepared request must declare exactly the primary model route")?
        .to_owned();
    let host_local = serde_json::json!({"kind": "host_local"});
    let has_bound_paths = check_paths_bound(request, projected);
    if !has_bound_paths
        || kiln_adapter_lattice::request_network::request_network(request) != Some(false)
        || request.get("network_namespace").is_some()
        || request.get("worker_compute") != Some(&host_local)
        || request
            .pointer("/execution_binding/schema")
            .and_then(serde_json::Value::as_str)
            != Some("lattice.execution-binding.v1")
        || request.pointer("/execution_binding/compute") != Some(&host_local)
        || broker.get("schema").and_then(serde_json::Value::as_str)
            != Some("lattice.candidate-model-broker.v1")
        || broker.get("model").and_then(serde_json::Value::as_str) != Some("scripted-v1")
        || !broker
            .get("credential")
            .is_some_and(serde_json::Value::is_null)
        || !broker
            .get("endpoint")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|endpoint| endpoint.starts_with("http://127.0.0.1:"))
        || request
            .get("output_limit_bytes")
            .and_then(serde_json::Value::as_u64)
            != Some(1_048_576)
        || request
            .get("allow_unchanged")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err(
            "prepared request differs from immutable fixture filesystem/compute/broker/output grants"
                .into(),
        );
    }
    validate_budget(envelope)?;
    Ok(route_identity)
}

fn validate_budget(envelope: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let budget = envelope
        .get("budget")
        .and_then(serde_json::Value::as_object)
        .ok_or("prepared request budget missing")?;
    if budget.get("max_turns").and_then(serde_json::Value::as_u64) != Some(4)
        || budget
            .get("max_seconds")
            .and_then(serde_json::Value::as_u64)
            != Some(90)
        || budget
            .get("max_cost_micros")
            .and_then(serde_json::Value::as_u64)
            != Some(0)
    {
        return Err("prepared request differs from exact scripted fixture budget".into());
    }
    Ok(())
}

fn check_paths_bound(
    request: &serde_json::Value,
    projected: Option<&kiln_review_core::projection::materialization::ProjectedWorkspaceRoute>,
) -> bool {
    let strings = |field: &str| -> Option<Vec<String>> {
        request
            .get(field)?
            .as_array()?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let exact_strings = |field: &str, expected: &[&str]| {
        request
            .get(field)
            .and_then(serde_json::Value::as_array)
            .is_some_and(|values| {
                values
                    .iter()
                    .map(serde_json::Value::as_str)
                    .collect::<Option<Vec<_>>>()
                    .is_some_and(|got| got == expected)
            })
    };
    match projected {
        Some(route) => match (
            request
                .get("workspace_root")
                .and_then(serde_json::Value::as_str),
            strings("read_paths"),
            strings("write_paths"),
        ) {
            (Some(root), Some(read), Some(write)) => route.admits(root, &read, &write),
            _ => false,
        },
        None => {
            exact_strings("read_paths", &["src", ".cairn"])
                && exact_strings("write_paths", &["src/scripted_model_result.txt"])
        }
    }
}
