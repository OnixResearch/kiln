//! Live, foreign, and expired fleet claim listing handler (`GET /v1/claims`).

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn list_claims(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let include = crate::controls::parse_claims_query(query)
            .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
        let mut pool = self.open("GET /v1/claims")?;
        let state = crate::gateway::core::checked_out_mut(&mut pool)?
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let claims: Vec<_> = state.claims.live(now_ms).cloned().collect();
        let mut payload = serde_json::json!({ "claims": claims });
        if include.foreign {
            let (foreign_claims, foreign_mirror) = self.project_foreign_mirror(now_ms);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "foreign_claims".to_owned(),
                    serde_json::Value::Array(foreign_claims),
                );
                obj.insert("foreign_mirror".to_owned(), foreign_mirror);
            }
        }
        if include.expired {
            let (expired_claims, is_expired_truncated) = crate::controls::select_expired_claims(
                &state.claims.claims,
                now_ms,
                crate::controls::MAX_EXPIRED_CLAIMS,
            );
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "expired_claims".to_owned(),
                    serde_json::json!(expired_claims),
                );
                obj.insert(
                    "expired_truncated".to_owned(),
                    serde_json::json!(is_expired_truncated),
                );
            }
        }
        Ok(crate::http::Response::new(200, payload))
    }

    fn project_foreign_mirror(&self, now_ms: u64) -> (Vec<serde_json::Value>, serde_json::Value) {
        match &self.swarm {
            Some(swarm) => match swarm.foreign(now_ms) {
                Ok(rows) => (
                    rows.iter()
                        .map(|claim| crate::controls::project_foreign_claim(claim, now_ms))
                        .collect::<Vec<_>>(),
                    serde_json::json!({
                        "configured": true,
                        "status": "ok",
                        "error": null,
                    }),
                ),
                Err(error) => (
                    Vec::new(),
                    serde_json::json!({
                        "configured": true,
                        "status": "unavailable",
                        "error": error,
                    }),
                ),
            },
            None => (
                Vec::new(),
                serde_json::json!({
                    "configured": false,
                    "status": "unconfigured",
                    "error": null,
                }),
            ),
        }
    }
}
