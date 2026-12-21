//! Workload identity issuance and API token management endpoints.

const fn default_workload_token_format() -> kiln_fleet_core::workload_identity::WorkloadTokenFormat
{
    kiln_fleet_core::workload_identity::WorkloadTokenFormat::OidcJwt
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkloadTokenBody {
    audience: String,
    #[serde(default = "default_workload_token_format")]
    format: kiln_fleet_core::workload_identity::WorkloadTokenFormat,
    repository: String,
    revision: String,
    branch: String,
    candidate_id: String,
    #[serde(default = "crate::runtime::default_none")]
    attempt_id: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    fence: Option<u64>,
    #[serde(default = "crate::runtime::default_false")]
    is_pull_request: bool,
    #[serde(default = "crate::runtime::default_none")]
    actor: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    requested_ttl_secs: Option<u64>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    requested_capabilities: Vec<kiln_fleet_core::workload_identity::UcanCapability>,
}

const fn default_token_role() -> kiln_fleet_core::tokens::TokenRole {
    kiln_fleet_core::tokens::TokenRole::ReadOnly
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTokenBody {
    label: String,
    #[serde(default = "crate::runtime::default_none")]
    owner: Option<String>,
    #[serde(default = "default_token_role")]
    role: kiln_fleet_core::tokens::TokenRole,
    #[serde(default = "crate::runtime::default_empty_vec")]
    allowed_repos: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    ttl_secs: Option<u64>,
}

fn encode_plaintext_token(entropy: &[u8]) -> Result<String, crate::gateway::core::ReplyErr> {
    let prefix = kiln_fleet_core::tokens::API_TOKEN_PREFIX;
    let mut plaintext = String::with_capacity(prefix.len().saturating_add(entropy.len() * 2));
    plaintext.push_str(prefix);
    for byte in entropy {
        std::fmt::Write::write_fmt(&mut plaintext, format_args!("{byte:02x}")).map_err(
            |error| {
                crate::gateway::core::err_reply(
                    500,
                    "fleet_token_format",
                    format!("failed to encode API token: {error}"),
                )
            },
        )?;
    }
    Ok(plaintext)
}

impl crate::gateway::core::Service {
    fn has_active_workload_lease(
        &self,
        machine: &str,
        repository: &str,
        fence: u64,
        attempt_id: Option<&str>,
        now_ms: u64,
    ) -> Result<bool, crate::gateway::core::ReplyErr> {
        let mut pool = self.open("GET /v1/attempts")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let has_matching_claim = state.claims.live(now_ms).any(|claim| {
            claim.holder.host == machine
                && claim.fence == fence
                && attempt_id.is_none_or(|aid| {
                    claim
                        .attempt
                        .as_ref()
                        .is_some_and(|bound| bound.as_str() == aid)
                })
                && matches!(
                    &claim.scope.target,
                    kiln_fleet_core::FleetTarget::Repository(repo)
                        if repo.eq_ignore_ascii_case(repository)
                )
        });
        if has_matching_claim {
            return Ok(true);
        }
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let has_matching_attempt = state.sessions.sessions.values().any(|session| {
            !session.state.is_ended()
                && session.machine == machine
                && session.fence == fence
                && attempt_id.is_none_or(|aid| session.attempt.as_str() == aid)
                && views.iter().any(|view| {
                    view.attempt == session.attempt
                        && view.fence == fence
                        && view.lease_expires_ms > now_ms
                })
                && ledger.current().chain(ledger.superseded()).any(|work| {
                    work.identity().is_ok_and(|id| id == session.work)
                        && work.repository.eq_ignore_ascii_case(repository)
                })
        });
        Ok(has_matching_attempt)
    }

    fn authorize_workload_identity_request(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        parsed: &WorkloadTokenBody,
        now_ms: u64,
    ) -> Result<String, crate::gateway::core::ReplyErr> {
        let is_operator_machine = self.is_principal_operator_machine(principal);
        if principal.token_id.is_some() {
            let repo_trimmed = parsed.repository.trim();
            let repo_allowed = !repo_trimmed.is_empty()
                && principal.allowed_repos.iter().any(|pattern| {
                    kiln_fleet_core::tokens::repo_matches_scope(repo_trimmed, pattern)
                });
            if !repo_allowed {
                return Err(crate::gateway::core::err_reply(
                    403,
                    "fleet_token_repo_denied",
                    format!(
                        "api token `{}` is not authorized to mint workload identity tokens for repository `{}`",
                        principal.display_name(),
                        parsed.repository
                    ),
                ));
            }
            if !principal.is_admin() {
                let canonical_actor = principal.display_name();
                if let Some(requested_actor) = parsed.actor.as_deref()
                    && requested_actor != canonical_actor
                    && principal.user_login.as_deref() != Some(requested_actor)
                {
                    return Err(crate::gateway::core::err_reply(
                        403,
                        "fleet_workload_identity_actor",
                        "non-admin API token cannot claim a different workload actor identity",
                    ));
                }
                if parsed.attempt_id.is_some() && parsed.fence.is_none() {
                    return Err(crate::gateway::core::err_reply(
                        403,
                        "fleet_workload_identity_fence",
                        "non-admin API token claiming an attempt_id must present a matching active lease fence",
                    ));
                }
                if let Some(req_fence) = parsed.fence
                    && !self.has_active_workload_lease(
                        principal.machine.as_str(),
                        &parsed.repository,
                        req_fence,
                        parsed.attempt_id.as_deref(),
                        now_ms,
                    )?
                {
                    return Err(crate::gateway::core::err_reply(
                        403,
                        "fleet_workload_identity_fence",
                        "non-admin API token cannot claim a fence without a matching active claim or attempt lease",
                    ));
                }
                return Ok(canonical_actor);
            }
            return Ok(parsed
                .actor
                .clone()
                .unwrap_or_else(|| principal.display_name()));
        }

        if is_operator_machine {
            return Ok(parsed
                .actor
                .clone()
                .unwrap_or_else(|| principal.machine.clone()));
        }

        // Non-operator peer: must not spoof another actor and MUST prove an active
        // open claim or active attempt lease owned by `principal.machine` matching
        // `parsed.repository` and `parsed.fence`.
        if let Some(requested_actor) = parsed.actor.as_deref()
            && requested_actor != principal.machine
        {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_workload_identity_actor",
                "non-operator peer cannot claim a different workload actor identity",
            ));
        }
        let Some(req_fence) = parsed.fence else {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_workload_identity_lease",
                "non-operator peer must present an active claim or attempt lease fence",
            ));
        };
        if !self.has_active_workload_lease(
            principal.machine.as_str(),
            &parsed.repository,
            req_fence,
            parsed.attempt_id.as_deref(),
            now_ms,
        )? {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_workload_identity_lease",
                "no active claim or attempt lease owned by this peer matches the requested repository and fence",
            ));
        }
        Ok(principal.machine.clone())
    }

    pub(in crate::gateway) fn issue_workload_identity(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: WorkloadTokenBody = crate::gateway::core::diag::parse_body(body)?;
        let actor = self.authorize_workload_identity_request(principal, &parsed, now_ms)?;
        let request = kiln_fleet_core::workload_identity::WorkloadTokenRequest {
            audience: parsed.audience,
            format: parsed.format,
            repository: parsed.repository,
            revision: parsed.revision,
            branch: parsed.branch,
            candidate_id: parsed.candidate_id,
            attempt_id: parsed.attempt_id,
            fence: parsed.fence,
            is_pull_request: parsed.is_pull_request,
            actor: actor.clone(),
            requested_ttl_secs: parsed.requested_ttl_secs,
            requested_capabilities: parsed.requested_capabilities,
        };
        let (token, prepared) = {
            let issuer = self.workload_issuer.lock().map_err(|_| {
                crate::gateway::core::err_reply(
                    500,
                    "workload_identity_lock",
                    "workload identity issuer lock is poisoned",
                )
            })?;
            issuer.issue_token(&request, now_ms).map_err(|error| {
                crate::gateway::core::diag::mappers::workload_identity_error(&error)
            })?
        };
        crate::log::info(
            "api.workload_identity_issued",
            serde_json::json!({
                "actor": actor,
                "jti": prepared.jti,
                "aud": prepared.claims.aud,
                "repository": prepared.claims.repository,
                "candidate_id": prepared.claims.candidate_id,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "token": token,
                "jti": prepared.jti,
                "expires_ms": prepared.expires_ms,
                "claims": prepared.claims,
            }),
        ))
    }

    pub(in crate::gateway) fn list_tokens(&self) -> crate::gateway::core::Handled {
        let pool = self.open("GET /v1/tokens")?;
        let records = crate::gateway::core::checked_out(&pool)?
            .list_api_tokens()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let tokens: Vec<serde_json::Value> = records
            .iter()
            .map(crate::gateway::core::diag::redact_token_record)
            .collect();
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "tokens": tokens }),
        ))
    }

    pub(in crate::gateway) fn prepare_token_mint(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> Result<(String, kiln_fleet_core::tokens::ApiTokenRecord), crate::gateway::core::ReplyErr>
    {
        self.operator_or_token(machine)?;
        let parsed: CreateTokenBody = crate::gateway::core::diag::parse_body(body)?;
        let mut entropy = [0u8; 24];
        crate::runtime::fill_random(&mut entropy).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_token_entropy",
                format!("token randomness unavailable: {error}"),
            )
        })?;
        let plaintext = encode_plaintext_token(&entropy)?;
        let spec = kiln_fleet_core::tokens::ApiTokenMintSpec {
            label: parsed.label,
            owner: parsed.owner.unwrap_or_else(|| machine.to_owned()),
            role: parsed.role,
            allowed_repos: parsed.allowed_repos,
            ttl_secs: parsed.ttl_secs,
        };
        let record = kiln_fleet_core::tokens::mint_api_token_record(&spec, &plaintext, now_ms)
            .map_err(|diagnostic| {
                crate::gateway::core::err_reply(400, &diagnostic.code, diagnostic.message)
            })?;
        Ok((plaintext, record))
    }

    pub(in crate::gateway) fn apply_minted_token_record(
        &self,
        machine: &str,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let record: kiln_fleet_core::tokens::ApiTokenRecord =
            crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/tokens")?;
        crate::gateway::core::checked_out_mut(&mut pool)?
            .upsert_api_token(&record)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        crate::log::info(
            "api.token_created",
            serde_json::json!({
                "actor": machine,
                "token_id": record.token_id,
                "label": record.label,
                "owner": record.owner,
                "role": record.role,
            }),
        );
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({
                "record": crate::gateway::core::diag::redact_token_record(&record),
            }),
        ))
    }

    pub(in crate::gateway) fn create_token(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (plaintext, record) = self.prepare_token_mint(machine, body, now_ms)?;
        let mut pool = self.open("POST /v1/tokens")?;
        crate::gateway::core::checked_out_mut(&mut pool)?
            .upsert_api_token(&record)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        crate::log::info(
            "api.token_created",
            serde_json::json!({
                "actor": machine,
                "token_id": record.token_id,
                "label": record.label,
                "owner": record.owner,
                "role": record.role,
            }),
        );
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({
                "token": plaintext,
                "record": crate::gateway::core::diag::redact_token_record(&record),
            }),
        ))
    }

    pub(in crate::gateway) fn revoke_token(
        &self,
        machine: &str,
        id: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let mut pool = self.open("POST /v1/tokens/{id}/revoke")?;
        let updated = crate::gateway::core::checked_out_mut(&mut pool)?
            .revoke_api_token_record(id, now_ms)
            .map_err(|error| {
                if crate::store::error_code(&error) == Some("fleet_token_already_revoked") {
                    crate::gateway::core::err_reply(409, "fleet_token_already_revoked", error)
                } else {
                    crate::gateway::core::diag::store_error(&error).into()
                }
            })?;
        let Some(record) = updated else {
            return Err(crate::gateway::core::err_reply(
                404,
                "fleet_token_unknown",
                "no such API token",
            ));
        };
        crate::log::info(
            "api.token_revoked",
            serde_json::json!({ "actor": machine, "token_id": record.token_id }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "token": crate::gateway::core::diag::redact_token_record(&record),
            }),
        ))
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
    fn workload_identity_rejects_cross_repo_token_actor_spoof_and_unleased_peer_and_allows_leased_peer()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = test_service(dir.path())?;
        let now_ms = 1_800_000_000_000_u64;

        // 1. Cross-repo RepoWriter token (even on operator machine loopback!) MUST be rejected 403.
        let repo_a_token = kiln_fleet_core::multi_user::PrincipalIdentity {
            machine: "britton-desktop".to_owned(),
            user_login: Some("ci-writer".to_owned()),
            token_id: Some("tok_writer_a".to_owned()),
            role: kiln_fleet_core::tokens::TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/kiln".to_owned()],
        };
        let cross_repo = service.route_with_principal(
            &repo_a_token,
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/aspen",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-cross-repo",
                }),
            ),
            now_ms,
        );
        assert_eq!(cross_repo.status, 403, "{}", cross_repo.body);
        assert_eq!(
            cross_repo
                .body
                .get("code")
                .and_then(serde_json::Value::as_str),
            Some("fleet_token_repo_denied")
        );

        // 2. Non-admin RepoWriter token cannot spoof actor or forge arbitrary fence.
        let spoof_actor = service.route_with_principal(
            &repo_a_token,
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-spoof-actor",
                    "actor": "root-operator",
                }),
            ),
            now_ms,
        );
        assert_eq!(spoof_actor.status, 403, "{}", spoof_actor.body);
        assert_eq!(
            spoof_actor
                .body
                .get("code")
                .and_then(serde_json::Value::as_str),
            Some("fleet_workload_identity_actor")
        );

        let forge_fence = service.route_with_principal(
            &repo_a_token,
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-forge-fence",
                    "fence": 999,
                }),
            ),
            now_ms,
        );
        assert_eq!(forge_fence.status, 403, "{}", forge_fence.body);
        assert_eq!(
            forge_fence
                .body
                .get("code")
                .and_then(serde_json::Value::as_str),
            Some("fleet_workload_identity_fence")
        );

        // Non-admin bearer token supplying attempt_id with fence omitted MUST fail closed 403.
        let unverified_attempt = service.route_with_principal(
            &repo_a_token,
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-unverified-attempt",
                    "attempt_id": "attempt-owned-by-someone-else",
                }),
            ),
            now_ms,
        );
        assert_eq!(
            unverified_attempt.status, 403,
            "non-admin token with attempt_id and no fence must fail closed: {}",
            unverified_attempt.body
        );
        assert_eq!(
            unverified_attempt
                .body
                .get("code")
                .and_then(serde_json::Value::as_str),
            Some("fleet_workload_identity_fence")
        );

        // 3. Non-operator peer without matching active claim/attempt lease MUST be rejected 403.
        let unleased_peer = service.route(
            "aspen3",
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-unleased",
                    "fence": 1,
                }),
            ),
            now_ms,
        );
        assert_eq!(unleased_peer.status, 403, "{}", unleased_peer.body);
        assert_eq!(
            unleased_peer
                .body
                .get("code")
                .and_then(serde_json::Value::as_str),
            Some("fleet_workload_identity_lease")
        );

        // 4. Non-operator peer WITH matching active claim and fence succeeds 200,
        //    while wrong fence or wrong repo still fails closed 403.
        let claim_resp = service.route(
            "aspen3",
            &post_json(
                "/v1/claims",
                &serde_json::json!({
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "tool": "omp",
                    "session": "s-lease",
                    "purpose": "workload token lease",
                }),
            ),
            now_ms,
        );
        assert_eq!(claim_resp.status, 201, "{}", claim_resp.body);
        let fence = claim_resp
            .body
            .pointer("/claim/fence")
            .and_then(serde_json::Value::as_u64)
            .ok_or("missing claim fence")?;

        let leased_ok = service.route(
            "aspen3",
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-leased-ok",
                    "fence": fence,
                }),
            ),
            now_ms + 1_000,
        );
        assert_eq!(leased_ok.status, 200, "{}", leased_ok.body);

        let wrong_fence = service.route(
            "aspen3",
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-wrong-fence",
                    "fence": fence + 1,
                }),
            ),
            now_ms + 1_000,
        );
        assert_eq!(wrong_fence.status, 403, "{}", wrong_fence.body);
        Ok(())
    }

    #[test]
    fn workload_identity_rejects_non_leader_cluster_follower_with_503() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let service = std::sync::Arc::new(test_service(dir.path())?);
        let key = crate::orchestrate::plane::cluster::ClusterKey::derive(
            b"0123456789abcdef0123456789abcdef",
        )
        .map_err(|err| err.to_string())?;
        let l1 = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let l2 = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let l3 = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let a1 = l1.local_addr().map_err(|err| err.to_string())?;
        let a2 = l2.local_addr().map_err(|err| err.to_string())?;
        let a3 = l3.local_addr().map_err(|err| err.to_string())?;
        drop((l1, l2, l3));
        let mut peers = std::collections::BTreeMap::new();
        peers.insert("node-b".to_owned(), a2);
        peers.insert("node-c".to_owned(), a3);
        let settings = crate::orchestrate::plane::ClusterSettings::new("node-a", a1, peers, key)
            .with_bootstrap(false);
        let cluster = std::sync::Arc::new(
            crate::orchestrate::plane::ClusterCoordinator::start_with_snapshotter(
                settings,
                service.replica_applier(),
                service.replica_snapshotter(),
            )
            .map_err(|err| err.to_string())?,
        );
        service.attach_cluster(std::sync::Arc::clone(&cluster));

        // Unseeded follower with offline peers MUST refuse workload token issuance with 503.
        let resp = service.route(
            "britton-desktop",
            &post_json(
                "/v1/workload-identity/token",
                &serde_json::json!({
                    "audience": "kiln-deploy",
                    "repository": "onixresearch/kiln",
                    "revision": "abcdef0123456789",
                    "branch": "main",
                    "candidate_id": "cand-follower",
                }),
            ),
            1_800_000_000_000,
        );
        let _ = cluster.shutdown();
        assert_eq!(resp.status, 503, "{}", resp.body);
        Ok(())
    }
}
