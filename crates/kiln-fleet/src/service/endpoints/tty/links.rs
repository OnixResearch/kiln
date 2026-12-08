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

    pub(in crate::gateway) fn precheck_hc_connection_register(
        &self,
        body: &[u8],
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRegisterRequest =
            crate::gateway::core::diag::parse_body(body)?;
        if let Some(ref id) = parsed.id {
            self.hc_connections
                .check_static_conflict(id.as_str())
                .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        }
        Ok(())
    }

    pub(in crate::gateway) fn precheck_hc_connection_remove(
        &self,
        body: &[u8],
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRemoveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.hc_connections
            .check_static_conflict(parsed.id.as_str())
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        Ok(())
    }

    pub(in crate::gateway) fn register_hc_connection(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.register_hc_connection_inner(principal, body, now_ms, true)
    }

    pub(in crate::gateway) fn register_hc_connection_replicated(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.register_hc_connection_inner(principal, body, now_ms, false)
    }

    fn register_hc_connection_inner(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
        check_static: bool,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRegisterRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let (profile, rv) = if check_static {
            self.hc_connections
                .register(&parsed, principal, self.herdr_client().as_ref(), now_ms)
        } else {
            self.hc_connections.register_replicated(
                &parsed,
                principal,
                self.herdr_client().as_ref(),
                now_ms,
            )
        }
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
        self.remove_hc_connection_inner(principal, body, true)
    }

    pub(in crate::gateway) fn remove_hc_connection_replicated(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        self.remove_hc_connection_inner(principal, body, false)
    }

    fn remove_hc_connection_inner(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        check_static: bool,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::HcConnectionRemoveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let (removed_id, rv) = if check_static {
            self.hc_connections.remove(&parsed, principal)
        } else {
            self.hc_connections.remove_replicated(&parsed, principal)
        }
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
