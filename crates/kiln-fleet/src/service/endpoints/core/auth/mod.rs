//! Request entry, peer/token principal resolution, and caller authorization checks.

pub(in crate::gateway) mod stream;

use std::borrow::ToOwned;

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.api]
    /// Authenticate a plain TCP peer, resolve its
    /// [`kiln_fleet_core::multi_user::PrincipalIdentity`], then route.
    ///
    /// Plain TCP ingress NEVER carries a verified Iroh peer identity
    /// (`verified_iroh_peer: None`); any inbound `x-iroh-endpoint-id` header is
    /// rejected fail-closed.
    #[must_use]
    pub fn handle(
        &self,
        peer: std::net::IpAddr,
        request: &crate::http::Request,
    ) -> crate::http::Response {
        self.handle_with_transport(crate::identity::TransportPeerContext::tcp(peer), request)
    }

    /// Authenticate a peer from out-of-band verified transport context
    /// ([`crate::identity::TransportPeerContext`]), resolve its
    /// [`kiln_fleet_core::multi_user::PrincipalIdentity`], then route.
    #[must_use]
    pub fn handle_with_transport(
        &self,
        transport: crate::identity::TransportPeerContext,
        request: &crate::http::Request,
    ) -> crate::http::Response {
        let peer = transport.peer_ip;
        if matches!(
            request.path.as_str(),
            "/.well-known/openid-configuration" | "/.well-known/jwks.json" | "/jwks.json"
        ) {
            return self.handle_well_known(request);
        }
        let now_ms = (self.clock)();
        if !self.identity.transport_policy().allows_tailscale()
            && transport.verified_iroh_peer.is_none()
            && !peer.to_canonical().is_loopback()
        {
            let reason = kiln_fleet_core::iroh_peer::PeerAuthRejection::TailscaleDisallowedByPolicy
                .to_string();
            crate::log::warn(
                "api.refused_peer",
                serde_json::json!({ "peer": peer.to_string(), "reason": reason }),
            );
            return crate::http::Response::error(403, "fleet_peer", reason);
        }
        if crate::orchestrate::plane::cluster::forward::has_any_forward_header(request) {
            return match crate::orchestrate::plane::cluster::forward::verify_forwarded_request(
                self.cluster(),
                request,
                now_ms,
            ) {
                Ok(verified) => {
                    if verified.peer_machine.is_empty() && request.bearer_token().is_none() {
                        crate::log::warn(
                            "api.refused_peer",
                            serde_json::json!({
                                "peer": peer.to_string(),
                                "reason": "forwarded request carries neither peer machine nor bearer token",
                            }),
                        );
                        return crate::http::Response::error(
                            403,
                            "fleet_peer",
                            "forwarded request carries neither peer machine nor bearer token",
                        );
                    }
                    self.route_after_peer_auth(
                        peer,
                        &verified.peer_machine,
                        verified.peer_user_login.as_deref(),
                        request,
                        now_ms,
                    )
                }
                Err(reason) => {
                    crate::log::warn(
                        "cluster.forward_rejected",
                        serde_json::json!({
                            "peer": peer.to_string(),
                            "path": request.path,
                            "reason": reason,
                        }),
                    );
                    crate::http::Response::error(403, "fleet_cluster_forward_auth", reason)
                }
            };
        }
        match self
            .identity
            .identify_transport_principal(transport, request, now_ms)
        {
            Ok(peer_principal) => self.route_after_peer_auth(
                peer,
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
                    && transport.verified_iroh_peer.is_none()
                    && !has_iroh_header
                    && request.bearer_token().is_some();
                if allow_bearer_fallback {
                    self.route_after_peer_auth(peer, "", None, request, now_ms)
                } else {
                    crate::log::warn(
                        "api.refused_peer",
                        serde_json::json!({ "peer": peer.to_string(), "reason": error }),
                    );
                    crate::http::Response::error(403, "fleet_peer", error)
                }
            }
        }
    }

    fn handle_well_known(&self, request: &crate::http::Request) -> crate::http::Response {
        if request.method != "GET" {
            return crate::http::Response::error(
                405,
                "fleet_method",
                "method not allowed on this route",
            );
        }
        let Ok(issuer) = self.workload_issuer.lock() else {
            return crate::http::Response::error(
                500,
                "workload_identity_lock",
                "workload identity issuer lock is poisoned",
            );
        };
        if request.path == "/.well-known/openid-configuration" {
            match issuer.discovery_document() {
                Ok(document) => crate::http::Response::new(200, serde_json::json!(document)),
                Err(error) => {
                    crate::http::Response::error(500, "workload_identity_discovery", error)
                }
            }
        } else {
            match issuer.jwks_document() {
                Ok(jwks) => crate::http::Response::new(200, serde_json::json!(jwks)),
                Err(error) => crate::http::Response::error(500, "workload_identity_jwks", error),
            }
        }
    }

    fn route_after_peer_auth(
        &self,
        peer: std::net::IpAddr,
        peer_machine: &str,
        peer_user_login: Option<&str>,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::http::Response {
        match self.resolve_principal_boxed(peer_machine, peer_user_login, request, now_ms) {
            Ok(principal) => {
                let response = self.route_with_principal(&principal, request, now_ms);
                self.maybe_forward_to_leader(peer_machine, peer_user_login, request, response)
            }
            Err(response) => {
                crate::log::warn(
                    "api.refused_token",
                    serde_json::json!({ "peer": peer.to_string(), "path": request.path }),
                );
                response.into_response()
            }
        }
    }

    pub(in crate::gateway) fn maybe_forward_to_leader(
        &self,
        peer_machine: &str,
        peer_user_login: Option<&str>,
        request: &crate::http::Request,
        response: crate::http::Response,
    ) -> crate::http::Response {
        let is_not_leader = response.status == 503
            && response
                .body
                .get("code")
                .and_then(serde_json::Value::as_str)
                == Some("fleet_cluster_not_leader");
        if !is_not_leader {
            return response;
        }
        if crate::orchestrate::plane::cluster::forward::has_forward_hop_header(request) {
            return response;
        }
        let Some(cluster) = self.cluster() else {
            return response;
        };
        let leader_hint = response
            .body
            .get("cluster")
            .and_then(|cluster_doc| cluster_doc.get("leader_hint"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .or_else(|| cluster.leader_hint());
        let Some(leader_id) = leader_hint else {
            return response;
        };
        if leader_id == cluster.node_id() {
            return response;
        }
        let Some(leader_url) = cluster.peer_api_url(&leader_id) else {
            return response;
        };
        let forward_now_ms = (self.clock)();
        match crate::orchestrate::plane::cluster::forward::forward_to_leader(
            cluster,
            &leader_id,
            leader_url,
            peer_machine,
            peer_user_login,
            request,
            forward_now_ms,
        ) {
            Ok(forwarded) => forwarded,
            Err(crate::orchestrate::plane::cluster::forward::ForwardError::PreSend(error)) => {
                crate::log::warn(
                    "cluster.forward_failed",
                    serde_json::json!({
                        "phase": "pre_send",
                        "node_id": cluster.node_id(),
                        "leader_id": leader_id,
                        "leader_url": leader_url,
                        "method": request.method,
                        "path": request.path,
                        "error": error,
                    }),
                );
                response
            }
            Err(
                crate::orchestrate::plane::cluster::forward::ForwardError::PostSendIndeterminate {
                    status,
                    reason,
                },
            ) => {
                crate::log::warn(
                    "cluster.forward_failed",
                    serde_json::json!({
                        "phase": "post_send_indeterminate",
                        "status": status,
                        "node_id": cluster.node_id(),
                        "leader_id": leader_id,
                        "leader_url": leader_url,
                        "method": request.method,
                        "path": request.path,
                        "error": reason,
                    }),
                );
                crate::http::Response::error(status, "fleet_cluster_forward_indeterminate", reason)
            }
        }
    }

    /// Resolve a caller's [`kiln_fleet_core::multi_user::PrincipalIdentity`] from either an explicit
    /// `Authorization: Bearer kiln_...` token or the authenticated Tailscale/loopback
    /// peer machine + optional Tailscale `UserProfile.LoginName`.
    ///
    /// # Errors
    /// Returns `401 Unauthorized` when a Bearer token is supplied and fails
    /// verification (invalid, expired, or revoked), or a store error if token
    /// lookup fails.
    pub fn resolve_principal(
        &self,
        peer_machine: &str,
        peer_user_login: Option<&str>,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::multi_user::PrincipalIdentity, Box<crate::http::Response>> {
        self.resolve_principal_boxed(peer_machine, peer_user_login, request, now_ms)
            .map_err(|err| err.0)
    }

    pub(in crate::gateway) fn resolve_principal_boxed(
        &self,
        peer_machine: &str,
        peer_user_login: Option<&str>,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::multi_user::PrincipalIdentity, crate::gateway::core::ReplyErr>
    {
        if let Some(bearer) = request.bearer_token() {
            return self.resolve_bearer_principal(peer_machine, bearer, now_ms);
        }
        if self.config.is_operator(peer_machine) {
            return Ok(kiln_fleet_core::multi_user::PrincipalIdentity {
                machine: peer_machine.to_owned(),
                user_login: peer_user_login.map(ToOwned::to_owned),
                token_id: None,
                role: kiln_fleet_core::tokens::TokenRole::Admin,
                allowed_repos: vec!["*".to_owned()],
            });
        }
        Ok(kiln_fleet_core::multi_user::PrincipalIdentity {
            machine: peer_machine.to_owned(),
            user_login: peer_user_login.map(ToOwned::to_owned),
            token_id: None,
            role: kiln_fleet_core::tokens::TokenRole::ReadOnly,
            allowed_repos: Vec::new(),
        })
    }

    fn resolve_bearer_principal(
        &self,
        peer_machine: &str,
        bearer: &str,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::multi_user::PrincipalIdentity, crate::gateway::core::ReplyErr>
    {
        let records = match self.store.list_api_tokens_read_only() {
            Some(records) => records,
            None => {
                let pool = self.open("GET /v1/tokens")?;
                crate::gateway::core::checked_out(&pool)?
                    .list_api_tokens()
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            }
        };
        let auth = kiln_fleet_core::tokens::verify_api_token(
            &kiln_fleet_core::tokens::VerifyApiTokenInput {
                plaintext: bearer,
                records: &records,
                action: kiln_fleet_core::tokens::ApiTokenAction::ReadFleet,
                repository: None,
                now_ms,
                revocation_snapshot: None,
            },
        )
        .map_err(|diagnostic| {
            crate::gateway::core::err_reply(401, &diagnostic.code, diagnostic.message)
        })?;
        let allowed_repos = records
            .iter()
            .find(|record| record.token_id == auth.token_id)
            .map(|record| record.allowed_repos.clone())
            .unwrap_or_default();
        let machine = if peer_machine.is_empty() {
            format!("token:{}", auth.owner)
        } else {
            peer_machine.to_owned()
        };
        Ok(kiln_fleet_core::multi_user::PrincipalIdentity {
            machine,
            user_login: Some(auth.owner),
            token_id: Some(auth.token_id),
            role: auth.role,
            allowed_repos,
        })
    }

    pub(in crate::gateway) fn authorize_principal(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        action: kiln_fleet_core::tokens::ApiTokenAction,
        repo: Option<&str>,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        principal.authorize(action, repo).map_err(|message| {
            let code = if principal.token_id.is_some() {
                "fleet_token"
            } else {
                "fleet_operator"
            };
            crate::gateway::core::err_reply(403, code, message)
        })
    }
}

thread_local! {
    /// Leader-decided operator status scoped strictly to `apply_replicated` so
    /// follower replicas NEVER branch on their own node-local `config.operators`.
    static REPLICATED_APPLY_IS_OPERATOR: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// RAII scope guard active during `Service::apply_replicated` that pins
/// `Service::is_effective_operator` to the leader-admitted `PrincipalIdentity`.
pub(in crate::gateway) struct ReplicatedApplyAuthGuard {
    previous: Option<bool>,
}

impl ReplicatedApplyAuthGuard {
    pub(in crate::gateway) fn enter(is_operator: bool) -> Self {
        let previous = REPLICATED_APPLY_IS_OPERATOR.with(|cell| cell.replace(Some(is_operator)));
        Self { previous }
    }
}

impl Drop for ReplicatedApplyAuthGuard {
    fn drop(&mut self) {
        REPLICATED_APPLY_IS_OPERATOR.with(|cell| cell.set(self.previous));
    }
}

impl crate::gateway::core::Service {
    /// Whether the current thread is executing inside `Service::apply_replicated`.
    pub(in crate::gateway) fn is_in_replicated_apply(&self) -> bool {
        REPLICATED_APPLY_IS_OPERATOR.with(|cell| cell.get().is_some())
    }

    /// Whether `machine` acts as an operator in the current context: during
    /// replicated Raft apply, uses the leader-admitted principal role (zero
    /// dependence on node-local config); otherwise checks `self.config.is_operator`.
    pub(in crate::gateway) fn is_effective_operator(&self, machine: &str) -> bool {
        REPLICATED_APPLY_IS_OPERATOR.with(|cell| {
            cell.get()
                .unwrap_or_else(|| self.config.is_operator(machine))
        })
    }

    fn require_operator_access(
        &self,
        machine: &str,
        allow_admin_token: bool,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        if self.is_effective_operator(machine)
            || (allow_admin_token && machine.starts_with("token:"))
        {
            Ok(())
        } else {
            let message = if allow_admin_token {
                "only an operator machine or authorized admin token may use this route"
            } else {
                "only an operator machine may use this route"
            };
            Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator",
                message,
            ))
        }
    }

    pub(in crate::gateway) fn operator_or_token(
        &self,
        machine: &str,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        self.require_operator_access(machine, true)
    }

    pub(in crate::gateway) fn operator(
        &self,
        machine: &str,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        self.require_operator_access(machine, false)
    }
}
