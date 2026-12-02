#[derive(serde::Deserialize)]
struct EvaluateRequest {
    verb: kiln_ui_core::safety::Verb,
    #[serde(default = "default_one")]
    selected_count: usize,
    #[serde(default = "default_no_outcome")]
    run_outcome: Option<kiln_ui_core::safety::RunOutcome>,
    #[serde(default = "default_zero_u64")]
    snapshot_age_ms: u64,
}

const fn default_one() -> usize {
    1
}

const fn default_no_outcome() -> Option<kiln_ui_core::safety::RunOutcome> {
    None
}

const fn default_zero_u64() -> u64 {
    0
}

/// Evaluate an operator verb against `kiln-ui-core`'s 4-tier safety ladder,
/// multi-select batch whitelist, `Unknown` run fail-closed guard, and 30s
/// freshness window.
#[must_use]
pub fn evaluate_response(method: &str, body: &[u8]) -> crate::engine::ApiResponse {
    if method != "POST" {
        return crate::cockpit::core::util::json_response(
            405,
            serde_json::json!({ "error": "method_not_allowed" }),
        );
    }
    let max_bytes = crate::cockpit::core::constants::MAX_BODY_BYTES;
    if body.is_empty() || body.len() > max_bytes {
        return crate::cockpit::core::util::json_response(
            400,
            serde_json::json!({ "error": "invalid_body_size", "max_bytes": max_bytes }),
        );
    }
    let req: EvaluateRequest = match serde_json::from_slice(body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return crate::cockpit::core::util::json_response(
                400,
                serde_json::json!({ "error": "invalid_request", "detail": error.to_string() }),
            );
        }
    };
    evaluate_admitted_request(&req)
}

fn evaluate_admitted_request(req: &EvaluateRequest) -> crate::engine::ApiResponse {
    let freshness_ms = kiln_ui_core::safety::CONTROL_FRESHNESS_MS;
    if !req.verb.is_read_only() && req.snapshot_age_ms > freshness_ms {
        return crate::cockpit::core::util::json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": req.verb.effective_tier(req.selected_count),
                "block_reason": "stale_snapshot",
                "freshness_limit_ms": freshness_ms,
            }),
        );
    }
    let Some(tier) = req.verb.effective_tier(req.selected_count) else {
        return crate::cockpit::core::util::json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": null,
                "block_reason": "forbidden_on_multi_select",
                "freshness_limit_ms": freshness_ms,
            }),
        );
    };
    if let Some(outcome) = req.run_outcome
        && let Err(reason) = kiln_ui_core::safety::check_run_verb(outcome, req.verb)
    {
        return crate::cockpit::core::util::json_response(
            200,
            serde_json::json!({
                "allowed": false,
                "safety_tier": tier,
                "block_reason": reason,
                "freshness_limit_ms": freshness_ms,
            }),
        );
    }
    crate::cockpit::core::util::json_response(
        200,
        serde_json::json!({
            "allowed": true,
            "safety_tier": tier,
            "block_reason": null,
            "freshness_limit_ms": freshness_ms,
        }),
    )
}
