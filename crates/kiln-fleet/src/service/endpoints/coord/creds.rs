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
    pub(in crate::gateway) fn issue_workload_identity(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: WorkloadTokenBody = crate::gateway::core::diag::parse_body(body)?;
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
            actor: parsed.actor.unwrap_or_else(|| machine.to_owned()),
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
                "actor": machine,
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
        if !self.config.is_operator(machine) && !machine.starts_with("token:") {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator",
                "only an operator machine or admin token may create API tokens",
            ));
        }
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
        if !self.is_effective_operator(machine) && !machine.starts_with("token:") {
            return Err(crate::gateway::core::err_reply(
                403,
                "fleet_operator",
                "only an operator machine or admin token may revoke API tokens",
            ));
        }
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
