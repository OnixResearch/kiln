fn edge_runbooks_response() -> crate::kit::one::StubResponse {
    crate::kit::one::StubResponse {
        status: 200,
        body: serde_json::json!({
            "schema": kiln_web_service::runbooks::RUNBOOKS_VIEW_SCHEMA,
            "configured": true,
            "principal": "local:operator",
            "runbooks": [{
                "id": "edge-test",
                "display_name": "Edge Test",
                "description": "Tests typed coercion",
                "mode": "read_only",
                "lattice_bundle_id": "edge-test",
                "lattice_bundle_identity": "b".repeat(64),
                "lattice_workflow_name": "edge-test",
                "lattice_workflow_revision": "c".repeat(64),
                "params": [
                    { "name": "path", "kind": "relative_path", "required": true, "bindings": [] },
                    { "name": "mode_num", "kind": "enum", "required": true, "enum_values": ["123", "true", "fast"], "bindings": [] },
                    { "name": "flag", "kind": "bool", "required": true, "bindings": [] },
                    { "name": "limit", "kind": "integer", "required": true, "integer_min": -10, "integer_max": 10, "bindings": [] }
                ],
                "allowed_targets": [],
                "can_dispatch": true,
                "dispatch_refusal": null
            }]
        }),
    }
}

fn edge_dispatch_response(body: Option<&serde_json::Value>) -> crate::kit::one::StubResponse {
    let req_id = body
        .and_then(|v| v.get("request_id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("req");
    let target = body
        .and_then(|v| v.get("target"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("repo@main");
    crate::kit::one::StubResponse {
        status: 201,
        body: serde_json::json!({
            "schema": kiln_web_service::runbooks::RUNBOOK_DISPATCH_RESULT_SCHEMA,
            "request_id": req_id,
            "replayed": false,
            "run_id": "web-run-edge-1",
            "runbook_id": "edge-test",
            "target": target,
            "source_revision": "d".repeat(40)
        }),
    }
}

fn make_param(
    name: &str,
    param_type: kiln_web_service::runbooks::ParamType,
    shell_env: &str,
) -> kiln_web_service::runbooks::ParamDeclaration {
    kiln_web_service::runbooks::ParamDeclaration {
        name: name.into(),
        param_type,
        required: true,
        default: None,
        bindings: vec![kiln_web_service::runbooks::ParamBinding {
            node: "job".into(),
            shell_env: shell_env.into(),
        }],
    }
}

fn declared_edge_params() -> Vec<kiln_web_service::runbooks::ParamDeclaration> {
    vec![
        make_param(
            "path",
            kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 64 },
            "LATTICE_PARAM_PATH",
        ),
        make_param(
            "mode_num",
            kiln_web_service::runbooks::ParamType::Enum {
                values: vec!["123".into(), "true".into(), "fast".into()],
            },
            "LATTICE_PARAM_MODE_NUM",
        ),
        make_param(
            "flag",
            kiln_web_service::runbooks::ParamType::Bool {},
            "LATTICE_PARAM_FLAG",
        ),
        make_param(
            "limit",
            kiln_web_service::runbooks::ParamType::Integer { min: -10, max: 10 },
            "LATTICE_PARAM_LIMIT",
        ),
    ]
}

fn assert_edge_post_params(
    requests: &[crate::kit::two::CapturedRequest],
) -> crate::kit::one::TestResult {
    assert_eq!(requests.len(), 2);
    let post = requests
        .iter()
        .find(|(m, p, _)| m == "POST" && p == "/api/runbooks/edge-test/dispatch")
        .ok_or_else(|| String::from("missing dispatch post"))?;
    let post_body = post
        .2
        .as_ref()
        .ok_or_else(|| String::from("missing body"))?;
    let params_val = post_body
        .get("params")
        .ok_or_else(|| String::from("missing params"))?;
    assert_eq!(
        params_val,
        &serde_json::json!({
            "path": "123",
            "mode_num": "true",
            "flag": true,
            "limit": -5
        })
    );
    let supplied: std::collections::BTreeMap<String, serde_json::Value> = params_val
        .as_object()
        .ok_or_else(|| String::from("params not object"))?
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert!(kiln_web_service::runbooks::resolve_params(&declared_edge_params(), &supplied).is_ok());
    Ok(())
}

#[test]
fn ci_dispatch_queries_runbook_schema_and_preserves_enum_and_path_strings()
-> crate::kit::one::TestResult {
    let root = tempfile::tempdir().map_err(|err| format!("tempdir: {err}"))?;
    let stub = crate::kit::two::spawn_tls_stub(|method, path, body| {
        if method == "GET" && path == "/api/runbooks" {
            return edge_runbooks_response();
        }
        if method == "POST" && path == "/api/runbooks/edge-test/dispatch" {
            return edge_dispatch_response(body);
        }
        crate::kit::one::not_found_response()
    })?;
    let (profile_path, identity) =
        crate::kit::one::write_cli_profile(root.path(), stub.addr.port())?;
    let output = crate::kit::one::run_cli(
        &profile_path,
        &identity,
        &[
            "dispatch",
            "--runbook",
            "edge-test",
            "--target",
            "onixresearch/kiln@refs/heads/main",
            "--request-id",
            "req-cli-schema",
            "--param",
            "path=123",
            "--param",
            "mode_num=true",
            "--param",
            "flag=true",
            "--param",
            "limit=-5",
        ],
    )?;
    let requests = stub.finish()?;
    assert!(
        output.status.success(),
        "cli failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_edge_post_params(&requests)
}
