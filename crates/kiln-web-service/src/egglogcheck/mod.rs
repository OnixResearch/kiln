//! Authenticated HTTP route for live Egglog semantic-merge and workflow
//! equivalence verification (`POST /api/verify/egglog`).

/// Route path handled by this module.
pub const ROUTE: &str = "/api/verify/egglog";
/// Maximum request body accepted by `POST /api/verify/egglog` (`64 KiB`).
pub const MAX_BODY_BYTES: usize = 65_536;
const MAX_REQUESTED_ROUNDS: usize = 64;

const fn default_max_rounds() -> Option<usize> {
    None
}

#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum VerifyEgglogRequest {
    WorkflowEquivalence {
        old: serde_json::Value,
        new: serde_json::Value,
        #[serde(default = "default_max_rounds")]
        max_rounds: Option<usize>,
    },
    SemanticMerge {
        base: serde_json::Value,
        variant_a: serde_json::Value,
        variant_b: serde_json::Value,
        candidate: serde_json::Value,
        #[serde(default = "default_max_rounds")]
        max_rounds: Option<usize>,
    },
}

/// Handle `POST /api/verify/egglog`.
#[must_use]
pub fn response(method: &str, body: &[u8]) -> crate::engine::ApiResponse {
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
    let bounds_for = |max_rounds: Option<usize>| kiln_adapter_egglog::SaturationBounds {
        max_rounds: max_rounds.map_or(kiln_adapter_egglog::DEFAULT_MAX_ROUNDS, |rounds| {
            rounds.min(MAX_REQUESTED_ROUNDS)
        }),
        max_enodes: kiln_adapter_egglog::DEFAULT_MAX_ENODES,
        max_eclasses: kiln_adapter_egglog::DEFAULT_MAX_ECLASSES,
    };
    let receipt = match req {
        VerifyEgglogRequest::WorkflowEquivalence {
            old,
            new,
            max_rounds,
        } => kiln_adapter_egglog::check_workflow_equivalence(&old, &new, bounds_for(max_rounds)),
        VerifyEgglogRequest::SemanticMerge {
            base,
            variant_a,
            variant_b,
            candidate,
            max_rounds,
        } => kiln_adapter_egglog::check_json_semantic_merge(
            &base,
            &variant_a,
            &variant_b,
            &candidate,
            bounds_for(max_rounds),
        ),
    };
    json_response(200, serde_json::json!({ "receipt": receipt }))
}

fn json_response(status: u16, payload: serde_json::Value) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn verifies_workflow_equivalence_and_semantic_merge_and_rejects_bad_inputs()
    -> Result<(), serde_json::Error> {
        assert_eq!(super::response("GET", b"{}").status, 405);
        assert_eq!(super::response("POST", b"").status, 400);
        assert_eq!(super::response("POST", b"not json").status, 400);

        let wf_body = serde_json::json!({
            "mode": "workflow_equivalence",
            "old": { "depends_on": ["a", "b"] },
            "new": { "depends_on": ["b", "a", "b"] }
        })
        .to_string();
        let wf_resp = super::response("POST", wf_body.as_bytes());
        assert_eq!(wf_resp.status, 200);
        let parsed: serde_json::Value = serde_json::from_slice(&wf_resp.body)?;
        assert_eq!(
            parsed.pointer("/receipt/verdict"),
            Some(&serde_json::json!("verified"))
        );

        let merge_body = serde_json::json!({
            "mode": "semantic_merge",
            "base": { "k": 1 },
            "variant_a": { "k": 2 },
            "variant_b": { "k": 3 },
            "candidate": { "k": 2 }
        })
        .to_string();
        let merge_resp = super::response("POST", merge_body.as_bytes());
        assert_eq!(merge_resp.status, 200);
        let parsed_merge: serde_json::Value = serde_json::from_slice(&merge_resp.body)?;
        assert_eq!(
            parsed_merge.pointer("/receipt/verdict"),
            Some(&serde_json::json!("counterexample"))
        );
        Ok(())
    }
}
