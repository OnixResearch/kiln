//! Time-bounded, zeroized credential lease contracts for forge shell adapters.
//!
//! Enforces BLAKE3-pinned credential origin metadata, bounded non-empty access
//! reasons, TTL ceilings, pre-request expiry verification, redacted `Debug`
//! formatting (`[REDACTED]`), and constant-time webhook HMAC verification
//! without exposing raw secret bytes.
// r[impl kiln.eco.infra.credentials]
// r[impl kiln.eco.infra.credentials.expired]
// r[impl kiln.eco.infra.credentials.redacted]

use std::fmt;

use kiln_provider_api::{PortFailure, PortResult};

use crate::{MAX_SECRET_NAME_BYTES, MAX_SECRET_REASON_BYTES, ResolvedSecret, domain_err, webhook};

/// Maximum permitted credential lease TTL (`15 minutes`).
pub const MAX_CREDENTIAL_LEASE_TTL_MS: u64 = 15 * 60 * 1_000;
/// Maximum byte length for a credential lease identifier.
pub const MAX_LEASE_ID_BYTES: usize = 128;

/// Request metadata required before issuing or admitting a credential lease.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialLeaseSpec {
    pub lease_id: String,
    pub audience: String,
    pub scope: String,
    pub reason: String,
    pub pinned_digest: String,
    pub issued_at_ms: u64,
    pub max_ttl_ms: u64,
}

impl CredentialLeaseSpec {
    /// Validate lease bounds, pinned 64-hex BLAKE3 digest, and non-empty reason.
    ///
    /// # Errors
    /// Returns a domain [`PortFailure`] if any field is empty, malformed, or out of bounds.
    pub fn validate(&self, prefix: &str) -> PortResult<()> {
        if !kiln_types::is_valid_safe_id(&self.lease_id, MAX_LEASE_ID_BYTES)
            || !kiln_types::is_valid_safe_id(&self.audience, MAX_SECRET_NAME_BYTES)
            || !kiln_types::is_valid_safe_id(&self.scope, MAX_SECRET_NAME_BYTES)
        {
            return Err(domain_err(
                &format!("{prefix}_lease_coordinate"),
                "credential_lease",
                "Credential lease coordinate is invalid or exceeds bounds",
            ));
        }
        if self.reason.trim().is_empty()
            || self.reason.len() > MAX_SECRET_REASON_BYTES
            || self.reason.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(domain_err(
                &format!("{prefix}_lease_reason"),
                "credential_lease",
                "Credential lease requires a bounded single-line access reason",
            ));
        }
        if self.pinned_digest.len() != 64
            || !self
                .pinned_digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(domain_err(
                &format!("{prefix}_lease_digest"),
                "credential_lease",
                "Credential lease requires a 64-char lowercase BLAKE3 digest",
            ));
        }
        if self.max_ttl_ms == 0 || self.max_ttl_ms > MAX_CREDENTIAL_LEASE_TTL_MS {
            return Err(domain_err(
                &format!("{prefix}_lease_ttl"),
                "credential_lease",
                "Credential lease TTL is zero or exceeds maximum policy bound",
            ));
        }
        Ok(())
    }
}

/// Time-bounded, zeroized, redacted credential lease; deliberately neither `Clone` nor serializable.
pub struct CredentialLease {
    lease_id: String,
    audience: String,
    scope: String,
    pinned_digest: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
    material: ResolvedSecret,
}

impl fmt::Debug for CredentialLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CredentialLease")
            .field("lease_id", &self.lease_id)
            .field("audience", &self.audience)
            .field("scope", &self.scope)
            .field("issued_at_ms", &self.issued_at_ms)
            .field("expires_at_ms", &self.expires_at_ms)
            .field("material", &"[REDACTED]")
            .finish()
    }
}

impl CredentialLease {
    /// Admit a leased credential with strict TTL and expiry validation.
    ///
    /// # Errors
    /// Returns a domain [`PortFailure`] if the spec is invalid, TTL is exceeded,
    /// `expires_at_ms <= issued_at_ms`, or the lease is already expired at `now_ms`.
    // r[impl kiln.eco.infra.credentials]
    // r[impl kiln.eco.infra.credentials.expired]
    pub fn admit(
        prefix: &str,
        spec: CredentialLeaseSpec,
        expires_at_ms: u64,
        now_ms: u64,
        material: ResolvedSecret,
    ) -> PortResult<Self> {
        spec.validate(prefix)?;
        let Some(ttl_ms) = expires_at_ms.checked_sub(spec.issued_at_ms) else {
            return Err(domain_err(
                &format!("{prefix}_lease_expiry_order"),
                "credential_lease",
                "Credential lease expiry precedes issuance timestamp",
            ));
        };
        if ttl_ms == 0 || ttl_ms > spec.max_ttl_ms {
            return Err(domain_err(
                &format!("{prefix}_lease_ttl_exceeded"),
                "credential_lease",
                "Credential lease lifetime exceeds requested max TTL",
            ));
        }
        let lease = Self {
            lease_id: spec.lease_id,
            audience: spec.audience,
            scope: spec.scope,
            pinned_digest: spec.pinned_digest,
            issued_at_ms: spec.issued_at_ms,
            expires_at_ms,
            material,
        };
        lease.verify_active(prefix, now_ms)?;
        Ok(lease)
    }

    /// Return the lease identifier.
    #[must_use]
    pub fn lease_id(&self) -> &str {
        &self.lease_id
    }

    /// Return the lease audience.
    #[must_use]
    pub fn audience(&self) -> &str {
        &self.audience
    }

    /// Return the lease scope.
    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Return the pinned BLAKE3 digest of the issuing credential helper/config.
    #[must_use]
    pub fn pinned_digest(&self) -> &str {
        &self.pinned_digest
    }

    /// Return the lease expiry timestamp in Unix milliseconds.
    #[must_use]
    pub const fn expires_at_ms(&self) -> u64 {
        self.expires_at_ms
    }

    /// Verify that this lease has not expired at `now_ms` before opening any network socket.
    ///
    /// # Errors
    /// Returns a domain [`PortFailure`] (`{prefix}_lease_expired`) when `now_ms >= expires_at_ms`
    /// or `now_ms < issued_at_ms`.
    // r[impl kiln.eco.infra.credentials.expired]
    pub fn verify_active(&self, prefix: &str, now_ms: u64) -> PortResult<()> {
        if now_ms < self.issued_at_ms {
            return Err(domain_err(
                &format!("{prefix}_lease_not_yet_valid"),
                "credential_lease",
                "Credential lease is not yet valid at current clock",
            ));
        }
        if now_ms >= self.expires_at_ms {
            return Err(domain_err(
                &format!("{prefix}_lease_expired"),
                "credential_lease",
                "Credential lease has expired and must be re-acquired before dispatch",
            ));
        }
        Ok(())
    }

    /// Borrow the active secret bytes only after enforcing lease expiry at `now_ms`.
    ///
    /// # Errors
    /// Returns `{prefix}_lease_expired` if the lease is expired at `now_ms`.
    pub fn active_secret_bytes(&self, prefix: &str, now_ms: u64) -> PortResult<&[u8]> {
        self.verify_active(prefix, now_ms)?;
        Ok(self.material.as_bytes())
    }

    /// Verify a webhook HMAC-SHA256 digest in constant time using this leased secret,
    /// failing closed if the lease is expired at `now_ms`.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if the lease is expired or not yet valid at `now_ms`.
    // r[impl kiln.eco.infra.credentials.expired]
    // r[impl kiln.eco.infra.credentials.redacted]
    pub fn verify_webhook_hmac(
        &self,
        prefix: &str,
        now_ms: u64,
        signature: &str,
        body: &[u8],
        require_sha256_prefix: bool,
    ) -> PortResult<bool> {
        let secret = self.active_secret_bytes(prefix, now_ms)?;
        Ok(webhook::verify_hmac_sha256_hex(
            signature,
            body,
            secret,
            require_sha256_prefix,
        ))
    }

    /// Constant-time comparison against `candidate` while enforcing lease expiry.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if the lease is expired or not yet valid at `now_ms`.
    pub fn constant_time_eq_active(
        &self,
        prefix: &str,
        now_ms: u64,
        candidate: &[u8],
    ) -> PortResult<bool> {
        self.verify_active(prefix, now_ms)?;
        Ok(self.material.constant_time_eq(candidate))
    }
}

/// Convenience helper checking whether a `PortFailure` represents a credential lease expiry denial.
#[must_use]
pub fn is_lease_expired_failure(failure: &PortFailure) -> bool {
    matches!(
        failure,
        PortFailure::Domain(diag) if diag.code.ends_with("_lease_expired")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> CredentialLeaseSpec {
        CredentialLeaseSpec {
            lease_id: "lease-github-001".to_owned(),
            audience: "github-api".to_owned(),
            scope: "repo-status-write".to_owned(),
            reason: "publish verified CI commit status".to_owned(),
            pinned_digest: "a".repeat(64),
            issued_at_ms: 1_000_000,
            max_ttl_ms: 60_000,
        }
    }

    // r[verify kiln.eco.infra.credentials]
    // r[verify kiln.eco.infra.credentials.expired]
    // r[verify kiln.eco.infra.credentials.redacted]
    #[test]
    fn credential_lease_enforces_expiry_ttl_redaction_and_constant_time_hmac() {
        let raw_secret = b"ghp_super_secret_leased_value_999";
        let secret = ResolvedSecret::from_bytes_for("github", raw_secret.to_vec())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let lease = CredentialLease::admit("github", sample_spec(), 1_060_000, 1_005_000, secret)
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Debug representation MUST redact raw material.
        let debug_repr = format!("{lease:?}");
        assert!(debug_repr.contains("[REDACTED]"), "{debug_repr}");
        assert!(!debug_repr.contains("ghp_super_secret_leased_value_999"));
        assert_eq!(lease.lease_id(), "lease-github-001");
        assert_eq!(lease.audience(), "github-api");
        assert_eq!(lease.scope(), "repo-status-write");
        assert_eq!(lease.expires_at_ms(), 1_060_000);

        // Active lease verifies HMAC in constant time.
        let body = br#"{"action":"opened"}"#;
        let sig = webhook::sign_hmac_sha256_hex(body, raw_secret, true)
            .unwrap_or_else(|| unreachable!("valid secret must sign"));
        assert_eq!(
            lease.verify_webhook_hmac("github", 1_059_999, &sig, body, true),
            Ok(true)
        );
        assert_eq!(
            lease.verify_webhook_hmac("github", 1_059_999, &sig, b"tampered", true),
            Ok(false)
        );
        assert_eq!(
            lease.constant_time_eq_active("github", 1_059_999, raw_secret),
            Ok(true)
        );
        assert_eq!(
            lease.constant_time_eq_active("github", 1_059_999, b"wrong"),
            Ok(false)
        );

        // Expired lease fails closed before any socket or HMAC verification.
        let expired_err = lease
            .verify_webhook_hmac("github", 1_060_000, &sig, body, true)
            .err()
            .unwrap_or_else(|| unreachable!("expired lease must fail closed"));
        assert!(is_lease_expired_failure(&expired_err));
        assert!(!format!("{expired_err:?}").contains("ghp_super_secret_leased_value_999"));

        assert!(lease.active_secret_bytes("github", 1_060_001).is_err());
        assert!(lease.verify_active("github", 999_999).is_err());
    }

    // r[verify kiln.eco.infra.credentials]
    // r[verify kiln.eco.infra.credentials.expired]
    #[test]
    fn credential_lease_rejects_over_ttl_bad_digest_and_already_expired() {
        let mk_secret = || {
            ResolvedSecret::from_bytes_for("gitea", b"gitea-leased-tok".to_vec())
                .unwrap_or_else(|e| unreachable!("{e:?}"))
        };

        // Already expired at admission time.
        let err = CredentialLease::admit("gitea", sample_spec(), 1_060_000, 1_060_000, mk_secret())
            .err()
            .unwrap_or_else(|| unreachable!("expired at admission must fail"));
        assert!(is_lease_expired_failure(&err));

        // Exceeds requested max_ttl_ms.
        assert!(
            CredentialLease::admit("gitea", sample_spec(), 1_060_001, 1_000_000, mk_secret())
                .is_err()
        );

        // Exceeds global MAX_CREDENTIAL_LEASE_TTL_MS.
        let mut over_max = sample_spec();
        over_max.max_ttl_ms = MAX_CREDENTIAL_LEASE_TTL_MS.saturating_add(1);
        assert!(
            CredentialLease::admit("gitea", over_max, 1_060_000, 1_000_000, mk_secret()).is_err()
        );

        // Bad pinned BLAKE3 digest.
        let mut bad_digest = sample_spec();
        bad_digest.pinned_digest = "not-blake3".to_owned();
        assert!(
            CredentialLease::admit("gitea", bad_digest, 1_060_000, 1_000_000, mk_secret()).is_err()
        );

        // Control char in access reason.
        let mut bad_reason = sample_spec();
        bad_reason.reason = "line1\nline2".to_owned();
        assert!(
            CredentialLease::admit("gitea", bad_reason, 1_060_000, 1_000_000, mk_secret()).is_err()
        );
    }
}
