//! Authenticated HTTP route for live Egglog semantic-merge and workflow
//! equivalence verification (`POST /api/verify/egglog`).

use kiln_adapter_egglog::{
    SaturationBounds, check_json_semantic_merge, check_workflow_equivalence,
};
use serde::Deserialize;
use serde_json::Value;

use crate::engine::ApiResponse;

/// Route path handled by this module.
pub const ROUTE: &str = "/api/verify/egglog";
/// Maximum request body accepted by `POST /api/verify/egglog` (`64 KiB`).
pub const MAX_BODY_BYTES: usize = 65_536;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum VerifyEgglogRequest {
    WorkflowEquivalence {
        old: Value,
        new: Value,
        #[serde(default)]
        max_rounds: Option<usize>,
    },
    SemanticMerge {
        base: Value,
        variant_a: Value,
        variant_b: Value,
        candidate: Value,
        #[serde(default)]
        max_rounds: Option<usize>,
    },
}

/// Handle `POST /api/verify/egglog`.
#[must_use]
pub fn response(method: &str, body: &[u8]) -> ApiResponse {
    if method != "POST" {
        return json_response(405, serde_json::json!({ "error": "method_not_allowed" }));
    }
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return json_response(
            400,
            serde_json::json!({ "error": "invalid_body_size", "max_bytes": MAX_BODY_BYTES }),
        );
    }
    let req: VerifyEgglogRequest = match serde_json::from_slice(body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return json_response(
                400,
                serde_json::json!({ "error": "invalid_request", "detail": error.to_string() }),
            );
        }
    };
    let bounds_for = |max_rounds: Option<usize>| {
        let mut bounds = SaturationBounds::default();
        if let Some(r) = max_rounds {
            bounds.max_rounds = r.min(64);
        }
        bounds
    };
    let receipt = match req {
        VerifyEgglogRequest::WorkflowEquivalence {
            old,
            new,
            max_rounds,
        } => check_workflow_equivalence(&old, &new, bounds_for(max_rounds)),
        VerifyEgglogRequest::SemanticMerge {
            base,
            variant_a,
            variant_b,
            candidate,
            max_rounds,
        } => check_json_semantic_merge(
            &base,
            &variant_a,
            &variant_b,
            &candidate,
            bounds_for(max_rounds),
        ),
    };
    json_response(200, serde_json::json!({ "receipt": receipt }))
}

fn json_response(status: u16, payload: Value) -> ApiResponse {
    ApiResponse {
        status,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_workflow_equivalence_and_semantic_merge_and_rejects_bad_inputs() {
        assert_eq!(response("GET", b"{}").status, 405);
        assert_eq!(response("POST", b"").status, 400);
        assert_eq!(response("POST", b"not json").status, 400);

        let wf_body = serde_json::json!({
            "mode": "workflow_equivalence",
            "old": { "depends_on": ["a", "b"] },
            "new": { "depends_on": ["b", "a", "b"] }
        })
        .to_string();
        let wf_resp = response("POST", wf_body.as_bytes());
        assert_eq!(wf_resp.status, 200);
        let parsed: Value = serde_json::from_slice(&wf_resp.body).unwrap_or_default();
        assert_eq!(parsed["receipt"]["verdict"], "verified");

        let merge_body = serde_json::json!({
            "mode": "semantic_merge",
            "base": { "k": 1 },
            "variant_a": { "k": 2 },
            "variant_b": { "k": 3 },
            "candidate": { "k": 2 }
        })
        .to_string();
        let merge_resp = response("POST", merge_body.as_bytes());
        assert_eq!(merge_resp.status, 200);
        let parsed_merge: Value = serde_json::from_slice(&merge_resp.body).unwrap_or_default();
        assert_eq!(parsed_merge["receipt"]["verdict"], "counterexample");
    }
}
