//! Dispatch target bounds, typed parameter parsing, and schema coercion tests.

fn build_dispatch_options(
    pairs: &[(&'static str, &[&str])],
) -> Result<(String, String, serde_json::Value), String> {
    let options: std::collections::BTreeMap<&str, Vec<String>> = pairs
        .iter()
        .map(|(key, values)| (*key, values.iter().map(|v| (*v).to_owned()).collect()))
        .collect();
    super::super::dispatch_body(&options)
}

#[test]
fn dispatch_body_parses_targets_and_typed_params() {
    let (runbook, output, body) = build_dispatch_options(&[
        ("--runbook", &["flake-update"]),
        ("--target", &["onixresearch/kiln@refs/heads/main"]),
        ("--request-id", &["req-1"]),
        (
            "--param",
            &["dry=true", "count=10", "negative=-3", "path=crates/kiln"],
        ),
        ("--output", &["text"]),
    ])
    .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(runbook, "flake-update");
    assert_eq!(output, "text");
    assert_eq!(
        body,
        serde_json::json!({
            "request_id": "req-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": {
                "dry": true,
                "count": 10,
                "negative": -3,
                "path": "crates/kiln",
            }
        })
    );

    let text = super::super::format_dispatch_text(&serde_json::json!({
        "runbook_id": "flake-update",
        "run_id": "web-run-123",
        "target": "onixresearch/kiln@refs/heads/main",
        "source_revision": "a".repeat(40),
        "replayed": false,
        "request_id": "req-1"
    }))
    .unwrap_or_else(|e| unreachable!("{e}"));
    assert!(text.contains("runbook_id: flake-update"));
    assert!(text.contains("run_id: web-run-123"));
}

#[test]
fn dispatch_body_rejects_invalid_flags() {
    for bad in [
        build_dispatch_options(&[("--target", &["repo@main"]), ("--request-id", &["r1"])]),
        build_dispatch_options(&[
            ("--runbook", &["../bad"]),
            ("--target", &["repo@main"]),
            ("--request-id", &["r1"]),
        ]),
        build_dispatch_options(&[
            ("--runbook", &["flake-update"]),
            ("--target", &["missing-at"]),
            ("--request-id", &["r1"]),
        ]),
        build_dispatch_options(&[
            ("--runbook", &["flake-update"]),
            ("--target", &["repo@main"]),
            ("--request-id", &["r1"]),
            ("--param", &["no_equals"]),
        ]),
        build_dispatch_options(&[
            ("--runbook", &["flake-update"]),
            ("--target", &["repo@main"]),
            ("--request-id", &["r1"]),
            ("--param", &["a=1", "a=2"]),
        ]),
        build_dispatch_options(&[
            ("--runbook", &["flake-update"]),
            ("--target", &["repo@main"]),
            ("--request-id", &["r1"]),
            ("--output", &["yaml"]),
        ]),
    ] {
        assert!(bad.is_err());
    }
}

#[test]
fn dispatch_target_enforces_length_bound() {
    let max_ok = format!("{}@{}", "a".repeat(256), "b".repeat(1023));
    assert_eq!(max_ok.len(), 1280);
    assert!(super::super::parse_dispatch_target(&max_ok).is_ok());

    let max_err = format!("{}@{}", "a".repeat(256), "b".repeat(1024));
    assert_eq!(max_err.len(), 1281);
    assert!(super::super::parse_dispatch_target(&max_err).is_err());
}

#[test]
fn dispatch_body_with_schema_coerces_by_kind() {
    let list_payload = serde_json::json!({
        "schema": crate::runbooks::RUNBOOKS_VIEW_SCHEMA,
        "configured": true,
        "principal": "local:operator",
        "runbooks": [{
            "id": "edge-test",
            "params": [
                { "name": "path", "kind": "relative_path" },
                { "name": "mode_num", "kind": "enum" },
                { "name": "flag", "kind": "bool" },
                { "name": "limit", "kind": "integer" }
            ]
        }]
    });
    let kinds = super::super::extract_runbook_param_kinds(&list_payload, "edge-test")
        .unwrap_or_else(|| unreachable!("expected schema kinds"));
    assert!(super::super::extract_runbook_param_kinds(&list_payload, "missing").is_none());

    let options: std::collections::BTreeMap<&str, Vec<String>> = [
        ("--runbook", vec!["edge-test".into()]),
        ("--target", vec!["onixresearch/kiln@refs/heads/main".into()]),
        ("--request-id", vec!["req-schema".into()]),
        (
            "--param",
            vec![
                "path=123".into(),
                "mode_num=true".into(),
                "flag=true".into(),
                "limit=-5".into(),
                "unknown=42".into(),
            ],
        ),
    ]
    .into_iter()
    .collect();

    let (_, _, body) = super::super::dispatch_body_with_schema(&options, Some(&kinds))
        .unwrap_or_else(|e| unreachable!("{e}"));
    assert_eq!(
        body,
        serde_json::json!({
            "request_id": "req-schema",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": {
                "path": "123",
                "mode_num": "true",
                "flag": true,
                "limit": -5,
                "unknown": 42
            }
        })
    );
    assert_eq!(
        super::super::parse_param_value_for_kind("01", Some("integer")),
        serde_json::json!("01")
    );
    assert_eq!(
        super::super::parse_param_value_for_kind("123", Some("bool")),
        serde_json::json!("123")
    );
    assert_eq!(
        super::super::parse_param_value_for_kind("false", Some("relative_path")),
        serde_json::json!("false")
    );
    assert_eq!(
        super::super::parse_param_value_for_kind("123", Some("enum")),
        serde_json::json!("123")
    );
}
