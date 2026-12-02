//! Ed25519 OIDC JWT and UCAN Workload Identity issuer shell.
//!
//! Owns the Ed25519 signing key, bounded previous-key verification ring,
//! atomic durable key persistence (`0o600`), and CSPRNG key generation while
//! delegating all policy checks, claim validation, deterministic `jti`
//! derivation, discovery metadata, and JWKS encoding to the pure
//! `kiln_fleet_core::workload_identity` state machine.

mod grant;
mod material;
mod signer;
mod storage;
#[cfg(test)]
mod tests;
mod wire;

/// Schema version tag for persisted workload identity Ed25519 key material.
pub const WORKLOAD_KEY_SCHEMA: &str = "kiln.fleet-workload-identity-keys.v1";
/// Maximum number of rotated-out Ed25519 public keys kept in the JWKS ring.
pub const MAX_PREVIOUS_VERIFICATION_KEYS: usize = 3;
/// Maximum byte length accepted when reading a persisted workload key file.
pub const MAX_KEY_FILE_BYTES: u64 = 64 * 1_024;
/// Default allowed OIDC/UCAN audiences for a fleet service workload issuer.
pub const DEFAULT_WORKLOAD_AUDIENCES: &[&str] =
    &["kiln-deploy", "aws", "gcp", "vault", "nix-cache"];

/// Maximum number of links permitted in a `rcan 0.4.1` delegation proof chain.
pub const MAX_RCAN_DELEGATION_DEPTH: usize = 4;
/// Maximum lifetime permitted for one short-lived `rcan` delegation (seconds).
pub const MAX_RCAN_DELEGATION_TTL_SECS: u64 =
    kiln_fleet_core::workload_identity::MAX_WORKLOAD_TOKEN_TTL_SECS;
/// Maximum UTF-8 byte length for an `RcanCapability` audience identifier.
pub const MAX_RCAN_AUDIENCE_BYTES: usize = 128;
/// Maximum UTF-8 byte length for an `RcanCapability` hierarchical scope.
pub const MAX_RCAN_SCOPE_BYTES: usize = 256;
/// Maximum UTF-8 byte length for an `RcanCapability` action verb.
pub const MAX_RCAN_ACTION_BYTES: usize = 64;
/// Maximum number of action verbs permitted inside one `RcanCapability`.
pub const MAX_RCAN_ACTIONS: usize = 16;
/// Maximum serialized byte length permitted for one `rcan` wire token.
pub const MAX_RCAN_TOKEN_BYTES: usize = 16 * 1_024;

pub use self::grant::{
    RcanCapability, RcanDelegationMintRequest, VerifiedRcanDelegation, mint_rcan_delegation,
    verify_rcan_delegation,
};
pub use self::signer::WorkloadIdentityIssuer;
