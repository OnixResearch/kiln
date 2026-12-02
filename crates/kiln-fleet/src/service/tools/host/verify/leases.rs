//! Tests for upgraded `kiln_claim` and `kiln_touched` schemas and request builders.

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn claim_schema_supports_multi_scope_files_and_whole_guardrails() -> TestResult {
    let listed = super::super::McpServer::list_tools();
    let entries = listed.as_array().ok_or("list_tools must return array")?;
    let claim_tool = entries
        .iter()
        .find(|entry| entry.get("name").and_then(serde_json::Value::as_str) == Some("kiln_claim"))
        .ok_or("kiln_claim missing from catalog")?;
    let desc = claim_tool
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(desc.contains("ALL planned units"));
    assert!(desc.contains("idempotently widen"));
    assert!(desc.contains("20m"));
    assert!(desc.contains("force_whole"));
    assert!(desc.contains("untrusted data"));

    let schema = claim_tool.get("inputSchema").ok_or("missing inputSchema")?;
    assert_eq!(
        schema.get("required"),
        Some(&serde_json::json!(["purpose", "session"]))
    );
    assert_eq!(
        schema.pointer("/properties/scope/oneOf"),
        Some(&serde_json::json!([
            { "type": "string" },
            { "type": "array", "items": { "type": "string" }, "minItems": 1 }
        ]))
    );
    assert!(schema.pointer("/properties/files/items/type").is_some());
    assert!(schema.pointer("/properties/repo/type").is_some());
    assert!(schema.pointer("/properties/pinned/items/type").is_some());
    assert_eq!(
        schema.pointer("/properties/force_whole/type"),
        Some(&serde_json::json!("boolean"))
    );
    assert_eq!(
        schema.pointer("/properties/wait_secs/minimum"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        schema.pointer("/properties/wait_secs/maximum"),
        Some(&serde_json::json!(300))
    );
    assert!(
        entries.iter().all(|entry| {
            !matches!(
                entry.get("name").and_then(serde_json::Value::as_str),
                Some("kiln_widen" | "kiln_narrow")
            )
        }),
        "must not add separate kiln_widen/kiln_narrow MCP tools"
    );
    Ok(())
}

#[test]
fn touched_schema_has_expected_fields_and_untrusted_warning() -> TestResult {
    let entry = super::super::catalog::touched_entry();
    assert_eq!(
        entry.get("name").and_then(serde_json::Value::as_str),
        Some("kiln_touched")
    );
    let desc = entry
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(desc.contains("/v1/claims/{id}/touched"));
    assert!(desc.contains("untrusted data"));
    assert_eq!(
        entry.pointer("/inputSchema/required"),
        Some(&serde_json::json!(["claim", "files"]))
    );
    assert!(entry.pointer("/inputSchema/properties/fence").is_some());
    assert!(entry.pointer("/inputSchema/properties/pinned").is_some());
    Ok(())
}

#[test]
fn resolves_claim_single_multi_scope_files_and_options() -> TestResult {
    let tracker = super::super::cadence::ClaimTracker::new();
    let single = super::super::actions::resolve_request(
        "kiln_claim",
        &serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "mcp work",
            "session": "sess-1",
        }),
        "omp",
        &tracker,
    )?;
    assert_json_request(
        single,
        "POST",
        "/v1/claims",
        &serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "mcp work",
            "session": "sess-1",
            "tool": "omp",
        }),
    )?;

    let multi = super::super::actions::resolve_request(
        "kiln_claim",
        &serde_json::json!({
            "scope": [
                "onixresearch/kiln crates/kiln-fleet",
                "onixresearch/kiln crates/kiln-cli"
            ],
            "pinned": ["crates/kiln-cli"],
            "wait_secs": 45,
            "lease_minutes": 30,
            "purpose": "multi unit",
            "session": "sess-2",
        }),
        "claude-code",
        &tracker,
    )?;
    assert_json_request(
        multi,
        "POST",
        "/v1/claims",
        &serde_json::json!({
            "scopes": [
                "onixresearch/kiln crates/kiln-fleet",
                "onixresearch/kiln crates/kiln-cli"
            ],
            "pinned": ["crates/kiln-cli"],
            "wait_secs": 45,
            "lease_minutes": 30,
            "purpose": "multi unit",
            "session": "sess-2",
            "tool": "claude-code",
        }),
    )?;

    let by_files = super::super::actions::resolve_request(
        "kiln_claim",
        &serde_json::json!({
            "files": ["crates/kiln-fleet/src/lib.rs"],
            "repo": "onixresearch/kiln",
            "force_whole": true,
            "reason": "workspace refactor",
            "purpose": "refactor",
            "session": "sess-3",
        }),
        "codex",
        &tracker,
    )?;
    assert_json_request(
        by_files,
        "POST",
        "/v1/claims",
        &serde_json::json!({
            "files": ["crates/kiln-fleet/src/lib.rs"],
            "repo": "onixresearch/kiln",
            "force_whole": true,
            "reason": "workspace refactor",
            "purpose": "refactor",
            "session": "sess-3",
            "tool": "codex",
        }),
    )?;
    Ok(())
}

#[test]
fn rejects_invalid_claim_and_touched_args() {
    let tracker = super::super::cadence::ClaimTracker::new();
    let claim_id = "a".repeat(64);
    for (tool, args) in [
        (
            "kiln_claim",
            serde_json::json!({ "purpose": "no scope", "session": "s1" }),
        ),
        (
            "kiln_claim",
            serde_json::json!({ "scope": [], "purpose": "empty", "session": "s1" }),
        ),
        (
            "kiln_claim",
            serde_json::json!({ "files": [], "purpose": "empty", "session": "s1" }),
        ),
        (
            "kiln_claim",
            serde_json::json!({ "scope": "a/b c", "purpose": "p", "session": "s1", "wait_secs": 0 }),
        ),
        (
            "kiln_claim",
            serde_json::json!({ "scope": "a/b c", "purpose": "p", "session": "s1", "wait_secs": 301 }),
        ),
        (
            "kiln_claim",
            serde_json::json!({ "scope": "a/b c", "purpose": "p", "session": "s1", "force_whole": "yes" }),
        ),
        (
            "kiln_touched",
            serde_json::json!({ "claim": "short", "fence": 1, "files": ["a.rs"] }),
        ),
        (
            "kiln_touched",
            serde_json::json!({ "claim": claim_id, "files": ["a.rs"] }),
        ),
        (
            "kiln_touched",
            serde_json::json!({ "claim": claim_id, "fence": 1 }),
        ),
    ] {
        assert!(
            super::super::actions::resolve_request(tool, &args, "omp", &tracker).is_err(),
            "expected validation error for {tool} with {args}"
        );
    }
}

fn assert_json_request(
    req: super::super::actions::PreparedRequest,
    method: &str,
    path: &str,
    expected_body: &serde_json::Value,
) -> TestResult {
    let super::super::actions::PreparedRequest::Json(json_req) = req else {
        return Err("expected PreparedRequest::Json".into());
    };
    assert_eq!(json_req.method, method);
    assert_eq!(json_req.path, path);
    assert_eq!(json_req.body.as_ref(), Some(expected_body));
    Ok(())
}
