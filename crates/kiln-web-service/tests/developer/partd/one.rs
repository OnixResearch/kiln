fn dispatch_rollup_response() -> crate::kit::one::StubResponse {
    let counts = serde_json::json!({
        "total": 1, "pending": 0, "active": 0, "success": 0, "failure": 0, "unknown": 1, "skipped": 0,
    });
    let targets = serde_json::json!([{
        "target": "onixresearch/kiln@refs/heads/main",
        "source_revision": "d".repeat(40),
        "status": "unknown",
        "patchgate_receipt": { "state": "missing" },
        "verification_receipt": { "state": "missing", "grants_authority": false },
        "pull_requests": [],
    }]);
    crate::kit::one::StubResponse {
        status: 200,
        body: serde_json::json!({
            "schema": "kiln.runbook-rollup.v1",
            "subject_kind": "dispatch",
            "subject_id": "web-run-1",
            "runbook_id": "security-audit",
            "phase": "unknown",
            "counts": counts,
            "notification": { "state": "not_configured" },
            "targets": targets,
            "next_cursor": null,
            "total": 1,
            "bounded": true,
            "grants_authority": false,
        }),
    }
}

fn fanout_rollup_response() -> crate::kit::one::StubResponse {
    crate::kit::one::StubResponse {
        status: 200,
        body: serde_json::json!({
            "schema": "kiln.runbook-rollup.v1",
            "subject_kind": "fanout",
            "subject_id": "rb-fanout-1",
            "runbook_id": "security-audit",
            "mode": "read_only",
            "run_id": null,
            "fanout_id": "rb-fanout-1",
            "principal": "local:operator",
            "phase": "completed",
            "overall_outcome": null,
            "has_unknown": false,
            "admission": "open",
            "stop_reason": null,
            "lattice_bundle_id": null,
            "lattice_bundle_identity": "a".repeat(64),
            "lattice_workflow_name": "security-audit",
            "lattice_workflow_revision": "b".repeat(64),
            "params_identity": "c".repeat(64),
            "counts": { "total": 1, "pending": 0, "active": 0, "success": 1, "failure": 0, "unknown": 0, "skipped": 0 },
            "notification": { "state": "delivered" },
            "targets": [{
                "target": "onixresearch/kiln@refs/heads/main",
                "source_revision": "d".repeat(40),
                "status": "success",
                "patchgate_receipt": { "state": "present" },
                "verification_receipt": { "state": "present" },
                "pull_requests": [{ "url": "https://github.com/onixresearch/kiln/pull/100", "state": "open" }]
            }],
            "next_cursor": null, "total": 1, "bounded": true, "grants_authority": false, "non_claims": []
        }),
    }
}

pub(super) fn fanout_get_response(path: &str) -> Option<crate::kit::one::StubResponse> {
    if path == "/api/runbooks" {
        return Some(crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "schema": "kiln.web-runbooks-view.v1",
                "configured": true,
                "principal": "local:operator",
                "runbooks": [{
                    "id": "security-audit",
                    "params": [{ "name": "profile", "kind": "enum", "required": true, "bindings": [] }]
                }]
            }),
        });
    }
    if path == "/api/runbooks/fanouts?runbook_id=security-audit&limit=10" {
        return Some(crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "schema": "kiln.runbook-fanouts-view.v1",
                "fanouts": [], "next_cursor": null, "total": 0, "bounded": true
            }),
        });
    }
    if path == "/api/runbooks/fanouts/rb-fanout-1" {
        return Some(crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "id": "rb-fanout-1", "runbook_id": "security-audit",
                "admission": "open", "phase": "completed",
                "max_concurrency": 2, "budget_drawn": 2, "budget_cap": 3,
                "counts": { "total": 2, "pending": 0, "active": 0, "success": 1, "failure": 0, "unknown": 1, "skipped": 0 }
            }),
        });
    }
    if path.starts_with("/api/runbooks/dispatches") {
        if path.contains("/rollup") {
            return Some(dispatch_rollup_response());
        }
        return Some(crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "schema": "kiln.runbook-dispatches-view.v1",
                "dispatches": [], "next_cursor": null, "total": 0,
                "bounded": true, "grants_authority": false, "non_claims": []
            }),
        });
    }
    if path == "/api/runbooks/fanouts/rb-fanout-1/rollup" {
        return Some(fanout_rollup_response());
    }
    None
}

pub(super) fn fanout_post_response(
    path: &str,
    body: Option<&serde_json::Value>,
) -> Option<crate::kit::one::StubResponse> {
    if path == "/api/runbooks/security-audit/fanout" {
        let req_id = body
            .and_then(|v| v.get("request_id"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("req");
        return Some(crate::kit::one::StubResponse {
            status: 202,
            body: serde_json::json!({
                "schema": "kiln.runbook-fanout-result.v1",
                "request_id": req_id, "replayed": false, "fanout_id": "rb-fanout-1",
                "fanout": {
                    "id": "rb-fanout-1", "runbook_id": "security-audit",
                    "admission": "open", "phase": "active",
                    "max_concurrency": 2, "budget_drawn": 1, "budget_cap": 3,
                    "counts": { "total": 2, "pending": 1, "active": 1, "success": 0, "failure": 0, "unknown": 0, "skipped": 0 }
                }
            }),
        });
    }
    if path == "/api/runbooks/security-audit/preview" {
        return Some(crate::kit::one::preview_ok_response(1, 1));
    }
    if path == "/api/runbooks/fanouts/rb-fanout-1/pause" {
        return Some(crate::kit::one::StubResponse {
            status: 200,
            body: serde_json::json!({
                "schema": "kiln.runbook-fanout-control-result.v1",
                "request_id": "pause-cli", "replayed": false, "action": "pause",
                "fanout_id": "rb-fanout-1",
                "fanout": { "id": "rb-fanout-1", "admission": "paused", "phase": "paused" }
            }),
        });
    }
    None
}
