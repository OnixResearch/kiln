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

#[derive(Clone, Copy)]
struct CallerAuthContext {
    /// True iff caller is an authenticated operator machine (never true for bearer tokens).
    is_operator_machine: bool,
    /// True iff caller presented a verified `TokenRole::Admin` bearer token.
    is_admin_token: bool,
    /// True iff currently executing inside `Service::apply_replicated`.
    in_replicated_apply: bool,
}

thread_local! {
    /// Caller operator/admin status scoped strictly to the active request or
    /// `apply_replicated` execution so bearer tokens NEVER inherit operator
    /// privilege from `principal.machine` and follower replicas NEVER branch
    /// on node-local `config.operators`.
    static ACTIVE_CALLER_AUTH: std::cell::Cell<Option<CallerAuthContext>> =
        const { std::cell::Cell::new(None) };
}

/// RAII scope guard active during `Service::route_with_principal` or
/// `Service::apply_replicated` that pins operator/admin checks to the resolved
/// `PrincipalIdentity`.
pub(in crate::gateway) struct ReplicatedApplyAuthGuard {
    previous: Option<CallerAuthContext>,
}

impl ReplicatedApplyAuthGuard {
    pub(in crate::gateway) fn enter_request(
        is_operator_machine: bool,
        is_admin_token: bool,
    ) -> Self {
        let next = CallerAuthContext {
            is_operator_machine,
            is_admin_token,
            in_replicated_apply: false,
        };
        let previous = ACTIVE_CALLER_AUTH.with(|cell| cell.replace(Some(next)));
        Self { previous }
    }

    pub(in crate::gateway) fn enter(is_operator_machine: bool, is_admin_token: bool) -> Self {
        let next = CallerAuthContext {
            is_operator_machine,
            is_admin_token,
            in_replicated_apply: true,
        };
        let previous = ACTIVE_CALLER_AUTH.with(|cell| cell.replace(Some(next)));
        Self { previous }
    }
}

impl Drop for ReplicatedApplyAuthGuard {
    fn drop(&mut self) {
        ACTIVE_CALLER_AUTH.with(|cell| cell.set(self.previous));
    }
}

impl crate::gateway::core::Service {
    /// True iff `principal` is a direct operator machine (never a bearer API token).
    pub(in crate::gateway) fn is_principal_operator_machine(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> bool {
        principal.token_id.is_none() && self.config.is_operator(principal.machine.as_str())
    }

    /// Whether the current thread is executing inside `Service::apply_replicated`.
    pub(in crate::gateway) fn is_in_replicated_apply(&self) -> bool {
        ACTIVE_CALLER_AUTH.with(|cell| cell.get().is_some_and(|ctx| ctx.in_replicated_apply))
    }

    /// Whether `machine` acts as an operator machine in the current context:
    /// during request routing or replicated Raft apply, uses the authenticated
    /// principal context (a bearer API token NEVER inherits operator privilege
    /// from `principal.machine`); outside an active context, checks
    /// `self.config.is_operator`.
    pub(in crate::gateway) fn is_effective_operator(&self, machine: &str) -> bool {
        ACTIVE_CALLER_AUTH.with(|cell| {
            cell.get().map_or_else(
                || self.config.is_operator(machine),
                |ctx| ctx.is_operator_machine,
            )
        })
    }

    fn is_effective_admin_or_operator(&self, machine: &str) -> bool {
        ACTIVE_CALLER_AUTH.with(|cell| {
            cell.get().map_or_else(
                || self.config.is_operator(machine) || machine.starts_with("token:"),
                |ctx| ctx.is_operator_machine || ctx.is_admin_token,
            )
        })
    }

    fn require_operator_access(
        &self,
        machine: &str,
        allow_admin_token: bool,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let permitted = if allow_admin_token {
            self.is_effective_admin_or_operator(machine)
        } else {
            self.is_effective_operator(machine)
        };
        if permitted {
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

#[cfg(test)]
mod tests {
    fn test_service(root: &std::path::Path) -> Result<crate::gateway::core::Service, String> {
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from([
                "onixresearch/kiln".to_owned(),
                "onixresearch/aspen".to_owned(),
            ]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        let enrollment_path = root.join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": root.join("tailscale"),
            "implementer": {
                "database": root.join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": root.join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|err| err.to_string())?,
        )?;
        crate::gateway::core::Service::new(config)
    }

    fn post_json(path: &str, body: &serde_json::Value) -> crate::http::Request {
        crate::http::Request::new(
            "POST".into(),
            path.into(),
            None,
            body.to_string().into_bytes(),
        )
    }

    #[test]
    fn k2_h1_blocks_all_four_privilege_bleed_and_repo_scope_escalation_vectors()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        let now_ms = 1_800_000_000_000_u64;

        // RepoWriter bearer token connecting from operator machine (`britton-desktop` loopback)
        // scoped ONLY to `onixresearch/kiln`.
        let loopback_writer = kiln_fleet_core::multi_user::PrincipalIdentity {
            machine: "britton-desktop".to_owned(),
            user_login: Some("ci-writer".to_owned()),
            token_id: Some("tok_writer_1".to_owned()),
            role: kiln_fleet_core::tokens::TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/kiln".to_owned()],
        };

        // Vector 1: Operator-machine privilege bleed into holder_check & liveness.
        let claim = service.route(
            "aspen3",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "omp",
                    "session": "s-aspen3",
                    "purpose": "owned by aspen3",
                    "holder_pid": 1234,
                }),
            ),
            now_ms,
        );
        assert_eq!(claim.status, 201, "{}", claim.body);
        let claim_id = claim
            .body
            .pointer("/claim/identity")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing claim id")?
            .to_owned();
        let fence = claim
            .body
            .pointer("/claim/fence")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing claim fence")?;

        let release_bleed = service.route_with_principal(
            &loopback_writer,
            &post_json(
                &format!("/v1/claims/{claim_id}/release"),
                &serde_json::json!({ "fence": fence, "note": "bleed attempt" }),
            ),
            now_ms + 1_000,
        );
        assert_eq!(
            release_bleed.status, 403,
            "bearer token on operator loopback must NOT inherit operator privilege in holder_check: {}",
            release_bleed.body
        );

        let liveness_bleed = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/claims/liveness",
                &serde_json::json!({
                    "host": "aspen3",
                    "live_pids": [],
                    "live_rex_blocks": [],
                }),
            ),
            now_ms + 1_000,
        );
        assert_eq!(
            liveness_bleed.status, 403,
            "bearer token on operator loopback must NOT inherit operator privilege in liveness: {}",
            liveness_bleed.body
        );

        // Vector 2: approve_pr repo-scope enforcement (existing AND newly created) & no Admin escalation.
        let create_other_repo_pr = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/approvals/pr-aspen-99/approve",
                &serde_json::json!({
                    "repository": "onixresearch/aspen",
                    "pull_request_number": 99,
                    "candidate_id": "cand-99",
                    "revision": "0123456789abcdef",
                    "author": "alice",
                    "approve": true,
                }),
            ),
            now_ms + 2_000,
        );
        assert_eq!(
            create_other_repo_pr.status, 403,
            "RepoWriter token must NOT create/approve PR for out-of-scope repo: {}",
            create_other_repo_pr.body
        );

        // Operator creates pending PR approval in `onixresearch/aspen`; RepoWriter scoped to `kiln` must be denied 403.
        let op_created = service.route(
            "britton-desktop",
            &post_json(
                "/v1/approvals/new/approve",
                &serde_json::json!({
                    "repository": "onixresearch/aspen",
                    "pull_request_number": 100,
                    "candidate_id": "cand-100",
                    "revision": "0123456789abcdef",
                    "author": "bob",
                }),
            ),
            now_ms + 2_100,
        );
        assert_eq!(op_created.status, 201, "{}", op_created.body);
        let aspen_approval_id = op_created
            .body
            .pointer("/approval/approval_id")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing approval_id")?
            .to_owned();
        let approve_existing_other = service.route_with_principal(
            &loopback_writer,
            &post_json(
                &format!("/v1/approvals/{aspen_approval_id}/approve"),
                &serde_json::json!({
                    "expected_candidate_id": "cand-100",
                    "approve": true,
                }),
            ),
            now_ms + 2_200,
        );
        assert_eq!(
            approve_existing_other.status, 403,
            "RepoWriter token must NOT approve existing PR in out-of-scope repo: {}",
            approve_existing_other.body
        );

        // Vector 3: remediate/apply repo-scope check + strip caller-supplied RemediationPolicy override for non-admins.
        let rem_other_repo = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/remediate/apply",
                &serde_json::json!({
                    "report": {
                        "repository": "onixresearch/aspen",
                        "branch": "main",
                        "revision": "0123456789abcdef",
                        "candidate_id": "cand-rem-1",
                        "source": { "kind": "check_gate", "gate_name": "test" },
                        "error_summary": "test failure",
                    }
                }),
            ),
            now_ms + 3_000,
        );
        assert_eq!(
            rem_other_repo.status, 403,
            "RepoWriter token must NOT remediate out-of-scope repo: {}",
            rem_other_repo.body
        );

        // On allowed repo `onixresearch/kiln`, non-admin supplies malicious policy allowing `feature-x` branch;
        // policy override MUST be stripped so default policy (`["main"]` only) skips enqueuing!
        let rem_policy_override = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/remediate/apply",
                &serde_json::json!({
                    "policy": {
                        "enabled": true,
                        "max_attempts_per_fingerprint": 100,
                        "cooldown_ms": 0,
                        "auto_remediate_branches": ["feature-x"],
                        "escalate_on_deploy_degraded": false,
                    },
                    "report": {
                        "repository": "onixresearch/kiln",
                        "branch": "feature-x",
                        "revision": "0123456789abcdef",
                        "candidate_id": "cand-rem-2",
                        "source": { "kind": "check_gate", "gate_name": "test" },
                        "error_summary": "feature branch failure",
                    }
                }),
            ),
            now_ms + 3_100,
        );
        assert_eq!(
            rem_policy_override.status, 200,
            "{}",
            rem_policy_override.body
        );
        assert_eq!(
            rem_policy_override.body.get("enqueued"),
            Some(&serde_json::json!(false)),
            "non-admin RemediationPolicy override must be stripped so feature-x is NOT enqueued: {}",
            rem_policy_override.body
        );

        // Vector 4: POST /v1/triggers/{force,parent-result} resolve target repo and fail closed for cross-repo / unknown schedulers.
        let triggers_cfg = serde_json::json!({
            "schedulers": [
                { "id": "aspen-force", "rule": { "kind": "force", "schema": { "params": [] } } },
                { "id": "aspen-dep", "rule": { "kind": "dependent", "upstream_scheduler": "aspen-force", "require_green": true } }
            ],
            "work_targets": [
                { "scheduler": "aspen-force", "repository": "onixresearch/aspen" },
                { "scheduler": "aspen-dep", "repository": "onixresearch/aspen" }
            ]
        });
        std::fs::write(
            dir.path()
                .join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
            serde_json::to_vec(&triggers_cfg).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let parsed_cfg = crate::orchestrate::triggers::TriggerRuntimeConfig::load(
            &dir.path()
                .join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
        )?
        .ok_or("missing trigger config")?;
        let state_file = crate::orchestrate::triggers::StateFile::new(
            dir.path()
                .join(crate::orchestrate::triggers::STATE_FILE_NAME),
        );
        let coordinator = crate::orchestrate::triggers::TriggerCoordinator::open(
            parsed_cfg.schedulers,
            Some(state_file),
        )
        .map_err(|err| err.to_string())?;
        let actor =
            crate::orchestrate::triggers::spawn_actor(coordinator, crate::log::now_ms, None)
                .map_err(|err| err.to_string())?;
        service.attach_trigger_handle(actor.handle());

        let force_cross_repo = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/triggers/force",
                &serde_json::json!({
                    "scheduler": "aspen-force",
                    "candidate_id": "cand-force-1",
                    "request_nonce": "nonce-1",
                }),
            ),
            now_ms + 4_000,
        );
        assert_eq!(
            force_cross_repo.status, 403,
            "RepoWriter token scoped to kiln must NOT force-trigger aspen scheduler: {}",
            force_cross_repo.body
        );

        let parent_cross_repo = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/triggers/parent-result",
                &serde_json::json!({
                    "scheduler": "aspen-dep",
                    "upstream_scheduler": "aspen-force",
                    "evaluation_id": "eval-1",
                    "candidate_id": "cand-force-1",
                    "status": "succeeded",
                }),
            ),
            now_ms + 4_100,
        );
        assert_eq!(
            parent_cross_repo.status, 403,
            "RepoWriter token scoped to kiln must NOT parent-trigger aspen scheduler: {}",
            parent_cross_repo.body
        );

        let unresolvable_force = service.route_with_principal(
            &loopback_writer,
            &post_json(
                "/v1/triggers/force",
                &serde_json::json!({
                    "scheduler": "unknown-scheduler",
                    "candidate_id": "cand-force-2",
                    "request_nonce": "nonce-2",
                }),
            ),
            now_ms + 4_200,
        );
        assert_eq!(
            unresolvable_force.status, 403,
            "RepoWriter token must fail closed 403 when target scheduler repo cannot be resolved: {}",
            unresolvable_force.body
        );

        let _ = actor.shutdown();
        Ok(())
    }
}
