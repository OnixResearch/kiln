//! Live SSE pane stream authorization and observer tracking.

impl crate::gateway::core::Service {
    /// Shared broker for live `GET /v1/machines/{name}/windows/{pane}/stream` SSE sessions.
    #[must_use]
    pub fn pane_stream_broker(&self) -> std::sync::Arc<crate::pane_hub::PaneStreamBroker> {
        std::sync::Arc::clone(&self.pane_stream_broker)
    }

    /// Shared coalesced per-host pane cache.
    #[must_use]
    pub const fn pane_cache(&self) -> &crate::pane_hub::PaneCache {
        &self.pane_cache
    }

    /// Record or refresh an active observer for `(machine, pane_id)`.
    pub fn record_pane_observer(&self, machine: &str, pane_id: &str, principal: &str) {
        let now_ms = (self.clock)();
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _state = registry.record_observer(machine, pane_id, principal, now_ms);
        }
    }

    /// Authenticate, authorize (`PaneObserve`), validate query/target, and record
    /// observer presence for an async live `GET /v1/machines/{name}/windows/{pane}/stream`
    /// connection before opening the shared `hc attach` stream.
    ///
    /// # Errors
    /// Returns the exact HTTP error response (`400`, `401`, `403`, or `404`) when
    /// authentication, authorization, or target validation fails.
    pub fn authorize_pane_stream<E: From<crate::http::Response>>(
        &self,
        peer: std::net::IpAddr,
        request: &crate::http::Request,
        host: &str,
        pane_id: &str,
    ) -> Result<crate::gateway::core::AuthorizedPaneStream, E> {
        self.authorize_pane_stream_inner(peer, request, host, pane_id)
            .map_err(|err| E::from(err.into_response()))
    }

    fn authorize_pane_stream_inner(
        &self,
        peer: std::net::IpAddr,
        request: &crate::http::Request,
        host: &str,
        pane_id: &str,
    ) -> Result<crate::gateway::core::AuthorizedPaneStream, crate::gateway::core::ReplyErr> {
        let now_ms = (self.clock)();
        let principal = self.identify_stream_principal(peer, request, now_ms)?;
        if let Err((status, code, message)) = crate::gateway::core::catalog::match_rpc_endpoint(
            "GET",
            &request.path,
            request.query.as_deref(),
        ) {
            return Err(crate::gateway::core::err_reply(status, code, message));
        }
        self.authorize_principal(
            &principal,
            kiln_fleet_core::tokens::ApiTokenAction::PaneObserve,
            None,
        )?;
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
        let (history, connection_id) =
            crate::gateway::tty::parse_pane_stream_query(request.query.as_deref())?;
        let display = principal.display_name();
        if kiln_adapter_rex::is_rex_block_id(pane_id) {
            if let Ok(mut registry) = self.pane_leases.lock() {
                let _state = registry.record_observer(host, pane_id, &display, now_ms);
            }
            let attach_spec = match self.rex_client() {
                Some(rex) => rex.build_stream_spec(host, pane_id).map(|spec| {
                    crate::pane_hub::PaneAttachSpec {
                        executable: spec.executable,
                        args: spec.args,
                        env: spec.env,
                    }
                }),
                None => Err("Rex is not attached on this coordinator".to_owned()),
            };
            return Ok(crate::gateway::core::AuthorizedPaneStream {
                connection_id: connection_id.unwrap_or_else(|| {
                    kiln_fleet_core::wire_types::HC_CONNECTION_ALL_ID.to_owned()
                }),
                principal: display,
                machine: host.to_owned(),
                pane_id: pane_id.to_owned(),
                attach_spec,
            });
        }
        let resolved = self
            .hc_connections
            .resolve_for(connection_id.as_deref(), &principal, self.herdr_client())
            .map_err(crate::gateway::core::diag::mappers::hc_connection_error_response)?;
        if let Ok(mut registry) = self.pane_leases.lock() {
            let _state = registry.record_observer(host, pane_id, &display, now_ms);
        }
        let configured_machines = self.config.machines();
        let attach_spec = resolved.build_attach_spec(
            host,
            pane_id,
            history,
            &self.config.machine,
            &configured_machines,
        );
        Ok(crate::gateway::core::AuthorizedPaneStream {
            connection_id: resolved.connection_id,
            principal: display,
            machine: host.to_owned(),
            pane_id: pane_id.to_owned(),
            attach_spec,
        })
    }

    fn identify_stream_principal(
        &self,
        peer: std::net::IpAddr,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::multi_user::PrincipalIdentity, crate::gateway::core::ReplyErr>
    {
        let transport = crate::identity::TransportPeerContext::tcp(peer);
        if !self.identity.transport_policy().allows_tailscale()
            && transport.verified_iroh_peer.is_none()
            && !peer.to_canonical().is_loopback()
        {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_peer",
                kiln_fleet_core::iroh_peer::PeerAuthRejection::TailscaleDisallowedByPolicy
                    .to_string(),
            ));
        }
        match self
            .identity
            .identify_transport_principal(transport, request, now_ms)
        {
            Ok(peer_principal) => self.resolve_principal_boxed(
                &peer_principal.machine,
                peer_principal.user_login.as_deref(),
                request,
                now_ms,
            ),
            Err(error) => {
                let has_iroh_header = request
                    .header(kiln_fleet_core::iroh_peer::HEADER_IROH_ENDPOINT_ID)
                    .is_some();
                let allow_bearer_fallback = self.identity.transport_policy().allows_tailscale()
                    && !has_iroh_header
                    && request.bearer_token().is_some();
                if allow_bearer_fallback {
                    self.resolve_principal_boxed("", None, request, now_ms)
                } else {
                    Err(crate::gateway::core::err_reply(403, "fleet_peer", error))
                }
            }
        }
    }
}
