//! Ed25519 OIDC JWT and UCAN Workload Identity issuer shell.
//!
//! Owns the ephemeral Ed25519 signing key and CSPRNG key generation while
//! delegating all policy checks, claim validation, deterministic `jti`
//! derivation, discovery metadata, and JWKS encoding to the pure
//! `kiln_core::fleet::workload_identity` state machine.

use std::fmt;

use ed25519_dalek::{Signer, SigningKey};
use kiln_core::fleet::workload_identity::{
    DEFAULT_WORKLOAD_TOKEN_TTL_SECS, JwksDocument, MAX_WORKLOAD_TOKEN_TTL_SECS,
    OidcDiscoveryDocument, PreparedWorkloadToken, WorkloadIdentityPolicy, WorkloadTokenRequest,
    assemble_signed_jwt, build_ed25519_jwks, build_oidc_discovery, prepare_workload_token,
};
use kiln_core::types::Diagnostic;

const KID_HEX_LEN: usize = 16;

/// Default allowed OIDC/UCAN audiences for a fleet service workload issuer.
pub const DEFAULT_WORKLOAD_AUDIENCES: &[&str] =
    &["kiln-deploy", "aws", "gcp", "vault", "nix-cache"];

fn format_diagnostic(diagnostic: Diagnostic) -> String {
    format!("{}: {}", diagnostic.code, diagnostic.message)
}

/// Shell issuer holding an Ed25519 signing key and workload identity policy.
pub struct WorkloadIdentityIssuer {
    signing_key: SigningKey,
    kid: String,
    policy: WorkloadIdentityPolicy,
}

impl fmt::Debug for WorkloadIdentityIssuer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkloadIdentityIssuer")
            .field("kid", &self.kid)
            .field("policy", &self.policy)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl WorkloadIdentityIssuer {
    /// Construct a new ephemeral Ed25519 workload identity issuer using OS
    /// randomness (`getrandom::fill`) and a deterministic BLAKE3 `kid`.
    ///
    /// # Errors
    /// Returns a diagnostic string when `issuer_url` is invalid or OS
    /// randomness is unavailable.
    pub fn new_ephemeral(
        issuer_url: String,
        allowed_audiences: Vec<String>,
    ) -> Result<Self, String> {
        // Validate the issuer URL up front so configuration errors fail early.
        let _ = build_oidc_discovery(&issuer_url).map_err(format_diagnostic)?;

        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed)
            .map_err(|error| format!("workload_identity_entropy: getrandom failed: {error}"))?;
        let signing_key = SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let kid: String = blake3::hash(verifying_key.as_bytes())
            .to_hex()
            .as_str()
            .chars()
            .take(KID_HEX_LEN)
            .collect();

        let policy = WorkloadIdentityPolicy {
            issuer_url,
            allowed_audiences,
            default_ttl_secs: DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
            max_ttl_secs: MAX_WORKLOAD_TOKEN_TTL_SECS,
            allow_pr_issuance: false,
        };

        Ok(Self {
            signing_key,
            kid,
            policy,
        })
    }

    /// Return the active JWS key identifier (`kid`).
    #[must_use]
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Return the active workload identity policy.
    #[must_use]
    pub const fn policy(&self) -> &WorkloadIdentityPolicy {
        &self.policy
    }

    /// Build the OpenID Connect Discovery 1.0 metadata document for this issuer.
    ///
    /// # Errors
    /// Returns a diagnostic string if the configured issuer URL fails validation.
    pub fn discovery_document(&self) -> Result<OidcDiscoveryDocument, String> {
        build_oidc_discovery(&self.policy.issuer_url).map_err(format_diagnostic)
    }

    /// Build the Ed25519 OKP JSON Web Key Set containing this issuer's public key.
    ///
    /// # Errors
    /// Returns a diagnostic string if the issuer's `kid` fails validation.
    pub fn jwks_document(&self) -> Result<JwksDocument, String> {
        let verifying_key = self.signing_key.verifying_key();
        build_ed25519_jwks(&self.kid, verifying_key.as_bytes()).map_err(format_diagnostic)
    }

    /// Validate `request` against policy and sign a compact EdDSA JWT or UCAN.
    ///
    /// # Errors
    /// Returns a `"code: message"` diagnostic string when policy or input
    /// validation refuses issuance.
    pub fn issue_token(
        &self,
        request: &WorkloadTokenRequest,
        now_ms: u64,
    ) -> Result<(String, PreparedWorkloadToken), String> {
        let prepared = prepare_workload_token(&self.policy, request, now_ms, &self.kid, None)
            .map_err(format_diagnostic)?;
        let signature = self.signing_key.sign(prepared.signing_input.as_bytes());
        let signed = assemble_signed_jwt(&prepared, &signature.to_bytes());
        Ok((signed, prepared))
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signature, VerifyingKey};
    use kiln_core::fleet::workload_identity::{
        UcanCapability, WorkloadTokenFormat, WorkloadTokenRequest,
    };

    use super::*;

    fn decode_sextet(byte: u8) -> Result<u8, String> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'-' => Ok(62),
            b'_' => Ok(63),
            _ => Err(format!("invalid base64url byte: {byte}")),
        }
    }

    fn base64url_decode_nopad(input: &str) -> Result<Vec<u8>, String> {
        let bytes = input.as_bytes();
        if bytes.len() % 4 == 1 {
            return Err("invalid base64url length".to_owned());
        }
        let mut out = Vec::with_capacity((bytes.len() / 4) * 3 + 3);
        for chunk in bytes.chunks(4) {
            match (
                chunk.first().copied(),
                chunk.get(1).copied(),
                chunk.get(2).copied(),
                chunk.get(3).copied(),
            ) {
                (Some(c0), Some(c1), Some(c2), Some(c3)) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    let s2 = decode_sextet(c2)?;
                    let s3 = decode_sextet(c3)?;
                    out.push((s0 << 2) | (s1 >> 4));
                    out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                    out.push(((s2 & 0x03) << 6) | s3);
                }
                (Some(c0), Some(c1), Some(c2), None) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    let s2 = decode_sextet(c2)?;
                    out.push((s0 << 2) | (s1 >> 4));
                    out.push(((s1 & 0x0f) << 4) | (s2 >> 2));
                }
                (Some(c0), Some(c1), None, None) => {
                    let s0 = decode_sextet(c0)?;
                    let s1 = decode_sextet(c1)?;
                    out.push((s0 << 2) | (s1 >> 4));
                }
                _ => return Err("invalid base64url chunk".to_owned()),
            }
        }
        Ok(out)
    }

    fn verify_jwt_with_jwks(jwt: &str, jwks: &JwksDocument) -> Result<serde_json::Value, String> {
        let mut parts = jwt.split('.');
        let header_b64 = parts.next().ok_or_else(|| "missing header".to_owned())?;
        let payload_b64 = parts.next().ok_or_else(|| "missing payload".to_owned())?;
        let sig_b64 = parts.next().ok_or_else(|| "missing signature".to_owned())?;
        if parts.next().is_some() {
            return Err("unexpected extra JWT segment".to_owned());
        }

        let header_bytes = base64url_decode_nopad(header_b64)?;
        let header: serde_json::Value = serde_json::from_slice(&header_bytes)
            .map_err(|error| format!("invalid header JSON: {error}"))?;
        let kid = header
            .get("kid")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "missing header kid".to_owned())?;

        let jwk = jwks
            .keys
            .iter()
            .find(|entry| entry.kid == kid)
            .ok_or_else(|| format!("unknown kid {kid}"))?;
        let pub_bytes: [u8; 32] = base64url_decode_nopad(&jwk.x)?
            .try_into()
            .map_err(|_| "JWK x must decode to 32 bytes".to_owned())?;
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes)
            .map_err(|error| format!("invalid verifying key: {error}"))?;

        let sig_bytes: [u8; 64] = base64url_decode_nopad(sig_b64)?
            .try_into()
            .map_err(|_| "signature must decode to 64 bytes".to_owned())?;
        let signature = Signature::from_bytes(&sig_bytes);

        let signing_input = format!("{header_b64}.{payload_b64}");
        verifying_key
            .verify_strict(signing_input.as_bytes(), &signature)
            .map_err(|error| format!("verify_strict failed: {error}"))?;

        let payload_bytes = base64url_decode_nopad(payload_b64)?;
        serde_json::from_slice(&payload_bytes)
            .map_err(|error| format!("invalid payload JSON: {error}"))
    }

    fn sample_request(format: WorkloadTokenFormat) -> WorkloadTokenRequest {
        WorkloadTokenRequest {
            audience: "kiln-deploy".to_owned(),
            format,
            repository: "OnixResearch/kiln".to_owned(),
            revision: "deadbeef12345678".to_owned(),
            branch: "main".to_owned(),
            candidate_id: "cand-001".to_owned(),
            attempt_id: Some("attempt-001".to_owned()),
            fence: Some(42),
            is_pull_request: false,
            actor: "aspen1".to_owned(),
            requested_ttl_secs: Some(120),
            requested_capabilities: match format {
                WorkloadTokenFormat::OidcJwt => Vec::new(),
                WorkloadTokenFormat::Ucan => vec![UcanCapability {
                    with: "kiln://repo/OnixResearch/kiln".to_owned(),
                    can: "deploy/push".to_owned(),
                }],
            },
        }
    }

    #[test]
    fn oidc_jwt_and_ucan_tokens_verify_strict_against_exported_jwks() -> Result<(), String> {
        let issuer = WorkloadIdentityIssuer::new_ephemeral(
            "https://kiln.internal:8095".to_owned(),
            vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()],
        )?;
        assert_eq!(issuer.kid().len(), KID_HEX_LEN);

        // Debug output must redact raw signing key bytes.
        let debug_text = format!("{issuer:?}");
        assert!(debug_text.contains("<redacted>"));
        assert!(debug_text.contains(issuer.kid()));

        let discovery = issuer.discovery_document()?;
        assert_eq!(discovery.issuer, "https://kiln.internal:8095");
        assert_eq!(discovery.jwks_uri, "https://kiln.internal:8095/jwks.json");
        assert_eq!(
            discovery.id_token_signing_alg_values_supported,
            vec!["EdDSA"]
        );

        let jwks = issuer.jwks_document()?;
        assert_eq!(jwks.keys.len(), 1);
        let jwk = jwks
            .keys
            .first()
            .ok_or_else(|| "missing jwk entry".to_owned())?;
        assert_eq!(jwk.kty, "OKP");
        assert_eq!(jwk.crv, "Ed25519");
        assert_eq!(jwk.alg, "EdDSA");
        assert_eq!(jwk.kid, issuer.kid());

        let now_ms = 1_750_000_000_000;
        let (oidc_jwt, prepared_oidc) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;
        let oidc_claims = verify_jwt_with_jwks(&oidc_jwt, &jwks)?;
        assert_eq!(
            oidc_claims.get("jti").and_then(serde_json::Value::as_str),
            Some(prepared_oidc.jti.as_str())
        );
        assert_eq!(
            oidc_claims.get("aud").and_then(serde_json::Value::as_str),
            Some("kiln-deploy")
        );
        assert_eq!(
            oidc_claims
                .get("candidate_id")
                .and_then(serde_json::Value::as_str),
            Some("cand-001")
        );

        let (ucan_jwt, prepared_ucan) =
            issuer.issue_token(&sample_request(WorkloadTokenFormat::Ucan), now_ms)?;
        let ucan_claims = verify_jwt_with_jwks(&ucan_jwt, &jwks)?;
        assert_eq!(
            ucan_claims.get("jti").and_then(serde_json::Value::as_str),
            Some(prepared_ucan.jti.as_str())
        );
        assert_eq!(
            ucan_claims
                .get("ucan_version")
                .and_then(serde_json::Value::as_str),
            Some("0.10.0")
        );
        let att_count = ucan_claims
            .get("att")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len);
        assert_eq!(att_count, Some(1));

        Ok(())
    }

    #[test]
    fn policy_refusals_and_tampered_tokens_fail_closed() -> Result<(), String> {
        let bad_issuer =
            WorkloadIdentityIssuer::new_ephemeral("not-a-url".to_owned(), vec!["aws".to_owned()]);
        assert!(bad_issuer.is_err());

        let issuer = WorkloadIdentityIssuer::new_ephemeral(
            "http://britton-desktop:8095".to_owned(),
            vec!["kiln-deploy".to_owned()],
        )?;
        let jwks = issuer.jwks_document()?;
        let now_ms = 1_750_000_000_000;

        // Disallowed audience is refused.
        let mut wrong_aud = sample_request(WorkloadTokenFormat::OidcJwt);
        wrong_aud.audience = "untrusted-cloud".to_owned();
        let err = issuer.issue_token(&wrong_aud, now_ms);
        assert!(
            err.as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_audience:")),
            "expected audience refusal, got {err:?}"
        );

        // Pull-request issuance is refused by default policy.
        let mut pr_req = sample_request(WorkloadTokenFormat::OidcJwt);
        pr_req.is_pull_request = true;
        let pr_err = issuer.issue_token(&pr_req, now_ms);
        assert!(
            pr_err
                .as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_pr_denied:")),
            "expected PR refusal, got {pr_err:?}"
        );

        // UCAN without capabilities is refused.
        let mut empty_ucan = sample_request(WorkloadTokenFormat::Ucan);
        empty_ucan.requested_capabilities.clear();
        let ucan_err = issuer.issue_token(&empty_ucan, now_ms);
        assert!(
            ucan_err
                .as_ref()
                .is_err_and(|msg| msg.starts_with("workload_identity_ucan_capabilities:")),
            "expected UCAN capability refusal, got {ucan_err:?}"
        );

        // Tampered payload fails Ed25519 verify_strict.
        let (jwt, _) = issuer.issue_token(&sample_request(WorkloadTokenFormat::OidcJwt), now_ms)?;
        let parts: Vec<&str> = jwt.split('.').collect();
        let header = parts.first().copied().ok_or_else(|| "header".to_owned())?;
        let payload = parts.get(1).copied().ok_or_else(|| "payload".to_owned())?;
        let sig = parts.get(2).copied().ok_or_else(|| "sig".to_owned())?;
        let flipped_first = if payload.starts_with('A') { 'B' } else { 'A' };
        let payload_rest = payload.get(1..).unwrap_or_default();
        let tampered = format!("{header}.{flipped_first}{payload_rest}.{sig}");
        assert!(verify_jwt_with_jwks(&tampered, &jwks).is_err());

        Ok(())
    }
}
