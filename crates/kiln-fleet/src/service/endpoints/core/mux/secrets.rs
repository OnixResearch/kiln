//! Raft-replicated Secret Authority HTTP endpoints (`/v1/secrets/*`) and
//! verified-machine fetch entrypoint shared with Iroh ALPN `/onix/secrets/1`.
//!
//! Security invariants:
//! - Plaintext is sealed on the leader into [`kiln_secrets_core::EnvelopeCiphertext`]
//!   BEFORE Raft commit, so plaintext NEVER enters the Raft log, snapshots, or
//!   `secrets-catalog.json`.
//! - Fetch identity is strictly bound to the transport-authenticated machine
//!   (`principal.machine` on HTTP/Tailscale/loopback or `conn.remote_id()` on
//!   Iroh `/onix/secrets/1`). Spoofing another machine in the request body fails
//!   closed with `403 secret_machine_spoof` and writes a Denied audit event.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use kiln_secrets_core::{
    EnvelopeCiphertext, MAX_AUDIT_EVENTS, SecretAcl, SecretError, SecretId, SecretPlaintext,
};
use zeroize::Zeroize;

const DEFAULT_AUDIT_LIMIT: usize = 100;

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum SecretIdWire {
    Canonical(String),
    Structured(SecretId),
}

impl SecretIdWire {
    fn into_secret_id(self) -> Result<SecretId, SecretError> {
        match self {
            Self::Canonical(raw) => SecretId::parse(&raw),
            Self::Structured(id) => {
                id.validate()?;
                Ok(id)
            }
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PutSecretBody {
    id: SecretIdWire,
    #[serde(default)]
    plaintext_b64: Option<String>,
    #[serde(default)]
    envelope: Option<EnvelopeCiphertext>,
    #[serde(default)]
    acl: Option<SecretAcl>,
}

/// Raft-replicated commit payload for `POST /v1/secrets/put`.
/// Contains ONLY [`EnvelopeCiphertext`] + ACL + actor — NEVER plaintext.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplicatedSecretPut {
    id: SecretId,
    envelope: EnvelopeCiphertext,
    acl: SecretAcl,
    actor: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchSecretBody {
    id: SecretIdWire,
    unit: String,
    #[serde(default)]
    machine: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeMachineBody {
    machine: String,
    reason: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreMachineBody {
    machine: String,
}

fn secret_err_reply(err: &SecretError) -> crate::gateway::core::ReplyErr {
    crate::gateway::core::err_reply(err.http_status(), err.code(), err.to_string())
}

fn decode_plaintext_b64(encoded: &str) -> Result<SecretPlaintext, crate::gateway::core::ReplyErr> {
    let raw = BASE64_STANDARD.decode(encoded.as_bytes()).map_err(|err| {
        crate::gateway::core::err_reply(
            400,
            "secret_invalid_base64",
            format!("plaintext_b64 is not valid base64: {err}"),
        )
    })?;
    Ok(SecretPlaintext::new(raw))
}

fn parse_audit_limit(query: Option<&str>) -> Result<usize, crate::gateway::core::ReplyErr> {
    let Some(raw_query) = query.filter(|q| !q.is_empty()) else {
        return Ok(DEFAULT_AUDIT_LIMIT);
    };
    let mut limit = DEFAULT_AUDIT_LIMIT;
    for pair in raw_query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("malformed query parameter `{pair}`"),
            ));
        };
        if key != "limit" {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("unknown query parameter `{key}` on /v1/secrets/audit"),
            ));
        }
        let parsed = value.parse::<usize>().map_err(|_| {
            crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("`limit` must be an integer in 1..={MAX_AUDIT_EVENTS}"),
            )
        })?;
        if parsed == 0 || parsed > MAX_AUDIT_EVENTS {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                format!("`limit` must be an integer in 1..={MAX_AUDIT_EVENTS}"),
            ));
        }
        limit = parsed;
    }
    Ok(limit)
}

impl crate::gateway::core::Service {
    /// Dispatch `/v1/secrets/*` routes ahead of the audited `FLEET_RPC_REGISTRY`
    /// surface (keeping raw secret endpoints strictly off the untrusted MCP tool
    /// catalog). Returns `None` for any non-secrets path.
    pub(super) fn dispatch_secrets_authority(
        &self,
        method: &str,
        rest: &str,
        c: &super::DispatchCtx<'_>,
    ) -> Option<crate::http::Response> {
        let segments: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
        let outcome = match (method, segments.as_slice()) {
            ("GET", ["secrets"]) => self.secrets_list(),
            ("GET", ["secrets", "audit"]) => self.secrets_audit(c.request.query.as_deref()),
            ("POST", ["secrets", "put"]) => self.d_secrets_put(c),
            ("POST", ["secrets", "fetch"]) => self.secrets_fetch_http(c),
            ("POST", ["secrets", "revoke-machine"]) => self.d_secrets_revoke_machine(c),
            ("POST", ["secrets", "restore-machine"]) => self.d_secrets_restore_machine(c),
            (
                _,
                ["secrets"]
                | [
                    "secrets",
                    "audit" | "put" | "fetch" | "revoke-machine" | "restore-machine",
                ],
            ) => Err(crate::gateway::core::err_reply(
                405,
                "fleet_method",
                "method not allowed on this route",
            )),
            _ => return None,
        };
        Some(outcome.unwrap_or_else(crate::gateway::core::ReplyErr::into_response))
    }

    fn require_secrets_operator(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let allowed =
            self.is_effective_operator(principal.machine.as_str()) || principal.is_admin();
        if allowed {
            Ok(())
        } else {
            Err(crate::gateway::core::err_reply(
                403,
                "secret_operator_required",
                "only an operator machine or admin principal may mutate secrets",
            ))
        }
    }

    fn d_secrets_put(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        self.require_secrets_operator(c.principal)?;
        self.admit_replicated_prepared(
            c,
            || self.prepare_replicated_secret_put(c.principal, &c.request.body, c.now_ms),
            || {
                let prepared =
                    self.prepare_replicated_secret_put(c.principal, &c.request.body, c.now_ms)?;
                self.apply_replicated_secret_put(&prepared, c.now_ms)
            },
        )
    }

    fn d_secrets_revoke_machine(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_secrets_operator(c.principal)?;
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.apply_replicated_secret_revoke_machine(m, &c.request.body, c.now_ms)
        })
    }

    fn d_secrets_restore_machine(
        &self,
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        self.require_secrets_operator(c.principal)?;
        let m = c.principal.machine.as_str();
        self.admit_replicated(c, |_| {
            self.apply_replicated_secret_restore_machine(m, &c.request.body, c.now_ms)
        })
    }

    /// Seal plaintext on the leader into an [`EnvelopeCiphertext`] and encode a
    /// [`ReplicatedSecretPut`] containing ZERO plaintext for Raft replication.
    fn prepare_replicated_secret_put(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let mut parsed: PutSecretBody = serde_json::from_slice(body).map_err(|err| {
            crate::gateway::core::err_reply(
                400,
                "secret_bad_request",
                format!("invalid /v1/secrets/put body: {err}"),
            )
        })?;
        let id = parsed
            .id
            .into_secret_id()
            .map_err(|err| secret_err_reply(&err))?;
        let acl = match parsed.acl {
            Some(acl) => {
                acl.validate(&id.scope)
                    .map_err(|err| secret_err_reply(&err))?;
                acl
            }
            None => self
                .secrets
                .current_acl(&id)
                .map_err(|err| crate::gateway::core::err_reply(500, "secret_store", err))?
                .ok_or_else(|| {
                    crate::gateway::core::err_reply(
                        400,
                        "secret_validation",
                        "acl is required when creating a new secret",
                    )
                })?,
        };
        let next_version = self
            .secrets
            .next_version(&id)
            .map_err(|err| crate::gateway::core::err_reply(500, "secret_store", err))?;

        let envelope = match (parsed.plaintext_b64.take(), parsed.envelope.take()) {
            (Some(mut b64), None) => {
                let plaintext = decode_plaintext_b64(&b64);
                b64.zeroize();
                let plaintext = plaintext?;
                let sealed = self
                    .secrets
                    .seal_for_put(&id, next_version, plaintext.as_bytes(), now_ms)
                    .map_err(|err| secret_err_reply(&err))?;
                drop(plaintext);
                sealed
            }
            (None, Some(envelope)) => {
                envelope
                    .validate(&id)
                    .map_err(|err| secret_err_reply(&err))?;
                if envelope.version != next_version {
                    return Err(secret_err_reply(&SecretError::VersionMismatch {
                        expected: next_version,
                        provided: envelope.version,
                    }));
                }
                envelope
            }
            (Some(mut b64), Some(_)) => {
                b64.zeroize();
                return Err(crate::gateway::core::err_reply(
                    400,
                    "secret_validation",
                    "provide either `plaintext_b64` or `envelope`, not both",
                ));
            }
            (None, None) => {
                return Err(crate::gateway::core::err_reply(
                    400,
                    "secret_validation",
                    "one of `plaintext_b64` or `envelope` is required",
                ));
            }
        };

        let replicated = ReplicatedSecretPut {
            id,
            envelope,
            acl,
            actor: principal.display_name(),
        };
        serde_json::to_vec(&replicated).map_err(|err| {
            crate::gateway::core::err_reply(
                500,
                "secret_encode",
                format!("cannot encode replicated secret put: {err}"),
            )
        })
    }

    pub(super) fn apply_replicated_secret_put(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ReplicatedSecretPut = serde_json::from_slice(body).map_err(|err| {
            crate::gateway::core::err_reply(
                400,
                "secret_bad_request",
                format!("invalid replicated secret put payload: {err}"),
            )
        })?;
        let notification = self
            .secrets
            .put_or_rotate(
                payload.id,
                payload.envelope,
                payload.acl,
                &payload.actor,
                now_ms,
            )
            .map_err(|err| secret_err_reply(&err))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "id": notification.id,
                "id_canonical": notification.id.canonical_string(),
                "version": notification.version,
                "ciphertext_blake3": notification.ciphertext_blake3,
                "affected_machines": notification.affected_machines,
                "affected_units": notification.affected_units,
                "updated_by": notification.updated_by,
                "updated_ms": notification.updated_ms,
            }),
        ))
    }

    pub(super) fn apply_replicated_secret_revoke_machine(
        &self,
        actor: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: RevokeMachineBody = serde_json::from_slice(body).map_err(|err| {
            crate::gateway::core::err_reply(
                400,
                "secret_bad_request",
                format!("invalid /v1/secrets/revoke-machine body: {err}"),
            )
        })?;
        let record = self
            .secrets
            .revoke_machine(&parsed.machine, actor, &parsed.reason, now_ms)
            .map_err(|err| secret_err_reply(&err))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": record.machine,
                "revoked": true,
                "actor": record.actor,
                "reason": record.reason,
                "revoked_ms": record.revoked_ms,
            }),
        ))
    }

    pub(super) fn apply_replicated_secret_restore_machine(
        &self,
        actor: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: RestoreMachineBody = serde_json::from_slice(body).map_err(|err| {
            crate::gateway::core::err_reply(
                400,
                "secret_bad_request",
                format!("invalid /v1/secrets/restore-machine body: {err}"),
            )
        })?;
        let was_revoked = self
            .secrets
            .restore_machine(&parsed.machine, actor, now_ms)
            .map_err(|err| secret_err_reply(&err))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "machine": parsed.machine,
                "restored": true,
                "was_revoked": was_revoked,
            }),
        ))
    }

    fn secrets_fetch_http(&self, c: &super::DispatchCtx<'_>) -> crate::gateway::core::Handled {
        let response = self.secrets_fetch_for_verified_machine(
            c.principal.machine.as_str(),
            &c.request.body,
            c.now_ms,
        );
        Ok(response)
    }

    /// Execute a fail-closed secret fetch strictly bound to a transport-verified
    /// `verified_machine` label (HTTP peer / Tailscale / loopback / Iroh Ed25519
    /// `EndpointId` allowlist). Rejects any request attempting to spoof another
    /// machine in the JSON body.
    #[must_use]
    pub(crate) fn secrets_fetch_for_verified_machine(
        &self,
        verified_machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::http::Response {
        let parsed: FetchSecretBody = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(err) => {
                return crate::http::Response::error(
                    400,
                    "secret_bad_request",
                    format!("invalid secret fetch body: {err}"),
                );
            }
        };
        let id = match parsed.id.into_secret_id() {
            Ok(id) => id,
            Err(err) => {
                return crate::http::Response::error(
                    err.http_status(),
                    err.code(),
                    err.to_string(),
                );
            }
        };
        if let Some(requested_machine) = parsed.machine.as_deref()
            && requested_machine != verified_machine
        {
            self.secrets.record_external_fetch_denial(
                Some(id),
                verified_machine,
                Some(parsed.unit.as_str()),
                "machine_identity_mismatch",
                now_ms,
            );
            return crate::http::Response::error(
                403,
                "secret_machine_spoof",
                format!(
                    "authenticated peer `{verified_machine}` cannot fetch secrets for `{requested_machine}`"
                ),
            );
        }
        match self
            .secrets
            .authorize_and_open(&id, verified_machine, &parsed.unit, now_ms)
        {
            Ok((authorized, plaintext)) => {
                let mut plaintext_b64 = BASE64_STANDARD.encode(plaintext.as_bytes());
                drop(plaintext);
                let resp = crate::http::Response::new(
                    200,
                    serde_json::json!({
                        "id": authorized.id,
                        "id_canonical": authorized.id.canonical_string(),
                        "version": authorized.envelope.version,
                        "plaintext_b64": plaintext_b64,
                        "lease_secs": authorized.lease_secs,
                        "allow_offline_cache": authorized.allow_offline_cache,
                    }),
                );
                plaintext_b64.zeroize();
                resp
            }
            Err(err) => {
                crate::http::Response::error(err.http_status(), err.code(), err.to_string())
            }
        }
    }

    fn secrets_list(&self) -> crate::gateway::core::Handled {
        let (secrets, revoked_machines, rv) = self
            .secrets
            .list_metadata()
            .map_err(|err| crate::gateway::core::err_reply(500, "secret_store", err))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "rv": rv,
                "secrets": secrets,
                "revoked_machines": revoked_machines,
            }),
        ))
    }

    fn secrets_audit(&self, query: Option<&str>) -> crate::gateway::core::Handled {
        let limit = parse_audit_limit(query)?;
        let events = self
            .secrets
            .audit_log(limit)
            .map_err(|err| crate::gateway::core::err_reply(500, "secret_store", err))?;
        let total = events.len();
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "events": events,
                "total": total,
            }),
        ))
    }
}
