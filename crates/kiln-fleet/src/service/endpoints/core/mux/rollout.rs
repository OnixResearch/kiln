//! Stateless fleet rollout planning HTTP endpoints:
//! `POST /v1/fleet/speculative-plan` and `POST /v1/fleet/canary-plan`.
//!
//! Both routes are read-only deterministic planners that reuse the exact pure
//! evaluators in [`crate::service::cmd::decode::rollout_plan`] and pass through
//! standard `/v1/*` peer/token authentication and `ReadFleet` RBAC preflight.

impl crate::gateway::core::Service {
    /// Dispatch `POST /v1/fleet/{speculative-plan,canary-plan}` ahead of
    /// `dispatch_v1` (whose match arms map 1:1 to `FLEET_RPC_REGISTRY`).
    ///
    /// Returns `None` for any path that is not a fleet rollout planning route.
    pub(super) fn dispatch_rollout_plan(
        &self,
        method: &str,
        rest: &str,
        c: &super::DispatchCtx<'_>,
    ) -> Option<crate::http::Response> {
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let ["fleet", route @ ("speculative-plan" | "canary-plan")] = segments.as_slice() else {
            return None;
        };
        if method != "POST" {
            return Some(crate::http::Response::error(
                405,
                "fleet_method",
                "method not allowed on this route",
            ));
        }
        if c.request.query.is_some() {
            return Some(crate::http::Response::error(
                400,
                "fleet_query",
                format!("POST /v1/fleet/{route} does not accept query parameters"),
            ));
        }
        let body = &c.request.body;
        let outcome = match *route {
            "speculative-plan" => {
                crate::service::cmd::decode::rollout_plan::evaluate_speculative_plan_http(body)
            }
            _ => crate::service::cmd::decode::rollout_plan::evaluate_canary_plan_http(body),
        };
        Some(match outcome {
            Ok(payload) => crate::http::Response::new(200, payload),
            Err(error) => crate::http::Response::new(error.status, error.body),
        })
    }
}
