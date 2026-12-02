//! Herdr connection profile listing, registration, removal, and host resolution.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn window_host_for(
        &self,
        host: &str,
        connection_id: Option<&str>,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<
        (
            crate::hc_connections::ResolvedHcConnection,
            crate::hc_connections::ScopedHcClient,
        ),
        crate::gateway::core::ReplyErr,
    > {
        let resolved = self
            .hc_connections
            .resolve_for(connection_id, principal, self.herdr_client())
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        let configured_machines = self.config.machines();
        let client = resolved
            .client_for_host(host, &self.config.machine, &configured_machines)
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        Ok((resolved, client))
    }

    pub(in crate::gateway) fn list_hc_connections(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        let resp = self
            .hc_connections
            .list_for(principal, self.herdr_client().as_ref())
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        let payload = serde_json::json!(resp);
        let etag = crate::gateway::core::diag::compute_json_etag("hc", resp.rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn register_hc_connection(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRegisterRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let (profile, rv) = self
            .hc_connections
            .register(&parsed, principal, self.herdr_client().as_ref(), now_ms)
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        self.pane_cache.invalidate_connection(&profile.id);
        let actor = principal.display_name();
        crate::log::info(
            "api.hc_connection_registered",
            serde_json::json!({
                "actor": actor,
                "id": profile.id,
                "owner": profile.owner,
                "rv": rv,
            }),
        );
        Ok(crate::http::Response::new(201, serde_json::json!(profile)))
    }

    pub(in crate::gateway) fn remove_hc_connection(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRemoveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let (removed_id, rv) = self
            .hc_connections
            .remove(&parsed, principal)
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        self.pane_cache.invalidate_connection(&removed_id);
        let actor = principal.display_name();
        crate::log::info(
            "api.hc_connection_removed",
            serde_json::json!({
                "actor": actor,
                "id": removed_id,
                "rv": rv,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "id": removed_id,
                "rv": rv,
                "outcome": "removed",
            }),
        ))
    }
}
