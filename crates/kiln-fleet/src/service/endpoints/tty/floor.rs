//! Pane floor-control lease endpoints and synchronous SSE stream fallback.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn validate_pane_host_and_id(
        &self,
        host: &str,
        pane_id: &str,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if !crate::config::machine_label(host) || !self.config.machines().contains(host) {
            return Err(crate::gateway::core::err_reply(
                404,
                "fleet_herdr_host_unknown",
                "host is not configured for Herdr windows",
            ));
        }
        if kiln_fleet_core::wire_types::PaneHandle::parse(pane_id).is_err() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        Ok(())
    }

    pub(in crate::gateway) fn pane_control_get(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneObserve,
            None,
        )?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!(registry.state(host, pane_id, now_ms)),
        ))
    }

    pub(in crate::gateway) fn pane_control_acquire(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneControl,
            None,
        )?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let parsed: kiln_fleet_core::wire_types::PaneControlAcquireRequest =
            if body.trim_ascii().is_empty() {
                kiln_fleet_core::wire_types::PaneControlAcquireRequest {
                    ttl_ms: None,
                    force: false,
                }
            } else {
                crate::gateway::core::diag::parse_body(body)?
            };
        if parsed.force && !principal.is_admin() {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_pane_force_admin",
                "only an admin may force-acquire pane control",
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let state = registry
            .acquire(&kiln_fleet_core::multi_user::PaneLeaseAcquireInput {
                machine: host,
                pane_id,
                principal: &actor,
                holder_machine: &principal.machine,
                ttl_ms: parsed.ttl_ms,
                force_admin: parsed.force && principal.is_admin(),
                now_ms,
            })
            .map_err(|conflict| {
                crate::gateway::core::diag::mappers::pane_conflict_response(&conflict)
            })?;
        crate::log::info(
            "api.pane_control_acquired",
            serde_json::json!({
                "actor": actor,
                "machine": host,
                "pane_id": pane_id,
                "fence": state.fence,
                "force": parsed.force,
            }),
        );
        Ok(crate::http::Response::new(200, serde_json::json!(state)))
    }

    pub(in crate::gateway) fn pane_control_release(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneControl,
            None,
        )?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let parsed: kiln_fleet_core::wire_types::PaneControlReleaseRequest =
            if body.trim_ascii().is_empty() {
                kiln_fleet_core::wire_types::PaneControlReleaseRequest { force: false }
            } else {
                crate::gateway::core::diag::parse_body(body)?
            };
        if parsed.force && !principal.is_admin() {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_pane_force_admin",
                "only an admin may force-release pane control",
            ));
        }
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        let state = registry
            .release(
                host,
                pane_id,
                &actor,
                parsed.force && principal.is_admin(),
                now_ms,
            )
            .map_err(|conflict| {
                crate::gateway::core::diag::mappers::pane_conflict_response(&conflict)
            })?;
        crate::log::info(
            "api.pane_control_released",
            serde_json::json!({
                "actor": actor,
                "machine": host,
                "pane_id": pane_id,
                "force": parsed.force,
            }),
        );
        Ok(crate::http::Response::new(200, serde_json::json!(state)))
    }

    pub(in crate::gateway) fn pane_stream_sync_fallback(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneObserve,
            None,
        )?;
        self.validate_pane_host_and_id(host, pane_id)?;
        let (_history, connection_id) = super::parse_pane_stream_query(request.query.as_deref())?;
        let _resolved = self
            .hc_connections
            .resolve_for(connection_id.as_deref(), principal, self.herdr_client())
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        let actor = principal.display_name();
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _state = registry.record_observer(host, pane_id, &actor, now_ms);
        }
        let data = crate::pane_hub::format_fallback_sse_data(
            "live PTY streaming requires the async HTTP server; fall back to snapshot polling",
        );
        Ok(crate::http::Response::sse(format!(
            "event: fallback\ndata: {data}\n\n"
        )))
    }
}
