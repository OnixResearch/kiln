//! Interactive terminal window control endpoints (text, keys, interrupt)
//! routed to either Herdr (`kiln-adapter-herdr`) or Rex (`kiln-adapter-rex`).

#[derive(Clone, Copy)]
struct WindowInputContext<'a> {
    principal: &'a kiln_fleet_core::multi_user::PrincipalIdentity,
    host: &'a str,
    pane_id: &'a str,
    request: &'a crate::http::Request,
    now_ms: u64,
}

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

    fn execute_window_input<Req>(
        &self,
        ctx: WindowInputContext<'_>,
        validate_herdr: impl FnOnce(&Req) -> Result<(), kiln_adapter_herdr::HerdrFailure>,
        send_herdr: impl FnOnce(
            &crate::hc_connections::ScopedHcClient,
            &Req,
        ) -> Result<(), kiln_adapter_herdr::HerdrFailure>,
        validate_rex: impl FnOnce(&Req) -> Result<(), String>,
        send_rex: impl FnOnce(
            &kiln_adapter_rex::RexClient,
            &Req,
        ) -> Result<(), kiln_adapter_rex::RexFailure>,
    ) -> Result<(String, Req), crate::gateway::core::ReplyErr>
    where
        Req: serde::de::DeserializeOwned,
    {
        let (connection_id, target) = self.validate_window_control_target(
            ctx.principal,
            ctx.host,
            ctx.pane_id,
            ctx.request.query.as_deref(),
        )?;
        let body: Req = crate::gateway::core::diag::parse_body(&ctx.request.body)?;
        match target {
            WindowControlTarget::Herdr(herdr) => {
                if let Err(failure) = validate_herdr(&body) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        failure.detail,
                    ));
                }
                self.check_pane_floor_control(ctx.principal, ctx.host, ctx.pane_id, ctx.now_ms)?;
                send_herdr(&herdr, &body)
                    .map_err(crate::gateway::core::diag::html::window_control_error)?;
            }
            WindowControlTarget::Rex(rex) => {
                if let Err(msg) = validate_rex(&body) {
                    return Err(crate::gateway::core::err_reply(
                        400,
                        "fleet_herdr_window_invalid",
                        msg,
                    ));
                }
                self.check_pane_floor_control(ctx.principal, ctx.host, ctx.pane_id, ctx.now_ms)?;
                send_rex(&rex, &body)
                    .map_err(crate::gateway::core::diag::html::rex_control_error)?;
            }
        }
        self.pane_cache.invalidate_for(&connection_id, ctx.host);
        Ok((connection_id, body))
    }

    fn log_and_reply_window_input(
        ctx: WindowInputContext<'_>,
        connection_id: &str,
        event: &str,
        metric: (&str, usize),
        reply: (&str, serde_json::Value),
    ) -> crate::gateway::core::Handled {
        crate::log::info(
            event,
            serde_json::json!({
                "actor": ctx.principal.display_name(),
                "connection": connection_id,
                "machine": ctx.host,
                "pane_id": ctx.pane_id,
                metric.0: metric.1,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": ctx.host,
                "pane_id": ctx.pane_id,
                reply.0: reply.1,
            }),
        ))
    }

    pub(in crate::gateway) fn send_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let ctx = WindowInputContext {
            principal,
            host,
            pane_id,
            request,
            now_ms,
        };
        let (connection_id, body) = self
            .execute_window_input::<kiln_fleet_core::wire_types::WindowSendTextRequest>(
                ctx,
                |body| kiln_adapter_herdr::hc::validate_window_text(&body.text),
                |herdr, body| herdr.send_window_text(host, pane_id, &body.text),
                |body| kiln_adapter_rex::validate_rex_text(&body.text),
                |rex, body| rex.send_block_text(host, pane_id, &body.text),
            )?;
        Self::log_and_reply_window_input(
            ctx,
            &connection_id,
            "api.herdr_window_sent",
            ("bytes", body.text.len()),
            ("sent", serde_json::json!(true)),
        )
    }

    pub(in crate::gateway) fn keys_herdr_window(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        host: &str,
        pane_id: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let ctx = WindowInputContext {
            principal,
            host,
            pane_id,
            request,
            now_ms,
        };
        let (connection_id, body) = self
            .execute_window_input::<kiln_fleet_core::wire_types::WindowSendKeysRequest>(
                ctx,
                |body| kiln_adapter_herdr::hc::validate_window_keys(&body.keys),
                |herdr, body| herdr.send_window_keys(host, pane_id, &body.keys),
                |body| kiln_adapter_rex::validate_rex_keys(&body.keys),
                |rex, body| rex.send_block_keys(host, pane_id, &body.keys),
            )?;
        let count = body.keys.len();
        Self::log_and_reply_window_input(
            ctx,
            &connection_id,
            "api.herdr_window_keys",
            ("count", count),
            ("keys", serde_json::json!(body.keys)),
        )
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
