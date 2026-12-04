//! Interactive terminal window control endpoints (text, keys, interrupt)
//! routed to either Herdr (`kiln-adapter-herdr`) or Rex (`kiln-adapter-rex`).

pub(in crate::gateway) enum WindowControlTarget {
    Herdr(crate::hc_connections::ScopedHcClient),
    Rex(kiln_adapter_rex::RexClient),
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn validate_window_control_target(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        query: Option<&str>,
    ) -> Result<(String, WindowControlTarget), crate::gateway::core::ReplyErr> {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneControl,
            None,
        )?;
        let connection_id = super::parse_optional_connection_query(query)?;
        if kiln_fleet_core::wire_types::PaneHandle::parse(pane_id).is_err() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_herdr_window_invalid",
                "invalid native pane ID",
            ));
        }
        if kiln_adapter_rex::is_rex_block_id(pane_id) {
            if !crate::config::machine_label(host) || !self.config.machines().contains(host) {
                return Err(crate::gateway::core::err_reply(
                    404,
                    "fleet_herdr_host_unknown",
                    "host is not configured in fleet",
                ));
            }
            let Some(rex) = self.rex_client() else {
                return Err(crate::gateway::core::err_reply(
                    503,
                    "fleet_rex_unavailable",
                    "Rex is not attached on this coordinator",
                ));
            };
            return Ok((
                connection_id.unwrap_or_else(|| {
                    kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned()
                }),
                WindowControlTarget::Rex(rex),
            ));
        }
        let (resolved, client) = self.window_host_for(host, connection_id.as_deref(), principal)?;
        Ok((resolved.connection_id, WindowControlTarget::Herdr(client)))
    }

    pub(in crate::gateway) fn check_pane_floor_control(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        now_ms: u64,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let actor = principal.display_name();
        let mut registry = self.pane_leases.lock().map_err(|_| {
            crate::gateway::core::err_reply(
                500,
                "fleet_pane_lease_lock",
                "pane lease registry lock is poisoned",
            )
        })?;
        registry
            .check_control(host, pane_id, &actor, &principal.machine, now_ms)
            .map(|_| ())
            .map_err(|conflict| {
                crate::gateway::core::diag::mappers::pane_conflict_response(&conflict).into()
            })
    }

    pub(in crate::gateway) fn send_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (connection_id, target) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        let body: kiln_fleet_core::wire_types::WindowSendTextRequest =
            crate::gateway::core::diag::parse_body(&request.body)?;
        match target {
            WindowControlTarget::Herdr(herdr) => {
                if let Err(failure) = kiln_adapter_herdr::hc::validate_window_text(&body.text) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        failure.detail,
                    ));
                }
                self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
                herdr
                    .send_window_text(host, pane_id, &body.text)
                    .map_err(crate::gateway::core::diag::html::window_control_error)?;
            }
            WindowControlTarget::Rex(rex) => {
                if let Err(msg) = kiln_adapter_rex::validate_rex_text(&body.text) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        msg,
                    ));
                }
                self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
                rex.send_block_text(host, pane_id, &body.text)
                    .map_err(crate::gateway::core::diag::html::rex_control_error)?;
            }
        }
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        crate::log::info(
            "api.herdr_window_sent",
            serde_json::json!({
                "actor": actor,
                "connection": connection_id,
                "machine": host,
                "pane_id": pane_id,
                "bytes": body.text.len(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": host,
                "pane_id": pane_id,
                "sent": true,
            }),
        ))
    }

    pub(in crate::gateway) fn keys_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (connection_id, target) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        let body: kiln_fleet_core::wire_types::WindowSendKeysRequest =
            crate::gateway::core::diag::parse_body(&request.body)?;
        match target {
            WindowControlTarget::Herdr(herdr) => {
                if let Err(failure) = kiln_adapter_herdr::hc::validate_window_keys(&body.keys) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        failure.detail,
                    ));
                }
                self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
                herdr
                    .send_window_keys(host, pane_id, &body.keys)
                    .map_err(crate::gateway::core::diag::html::window_control_error)?;
            }
            WindowControlTarget::Rex(rex) => {
                if let Err(msg) = kiln_adapter_rex::validate_rex_keys(&body.keys) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        msg,
                    ));
                }
                self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
                rex.send_block_keys(host, pane_id, &body.keys)
                    .map_err(crate::gateway::core::diag::html::rex_control_error)?;
            }
        }
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        crate::log::info(
            "api.herdr_window_keys",
            serde_json::json!({
                "actor": actor,
                "connection": connection_id,
                "machine": host,
                "pane_id": pane_id,
                "count": body.keys.len(),
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": host,
                "pane_id": pane_id,
                "keys": body.keys,
            }),
        ))
    }

    pub(in crate::gateway) fn interrupt_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (connection_id, target) = self.validate_window_control_target(
            principal,
            host,
            pane_id,
            request.query.as_deref(),
        )?;
        if !request.body.is_empty()
            && !matches!(
                crate::gateway::core::diag::parse_body::<serde_json::Value>(&request.body)?,
                serde_json::Value::Object(fields) if fields.is_empty()
            )
        {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_body",
                "interrupt expects an empty JSON object",
            ));
        }
        self.check_pane_floor_control(principal, host, pane_id, now_ms)?;
        match target {
            WindowControlTarget::Herdr(herdr) => herdr
                .interrupt_window(host, pane_id)
                .map_err(crate::gateway::core::diag::html::window_control_error)?,
            WindowControlTarget::Rex(rex) => rex
                .interrupt_block(host, pane_id)
                .map_err(crate::gateway::core::diag::html::rex_control_error)?,
        }
        self.pane_cache.invalidate_for(&connection_id, host);
        let actor = principal.display_name();
        crate::log::info(
            "api.herdr_window_interrupted",
            serde_json::json!({
                "actor": actor,
                "connection": connection_id,
                "machine": host,
                "pane_id": pane_id,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": host,
                "pane_id": pane_id,
                "interrupted": true,
            }),
        ))
    }
}
