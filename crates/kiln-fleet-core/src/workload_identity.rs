//! Pure `no_std + alloc` Dual OIDC JWT and UCAN workload identity policy and token preparation.
//!
//! Computes deterministic, claim-bound OIDC JWT (`typ: "JWT"`) and UCAN (`typ: "ucan+jwt"`)
//! signing inputs, enforces audience allowlists, PR issuance policy, bounded TTLs, and
//! `revocation_view_core` actor/candidate revocation checks, and builds OIDC discovery
//! and Ed25519 JWKS metadata documents without touching clocks, keys, or I/O.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use revocation_view_core::{
    CurrentnessRequirement, LookupDecision, RevocationSnapshot, UnixTime,
    lookup as lookup_revocation,
};
use serde::{Deserialize, Serialize};

use super::admission::derive_revocation_entry;
use super::{bounded_line, bounded_token, content_identity, push_field, refusal};
use crate::types::CoreResult;

/// Default workload token lifetime in seconds when the request omits a TTL.
pub const DEFAULT_WORKLOAD_TOKEN_TTL_SECS: u64 = 300;
/// Hard ceiling on workload token lifetime in seconds regardless of policy.
pub const MAX_WORKLOAD_TOKEN_TTL_SECS: u64 = 900;
/// Minimum allowed workload token lifetime in seconds.
pub const MIN_WORKLOAD_TOKEN_TTL_SECS: u64 = 30;
/// Maximum number of entries permitted in `WorkloadIdentityPolicy::allowed_audiences`.
pub const MAX_AUDIENCE_ALLOWLIST: usize = 32;
/// Maximum number of UCAN capabilities permitted on a single workload token.
pub const MAX_UCAN_CAPABILITIES: usize = 16;
/// Maximum UTF-8 byte length for an OIDC issuer URL.
pub const MAX_ISSUER_URL_BYTES: usize = 256;
/// Maximum ASCII byte length for a JWS key identifier (`kid`).
pub const MAX_KID_BYTES: usize = 64;
/// Maximum UTF-8 byte length for bounded claim fields and UCAN capability strings.
pub const MAX_CLAIM_FIELD_BYTES: usize = 256;
/// Maximum UTF-8 byte length for actor and candidate identifiers checked against revocations.
pub const MAX_IDENTITY_FIELD_BYTES: usize = 128;
/// Emitted UCAN specification version when `WorkloadTokenFormat::Ucan` is selected.
pub const UCAN_SPEC_VERSION: &str = "0.10.0";

const MS_PER_SECOND: u64 = 1_000;
const WORKLOAD_TOKEN_JTI_DOMAIN: &str = "kiln.fleet.workload_identity.jti.v1";
const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Output token envelope format for a prepared workload credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadTokenFormat {
    /// Standard EdDSA OIDC JSON Web Token (`typ: "JWT"`).
    OidcJwt,
    /// UCAN-augmented EdDSA JSON Web Token (`typ: "ucan+jwt"`).
    Ucan,
}

impl WorkloadTokenFormat {
    const fn as_tag(self) -> &'static str {
        match self {
            Self::OidcJwt => "oidc_jwt",
            Self::Ucan => "ucan",
        }
    }

    const fn jwt_typ(self) -> &'static str {
        match self {
            Self::OidcJwt => "JWT",
            Self::Ucan => "ucan+jwt",
        }
    }
}

/// One attenuated UCAN capability (`with` resource URI and `can` ability).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UcanCapability {
    pub with: String,
    pub can: String,
}

/// Policy governing workload OIDC JWT and UCAN issuance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkloadIdentityPolicy {
    pub issuer_url: String,
    pub allowed_audiences: Vec<String>,
    pub default_ttl_secs: u64,
    pub max_ttl_secs: u64,
    pub allow_pr_issuance: bool,
}

/// Exact candidate-bound workload token issuance request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkloadTokenRequest {
    pub audience: String,
    pub format: WorkloadTokenFormat,
    pub repository: String,
    pub revision: String,
    pub branch: String,
    pub candidate_id: String,
    pub attempt_id: Option<String>,
    pub fence: Option<u64>,
    pub is_pull_request: bool,
    pub actor: String,
    pub requested_ttl_secs: Option<u64>,
    pub requested_capabilities: Vec<UcanCapability>,
}

/// Canonical OIDC + Kiln candidate + optional UCAN claims serialized as the JWT payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkloadTokenClaims {
    pub iss: String,
    pub sub: String,
    pub aud: String,
    pub iat: u64,
    pub nbf: u64,
    pub exp: u64,
    pub jti: String,
    pub repository: String,
    pub revision: String,
    pub branch: String,
    pub candidate_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence: Option<u64>,
    pub actor: String,
    pub is_pull_request: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ucan_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub att: Vec<UcanCapability>,
}

/// Unsigned JWT/UCAN signing material ready for shell Ed25519 signature attachment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreparedWorkloadToken {
    pub jti: String,
    pub claims: WorkloadTokenClaims,
    pub protected_header_b64: String,
    pub payload_b64: String,
    pub signing_input: String,
    pub expires_ms: u64,
}

/// OpenID Connect Discovery 1.0 metadata document served at `/.well-known/openid-configuration`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OidcDiscoveryDocument {
    pub issuer: String,
    pub jwks_uri: String,
    pub id_token_signing_alg_values_supported: Vec<String>,
    pub subject_types_supported: Vec<String>,
    pub response_types_supported: Vec<String>,
    pub claims_supported: Vec<String>,
}

/// Public Ed25519 Octet Key Pair (OKP) JWK entry per RFC 8037.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JwkEd25519 {
    pub kty: String,
    pub crv: String,
    #[serde(rename = "use")]
    pub key_use: String,
    pub alg: String,
    pub kid: String,
    pub x: String,
}

/// JSON Web Key Set document served at `/jwks.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JwksDocument {
    pub keys: Vec<JwkEd25519>,
}

#[derive(Serialize)]
struct JwtProtectedHeader<'a> {
    alg: &'static str,
    typ: &'static str,
    kid: &'a str,
}

fn encode_sextet(sextet: u8) -> char {
    let byte = *BASE64URL_ALPHABET
        .get(usize::from(sextet & 0x3F))
        .unwrap_or(&b'A');
    char::from(byte)
}

/// Encode `input` as RFC 4648 URL-safe base64 without `=` padding.
#[must_use]
pub fn base64url_encode(input: &[u8]) -> String {
    let capacity = input.len().div_ceil(3).saturating_mul(4);
    let mut output = String::with_capacity(capacity);
    for chunk in input.chunks(3) {
        match (
            chunk.first().copied(),
            chunk.get(1).copied(),
            chunk.get(2).copied(),
        ) {
            (Some(b0), Some(b1), Some(b2)) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet(((b0 & 0x03) << 4) | (b1 >> 4)));
                output.push(encode_sextet(((b1 & 0x0F) << 2) | (b2 >> 6)));
                output.push(encode_sextet(b2 & 0x3F));
            }
            (Some(b0), Some(b1), None) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet(((b0 & 0x03) << 4) | (b1 >> 4)));
                output.push(encode_sextet((b1 & 0x0F) << 2));
            }
            (Some(b0), None, None) => {
                output.push(encode_sextet(b0 >> 2));
                output.push(encode_sextet((b0 & 0x03) << 4));
            }
            _ => {}
        }
    }
    output
}

fn validate_issuer_url(issuer_url: &str) -> CoreResult<()> {
    if !bounded_token(issuer_url, MAX_ISSUER_URL_BYTES) {
        return Err(refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must be non-empty ASCII without whitespace and within MAX_ISSUER_URL_BYTES",
        ));
    }
    let rest = issuer_url
        .strip_prefix("https://")
        .or_else(|| issuer_url.strip_prefix("http://"))
        .ok_or_else(|| {
            refusal(
                "workload_identity_issuer",
                "issuer_url",
                "issuer_url must begin with https:// or http://",
            )
        })?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err(refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must contain a host authority",
        ));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(refusal(
            "workload_identity_issuer",
            "issuer_url",
            "issuer_url must not contain query or fragment components",
        ));
    }
    Ok(())
}

fn validate_kid(kid: &str) -> CoreResult<()> {
    if !bounded_token(kid, MAX_KID_BYTES) {
        return Err(refusal(
            "workload_identity_kid",
            "kid",
            "kid must be non-empty ASCII without whitespace and within MAX_KID_BYTES",
        ));
    }
    Ok(())
}

fn validate_claim_field(value: &str, field: &str, maximum: usize) -> CoreResult<()> {
    if !bounded_line(value, maximum) {
        return Err(refusal(
            "workload_identity_input",
            field,
            "workload identity field is empty, oversized, or contains invalid whitespace/control chars",
        ));
    }
    Ok(())
}

fn check_revocations(
    snapshot: &RevocationSnapshot,
    now_ms: u64,
    actor: &str,
    candidate_id: &str,
) -> CoreResult<()> {
    let requirement = CurrentnessRequirement {
        source: snapshot.source(),
        minimum_generation: snapshot.generation(),
        current_time: UnixTime::from_seconds(now_ms / MS_PER_SECOND),
    };
    for (field, subject) in [("actor", actor), ("candidate_id", candidate_id)] {
        let entry = derive_revocation_entry(subject, 0)
            .map_err(|err| refusal("workload_identity_revocation_input", field, &err.message))?;
        match lookup_revocation(snapshot, requirement, entry) {
            LookupDecision::NotRevoked => {}
            LookupDecision::Revoked => {
                return Err(refusal(
                    "workload_identity_revoked",
                    field,
                    "workload identity actor or candidate is revoked",
                ));
            }
            LookupDecision::Unknown(reason) => {
                return Err(refusal(
                    "workload_identity_revocation_untrusted",
                    field,
                    &format!("revocation snapshot cannot certify {field}: {reason:?}"),
                ));
            }
        }
    }
    Ok(())
}

fn derive_jti(
    policy: &WorkloadIdentityPolicy,
    request: &WorkloadTokenRequest,
    kid: &str,
    now_ms: u64,
    iat: u64,
    exp: u64,
    capabilities: &[UcanCapability],
) -> CoreResult<String> {
    let mut bytes = Vec::new();
    push_field(&mut bytes, WORKLOAD_TOKEN_JTI_DOMAIN, "domain")?;
    push_field(&mut bytes, &policy.issuer_url, "issuer_url")?;
    push_field(&mut bytes, kid, "kid")?;
    push_field(&mut bytes, &request.audience, "audience")?;
    push_field(&mut bytes, request.format.as_tag(), "format")?;
    push_field(&mut bytes, &request.repository, "repository")?;
    push_field(&mut bytes, &request.revision, "revision")?;
    push_field(&mut bytes, &request.branch, "branch")?;
    push_field(&mut bytes, &request.candidate_id, "candidate_id")?;
    match request.attempt_id.as_deref() {
        Some(attempt_id) => {
            push_field(&mut bytes, "1", "attempt_id_present")?;
            push_field(&mut bytes, attempt_id, "attempt_id")?;
        }
        None => push_field(&mut bytes, "0", "attempt_id_present")?,
    }
    match request.fence {
        Some(fence) => {
            push_field(&mut bytes, "1", "fence_present")?;
            push_field(&mut bytes, &fence.to_string(), "fence")?;
        }
        None => push_field(&mut bytes, "0", "fence_present")?,
    }
    push_field(
        &mut bytes,
        if request.is_pull_request { "1" } else { "0" },
        "is_pull_request",
    )?;
    push_field(&mut bytes, &request.actor, "actor")?;
    push_field(&mut bytes, &now_ms.to_string(), "now_ms")?;
    push_field(&mut bytes, &iat.to_string(), "iat")?;
    push_field(&mut bytes, &exp.to_string(), "exp")?;
    push_field(&mut bytes, &capabilities.len().to_string(), "att_len")?;
    for cap in capabilities {
        push_field(&mut bytes, &cap.with, "att.with")?;
        push_field(&mut bytes, &cap.can, "att.can")?;
    }
    let identity = content_identity(&bytes)?;
    Ok(identity.as_str().to_string())
}

/// Validate policy, candidate bindings, TTL bounds, capabilities, and optional revocation view,
/// then construct deterministic JWT/UCAN signing input for Ed25519 signing in the shell.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal without side effects on any policy or input failure.
pub fn prepare_workload_token(
    policy: &WorkloadIdentityPolicy,
    request: &WorkloadTokenRequest,
    now_ms: u64,
    kid: &str,
    revocation_snapshot: Option<&RevocationSnapshot>,
) -> CoreResult<PreparedWorkloadToken> {
    validate_issuer_url(&policy.issuer_url)?;
    validate_kid(kid)?;

    if policy.allowed_audiences.len() > MAX_AUDIENCE_ALLOWLIST {
        return Err(refusal(
            "workload_identity_policy",
            "allowed_audiences",
            "policy.allowed_audiences exceeds MAX_AUDIENCE_ALLOWLIST",
        ));
    }
    validate_claim_field(&request.audience, "audience", MAX_CLAIM_FIELD_BYTES)?;
    if !policy
        .allowed_audiences
        .iter()
        .any(|allowed| allowed == &request.audience)
    {
        return Err(refusal(
            "workload_identity_audience",
            "audience",
            "requested audience is not permitted by policy.allowed_audiences",
        ));
    }

    if request.is_pull_request && !policy.allow_pr_issuance {
        return Err(refusal(
            "workload_identity_pr_denied",
            "is_pull_request",
            "workload token issuance is denied for pull requests",
        ));
    }

    let effective_max_ttl = policy.max_ttl_secs.min(MAX_WORKLOAD_TOKEN_TTL_SECS);
    if effective_max_ttl < MIN_WORKLOAD_TOKEN_TTL_SECS {
        return Err(refusal(
            "workload_identity_ttl",
            "max_ttl_secs",
            "policy max_ttl_secs is below MIN_WORKLOAD_TOKEN_TTL_SECS",
        ));
    }
    let ttl_secs = request
        .requested_ttl_secs
        .unwrap_or(policy.default_ttl_secs);
    if !(MIN_WORKLOAD_TOKEN_TTL_SECS..=effective_max_ttl).contains(&ttl_secs) {
        return Err(refusal(
            "workload_identity_ttl",
            "requested_ttl_secs",
            "requested or default TTL is outside allowed bounds",
        ));
    }

    validate_claim_field(&request.repository, "repository", MAX_CLAIM_FIELD_BYTES)?;
    validate_claim_field(&request.revision, "revision", MAX_CLAIM_FIELD_BYTES)?;
    validate_claim_field(&request.branch, "branch", MAX_CLAIM_FIELD_BYTES)?;
    validate_claim_field(
        &request.candidate_id,
        "candidate_id",
        MAX_IDENTITY_FIELD_BYTES,
    )?;
    validate_claim_field(&request.actor, "actor", MAX_IDENTITY_FIELD_BYTES)?;
    if let Some(attempt_id) = request.attempt_id.as_deref() {
        validate_claim_field(attempt_id, "attempt_id", MAX_CLAIM_FIELD_BYTES)?;
    }

    if let Some(snapshot) = revocation_snapshot {
        check_revocations(snapshot, now_ms, &request.actor, &request.candidate_id)?;
    }

    let (ucan_version, att) = match request.format {
        WorkloadTokenFormat::OidcJwt => (None, Vec::new()),
        WorkloadTokenFormat::Ucan => {
            if request.requested_capabilities.is_empty()
                || request.requested_capabilities.len() > MAX_UCAN_CAPABILITIES
            {
                return Err(refusal(
                    "workload_identity_ucan_capabilities",
                    "requested_capabilities",
                    "UCAN tokens require between 1 and MAX_UCAN_CAPABILITIES capabilities",
                ));
            }
            for cap in &request.requested_capabilities {
                validate_claim_field(
                    &cap.with,
                    "requested_capabilities.with",
                    MAX_CLAIM_FIELD_BYTES,
                )?;
                validate_claim_field(
                    &cap.can,
                    "requested_capabilities.can",
                    MAX_CLAIM_FIELD_BYTES,
                )?;
            }
            (
                Some(String::from(UCAN_SPEC_VERSION)),
                request.requested_capabilities.clone(),
            )
        }
    };

    let iat = now_ms / MS_PER_SECOND;
    let nbf = iat;
    let exp = iat.checked_add(ttl_secs).ok_or_else(|| {
        refusal(
            "workload_identity_time_overflow",
            "now_ms",
            "token expiration seconds overflow",
        )
    })?;
    let ttl_ms = ttl_secs.checked_mul(MS_PER_SECOND).ok_or_else(|| {
        refusal(
            "workload_identity_time_overflow",
            "requested_ttl_secs",
            "token TTL milliseconds overflow",
        )
    })?;
    let expires_ms = now_ms.checked_add(ttl_ms).ok_or_else(|| {
        refusal(
            "workload_identity_time_overflow",
            "now_ms",
            "token expiration milliseconds overflow",
        )
    })?;

    let jti = derive_jti(policy, request, kid, now_ms, iat, exp, &att)?;
    let sub = format!(
        "repo:{}:branch:{}:candidate:{}:actor:{}",
        request.repository, request.branch, request.candidate_id, request.actor
    );

    let claims = WorkloadTokenClaims {
        iss: policy.issuer_url.clone(),
        sub,
        aud: request.audience.clone(),
        iat,
        nbf,
        exp,
        jti: jti.clone(),
        repository: request.repository.clone(),
        revision: request.revision.clone(),
        branch: request.branch.clone(),
        candidate_id: request.candidate_id.clone(),
        attempt_id: request.attempt_id.clone(),
        fence: request.fence,
        actor: request.actor.clone(),
        is_pull_request: request.is_pull_request,
        ucan_version,
        att,
    };

    let header = JwtProtectedHeader {
        alg: "EdDSA",
        typ: request.format.jwt_typ(),
        kid,
    };
    let header_json = serde_json::to_vec(&header).map_err(|_| {
        refusal(
            "workload_identity_encoding",
            "header",
            "failed to encode JWT protected header",
        )
    })?;
    let claims_json = serde_json::to_vec(&claims).map_err(|_| {
        refusal(
            "workload_identity_encoding",
            "claims",
            "failed to encode workload token claims",
        )
    })?;

    let protected_header_b64 = base64url_encode(&header_json);
    let payload_b64 = base64url_encode(&claims_json);
    let signing_input = format!("{protected_header_b64}.{payload_b64}");

    Ok(PreparedWorkloadToken {
        jti,
        claims,
        protected_header_b64,
        payload_b64,
        signing_input,
        expires_ms,
    })
}

/// Assemble a compact 3-part EdDSA JWS string (`header.payload.signature`) from prepared
/// signing material and a 64-byte Ed25519 signature.
#[must_use]
pub fn assemble_signed_jwt(prepared: &PreparedWorkloadToken, signature_bytes: &[u8; 64]) -> String {
    let signature_b64 = base64url_encode(signature_bytes);
    format!("{}.{signature_b64}", prepared.signing_input)
}

/// Build an OpenID Connect Discovery 1.0 document for the configured workload issuer URL.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal if `issuer_url` fails validation.
pub fn build_oidc_discovery(issuer_url: &str) -> CoreResult<OidcDiscoveryDocument> {
    validate_issuer_url(issuer_url)?;
    let base = issuer_url.trim_end_matches('/');
    Ok(OidcDiscoveryDocument {
        issuer: String::from(issuer_url),
        jwks_uri: format!("{base}/jwks.json"),
        id_token_signing_alg_values_supported: vec![String::from("EdDSA")],
        subject_types_supported: vec![String::from("public")],
        response_types_supported: vec![String::from("id_token")],
        claims_supported: vec![
            String::from("iss"),
            String::from("sub"),
            String::from("aud"),
            String::from("iat"),
            String::from("nbf"),
            String::from("exp"),
            String::from("jti"),
            String::from("repository"),
            String::from("revision"),
            String::from("branch"),
            String::from("candidate_id"),
            String::from("attempt_id"),
            String::from("fence"),
            String::from("actor"),
            String::from("is_pull_request"),
            String::from("ucan_version"),
            String::from("att"),
        ],
    })
}

/// Build a JSON Web Key Set containing one Ed25519 OKP verifying key.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] refusal if `kid` fails validation.
pub fn build_ed25519_jwks(kid: &str, public_key_bytes: &[u8; 32]) -> CoreResult<JwksDocument> {
    validate_kid(kid)?;
    Ok(JwksDocument {
        keys: vec![JwkEd25519 {
            kty: String::from("OKP"),
            crv: String::from("Ed25519"),
            key_use: String::from("sig"),
            alg: String::from("EdDSA"),
            kid: String::from(kid),
            x: base64url_encode(public_key_bytes),
        }],
    })
}

#[cfg(test)]
#[path = "workload_identity_tests.rs"]
mod tests;
