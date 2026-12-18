//! Pre-HTTP argument validation rejection tests for core MCP operations.

fn assert_invalid_params(cases: &[(&str, serde_json::Value)]) {
    let Ok(client) = crate::client::ApiClient::new("http://127.0.0.1:1") else {
        return;
    };
    let mut server = super::super::McpServer::new(client, None);
    for (name, arguments) in cases {
        let request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        })
        .to_string();
        let reply = server.handle_line(&request);
        let parsed = reply
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        assert_eq!(
            parsed.as_ref().and_then(|v| v.pointer("/error/code")),
            Some(&serde_json::json!(super::super::INVALID_PARAMS)),
            "expected INVALID_PARAMS for {name}: {parsed:?}"
        );
    }
}

fn scale_args(
    provider: &str,
    min_workers: u64,
    max_workers: u64,
    pressure_permille: u64,
) -> serde_json::Value {
    serde_json::json!({
        "spec": {
            "pool_id": "pool-1",
            "provider": provider,
            "min_workers": min_workers,
            "max_workers": max_workers,
            "target_queue_per_worker": 2,
            "scale_up_cooldown_ms": 30_000,
            "scale_down_cooldown_ms": 60_000,
            "max_scale_step": 2,
            "unit_cost_cents_per_hour": 100,
            "max_hourly_budget_cents": 1_000,
        },
        "observation": {
            "queue_depth": 4,
            "active_workers": 1,
            "idle_workers": 0,
            "pressure_permille": pressure_permille,
        }
    })
}

#[test]
fn rejects_invalid_auth_and_remediate_args_before_http_call() {
    assert_invalid_params(&[
        (
            "kiln_id_token",
            serde_json::json!({
                "audience": "aws",
                "repository": "OnixResearch/kiln",
                "revision": "abc",
                "branch": "main",
                "candidate_id": "c1",
                "format": "invalid",
            }),
        ),
        (
            "kiln_token_create",
            serde_json::json!({
                "label": "bad-role",
                "role": "root",
            }),
        ),
        (
            "kiln_token_revoke",
            serde_json::json!({ "token_id": "../etc/passwd" }),
        ),
        (
            "kiln_approve_pr",
            serde_json::json!({ "approval_id": "pr-1" }),
        ),
        (
            "kiln_approve_pr",
            serde_json::json!({
                "approval_id": "pr-1",
                "expected_candidate_id": "c1",
                "association": "stranger",
            }),
        ),
        (
            "kiln_remediate_plan",
            serde_json::json!({ "report": { "repository": "OnixResearch/kiln" } }),
        ),
        (
            "kiln_remediate_apply",
            serde_json::json!({ "report": { "repository": "OnixResearch/kiln" } }),
        ),
    ]);
}

#[test]
fn rejects_invalid_config_and_scale_args_before_http_call() {
    assert_invalid_params(&[
        ("kiln_config_reload", serde_json::json!({ "tick_ms": 10 })),
        (
            "kiln_config_reload",
            serde_json::json!({ "autonomous_rollout_enabled": "yes" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "autonomous_rollout_checkout": "relative/path" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "autonomous_rollout_checkout": "/tmp/../etc" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "autonomous_rollout_checkout": "/tmp/bad\0path" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "autonomous_rollout_checkout": 42 }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "speculative_admission_mode": "" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "speculative_admission_mode": "live" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "speculative_admission_mode": "AdmitToFleetWork" }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({ "speculative_admission_mode": true }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({
                "machine_slots": [
                    { "machine": "aspen1", "max_slots": 999 }
                ]
            }),
        ),
        (
            "kiln_config_reload",
            serde_json::json!({
                "machine_slots": [
                    { "machine": "aspen1", "max_slots": 2 },
                    { "machine": "aspen1", "max_slots": 4 }
                ]
            }),
        ),
        ("kiln_scale_plan", scale_args("unknown_provider", 1, 4, 500)),
        ("kiln_scale_apply", scale_args("micro_vm_pool", 5, 2, 500)),
        ("kiln_scale_apply", scale_args("micro_vm_pool", 1, 4, 1_500)),
        ("kiln_rollout_status", serde_json::json!(42)),
        (
            "kiln_rollout_status",
            serde_json::json!({ "unexpected": true }),
        ),
        (
            "kiln_rollout_status",
            serde_json::json!({ "since_seq": -1 }),
        ),
        (
            "kiln_rollout_status",
            serde_json::json!({ "since_seq": "5" }),
        ),
        (
            "kiln_rollout_status",
            serde_json::json!({ "since_seq": 1.5 }),
        ),
        (
            "kiln_rollout_status",
            serde_json::json!({ "since_seq": true }),
        ),
        (
            "kiln_rollout_status",
            serde_json::json!({ "since_seq": null }),
        ),
        (
            "kiln_merge_train_attach_derivation",
            serde_json::json!({ "pr_number": 42 }),
        ),
        (
            "kiln_merge_train_attach_derivation",
            serde_json::json!({ "pr_number": 42, "derivation": {} }),
        ),
        (
            "kiln_merge_train_record_proof",
            serde_json::json!({ "pr_a": 101, "pr_b": 102 }),
        ),
    ]);
}
