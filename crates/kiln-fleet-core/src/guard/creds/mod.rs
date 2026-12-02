//! Pure `no_std + alloc` Dual OIDC JWT and UCAN workload identity policy and token preparation.
//!
//! Computes deterministic, claim-bound OIDC JWT (`typ: "JWT"`) and UCAN (`typ: "ucan+jwt"`)
//! signing inputs, enforces audience allowlists, PR issuance policy, bounded TTLs, and
//! `revocation_view_core` actor/candidate revocation checks, and builds OIDC discovery
//! and Ed25519 JWKS metadata documents without touching clocks, keys, or I/O.

mod check;
mod codec;
mod issue;
#[cfg(test)]
mod suite;

pub use self::codec::{
    assemble_signed_jwt, base64url_encode, build_ed25519_jwks, build_oidc_discovery,
};
pub use self::issue::prepare_workload_token;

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

pub(super) const MS_PER_SECOND: u64 = 1_000;
pub(super) const WORKLOAD_TOKEN_JTI_DOMAIN: &str = "kiln.fleet.workload_identity.jti.v1";

/// Output token envelope format for a prepared workload credential.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadTokenFormat {
    /// Standard EdDSA OIDC JSON Web Token (`typ: "JWT"`).
    OidcJwt,
    /// UCAN-augmented EdDSA JSON Web Token (`typ: "ucan+jwt"`).
    Ucan,
}

impl WorkloadTokenFormat {
    pub(super) const fn as_tag(self) -> &'static str {
        match self {
            Self::OidcJwt => "oidc_jwt",
            Self::Ucan => "ucan",
        }
    }

    pub(super) const fn jwt_typ(self) -> &'static str {
        match self {
            Self::OidcJwt => "JWT",
            Self::Ucan => "ucan+jwt",
        }
    }
}

/// One attenuated UCAN capability (`with` resource URI and `can` ability).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UcanCapability {
    pub with: alloc::string::String,
    pub can: alloc::string::String,
}

/// Policy governing workload OIDC JWT and UCAN issuance.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkloadIdentityPolicy {
    pub issuer_url: alloc::string::String,
    pub allowed_audiences: alloc::vec::Vec<alloc::string::String>,
    pub default_ttl_secs: u64,
    pub max_ttl_secs: u64,
    pub allow_pr_issuance: bool,
}

/// Exact candidate-bound workload token issuance request.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkloadTokenRequest {
    pub audience: alloc::string::String,
    pub format: WorkloadTokenFormat,
    pub repository: alloc::string::String,
    pub revision: alloc::string::String,
    pub branch: alloc::string::String,
    pub candidate_id: alloc::string::String,
    pub attempt_id: Option<alloc::string::String>,
    pub fence: Option<u64>,
    pub is_pull_request: bool,
    pub actor: alloc::string::String,
    pub requested_ttl_secs: Option<u64>,
    pub requested_capabilities: alloc::vec::Vec<UcanCapability>,
}

/// Canonical OIDC + Kiln candidate + optional UCAN claims serialized as the JWT payload.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkloadTokenClaims {
    pub iss: alloc::string::String,
    pub sub: alloc::string::String,
    pub aud: alloc::string::String,
    pub iat: u64,
    pub nbf: u64,
    pub exp: u64,
    pub jti: alloc::string::String,
    pub repository: alloc::string::String,
    pub revision: alloc::string::String,
    pub branch: alloc::string::String,
    pub candidate_id: alloc::string::String,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub attempt_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub fence: Option<u64>,
    pub actor: alloc::string::String,
    pub is_pull_request: bool,
    #[serde(
        default = "crate::support::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub ucan_version: Option<alloc::string::String>,
    #[serde(
        default = "crate::support::vec",
        skip_serializing_if = "alloc::vec::Vec::is_empty"
    )]
    pub att: alloc::vec::Vec<UcanCapability>,
}

/// Unsigned JWT/UCAN signing material ready for shell Ed25519 signature attachment.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreparedWorkloadToken {
    pub jti: alloc::string::String,
    pub claims: WorkloadTokenClaims,
    pub protected_header_b64: alloc::string::String,
    pub payload_b64: alloc::string::String,
    pub signing_input: alloc::string::String,
    pub expires_ms: u64,
}

/// OpenID Connect Discovery 1.0 metadata document served at `/.well-known/openid-configuration`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OidcDiscoveryDocument {
    pub issuer: alloc::string::String,
    pub jwks_uri: alloc::string::String,
    pub id_token_signing_alg_values_supported: alloc::vec::Vec<alloc::string::String>,
    pub subject_types_supported: alloc::vec::Vec<alloc::string::String>,
    pub response_types_supported: alloc::vec::Vec<alloc::string::String>,
    pub claims_supported: alloc::vec::Vec<alloc::string::String>,
}

/// Public Ed25519 Octet Key Pair (OKP) JWK entry per RFC 8037.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct JwkEd25519 {
    pub kty: alloc::string::String,
    pub crv: alloc::string::String,
    #[serde(rename = "use")]
    pub key_use: alloc::string::String,
    pub alg: alloc::string::String,
    pub kid: alloc::string::String,
    pub x: alloc::string::String,
}

/// JSON Web Key Set document served at `/jwks.json`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct JwksDocument {
    pub keys: alloc::vec::Vec<JwkEd25519>,
}
