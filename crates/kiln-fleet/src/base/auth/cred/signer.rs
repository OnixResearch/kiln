use ed25519_dalek::Signer;

/// Shell issuer holding an active Ed25519 signing key, bounded previous
/// verification keys for zero-downtime key rotation, and workload identity policy.
pub struct WorkloadIdentityIssuer {
    signing_key: ed25519_dalek::SigningKey,
    kid: String,
    previous_keys: Vec<super::material::PreviousVerificationKey>,
    policy: kiln_fleet_core::workload_identity::WorkloadIdentityPolicy,
}

impl std::fmt::Debug for WorkloadIdentityIssuer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let previous_kids: Vec<&str> = self
            .previous_keys
            .iter()
            .map(|entry| entry.kid.as_str())
            .collect();
        formatter
            .debug_struct("WorkloadIdentityIssuer")
            .field("kid", &self.kid)
            .field("previous_kids", &previous_kids)
            .field("policy", &self.policy)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl WorkloadIdentityIssuer {
    /// Construct a new ephemeral Ed25519 workload identity issuer.
    /// # Errors
    /// Returns a diagnostic string when `issuer_url` is invalid or entropy is unavailable.
    pub fn new_ephemeral(
        issuer_url: String,
        allowed_audiences: Vec<String>,
    ) -> Result<Self, String> {
        let _discovery = kiln_fleet_core::workload_identity::build_oidc_discovery(&issuer_url)
            .map_err(super::material::format_diagnostic)?;
        let (signing_key, kid) = super::material::generate_signing_key()?;
        let policy = kiln_fleet_core::workload_identity::WorkloadIdentityPolicy {
            issuer_url,
            allowed_audiences,
            default_ttl_secs: kiln_fleet_core::workload_identity::DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
            max_ttl_secs: kiln_fleet_core::workload_identity::MAX_WORKLOAD_TOKEN_TTL_SECS,
            allow_pr_issuance: false,
        };
        Ok(Self {
            signing_key,
            kid,
            previous_keys: Vec::new(),
            policy,
        })
    }

    /// Load a persisted Ed25519 signing key and verification ring from `key_path`,
    /// or generate and atomically persist (`0o600`) a new key file.
    /// # Errors
    /// Returns a diagnostic string on invalid URL, corrupt/oversized file, or I/O failure.
    pub fn load_or_create(
        key_path: &std::path::Path,
        issuer_url: String,
        allowed_audiences: Vec<String>,
    ) -> Result<Self, String> {
        let _discovery = kiln_fleet_core::workload_identity::build_oidc_discovery(&issuer_url)
            .map_err(super::material::format_diagnostic)?;
        let policy = kiln_fleet_core::workload_identity::WorkloadIdentityPolicy {
            issuer_url,
            allowed_audiences,
            default_ttl_secs: kiln_fleet_core::workload_identity::DEFAULT_WORKLOAD_TOKEN_TTL_SECS,
            max_ttl_secs: kiln_fleet_core::workload_identity::MAX_WORKLOAD_TOKEN_TTL_SECS,
            allow_pr_issuance: false,
        };
        let is_existing = key_path.try_exists().map_err(|error| {
            format!(
                "workload_identity_key_file: cannot inspect {}: {error}",
                key_path.display()
            )
        })?;
        if is_existing {
            load_existing_issuer(key_path, policy)
        } else {
            let (signing_key, kid) = super::material::generate_signing_key()?;
            let previous_keys = Vec::new();
            super::material::persist_keys(key_path, &signing_key, &previous_keys)?;
            Ok(Self {
                signing_key,
                kid,
                previous_keys,
                policy,
            })
        }
    }

    /// Rotate the active Ed25519 signing key while keeping rotated-out public keys in JWKS.
    /// # Errors
    /// Returns a diagnostic string when entropy or atomic persistence fails.
    pub fn rotate_key(&mut self, key_path: Option<&std::path::Path>) -> Result<String, String> {
        let (new_signing_key, new_kid) = super::material::generate_signing_key()?;
        let mut next_previous = Vec::with_capacity(
            self.previous_keys
                .len()
                .saturating_add(1)
                .min(super::MAX_PREVIOUS_VERIFICATION_KEYS),
        );
        let current_pub = self.signing_key.verifying_key().to_bytes();
        if self.kid != new_kid {
            next_previous.push(super::material::PreviousVerificationKey {
                kid: self.kid.clone(),
                public_key_bytes: current_pub,
            });
        }
        for existing in &self.previous_keys {
            if next_previous.len() >= super::MAX_PREVIOUS_VERIFICATION_KEYS {
                break;
            }
            if existing.kid != new_kid && existing.kid != self.kid {
                next_previous.push(existing.clone());
            }
        }
        if let Some(path) = key_path {
            super::material::persist_keys(path, &new_signing_key, &next_previous)?;
        }
        self.signing_key = new_signing_key;
        self.kid = new_kid.clone();
        self.previous_keys = next_previous;
        Ok(new_kid)
    }

    /// Return the active JWS key identifier (`kid`).
    #[must_use]
    pub fn kid(&self) -> &str {
        &self.kid
    }

    /// Return the active workload identity policy.
    #[must_use]
    pub const fn policy(&self) -> &kiln_fleet_core::workload_identity::WorkloadIdentityPolicy {
        &self.policy
    }

    /// Build the OpenID Connect Discovery 1.0 metadata document for this issuer.
    ///
    /// # Errors
    /// Returns a diagnostic string if the configured issuer URL fails validation.
    pub fn discovery_document(
        &self,
    ) -> Result<kiln_fleet_core::workload_identity::OidcDiscoveryDocument, String> {
        kiln_fleet_core::workload_identity::build_oidc_discovery(&self.policy.issuer_url)
            .map_err(super::material::format_diagnostic)
    }

    /// Build the Ed25519 OKP JSON Web Key Set containing active and rotated keys.
    ///
    /// # Errors
    /// Returns a diagnostic string if any key identifier fails validation.
    pub fn jwks_document(
        &self,
    ) -> Result<kiln_fleet_core::workload_identity::JwksDocument, String> {
        let verifying_key = self.signing_key.verifying_key();
        let mut jwks = kiln_fleet_core::workload_identity::build_ed25519_jwks(
            &self.kid,
            verifying_key.as_bytes(),
        )
        .map_err(super::material::format_diagnostic)?;
        for previous in &self.previous_keys {
            if jwks.keys.iter().any(|entry| entry.kid == previous.kid) {
                continue;
            }
            let extra = kiln_fleet_core::workload_identity::build_ed25519_jwks(
                &previous.kid,
                &previous.public_key_bytes,
            )
            .map_err(super::material::format_diagnostic)?;
            jwks.keys.extend(extra.keys);
        }
        Ok(jwks)
    }

    /// Validate `request` against policy and sign a compact EdDSA JWT or UCAN.
    ///
    /// # Errors
    /// Returns a `"code: message"` diagnostic string when policy refuses issuance.
    pub fn issue_token(
        &self,
        request: &kiln_fleet_core::workload_identity::WorkloadTokenRequest,
        now_ms: u64,
    ) -> Result<
        (
            String,
            kiln_fleet_core::workload_identity::PreparedWorkloadToken,
        ),
        String,
    > {
        let prepared = kiln_fleet_core::workload_identity::prepare_workload_token(
            &self.policy,
            request,
            now_ms,
            &self.kid,
            None,
        )
        .map_err(super::material::format_diagnostic)?;
        let signature = self.signing_key.sign(prepared.signing_input.as_bytes());
        let signed = kiln_fleet_core::workload_identity::assemble_signed_jwt(
            &prepared,
            &signature.to_bytes(),
        );
        Ok((signed, prepared))
    }

    /// Return the active Ed25519 verifying public key bytes (`[u8; 32]`).
    #[must_use]
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing_key.verifying_key().to_bytes()
    }

    /// Mint a short-lived root `rcan 0.4.1` capability delegation chain.
    ///
    /// # Errors
    /// Returns a diagnostic string when audience, capability, key, or TTL fails validation.
    pub fn issue_rcan_root_delegation(
        &self,
        audience_public_key: &[u8; 32],
        capability: &super::RcanCapability,
        now_secs: u64,
        ttl_secs: u64,
    ) -> Result<Vec<Vec<u8>>, String> {
        if !self
            .policy
            .allowed_audiences
            .iter()
            .any(|allowed| allowed == &capability.audience)
        {
            return Err(format!(
                "workload_identity_audience: audience '{}' is not permitted by issuer policy",
                capability.audience
            ));
        }
        let seed = zeroize::Zeroizing::new(self.signing_key.to_bytes());
        super::mint_rcan_delegation(&super::RcanDelegationMintRequest {
            issuer_seed: &seed,
            audience_public_key,
            capability,
            parent_chain: &[],
            now_secs,
            ttl_secs,
        })
    }
}

fn load_existing_issuer(
    key_path: &std::path::Path,
    policy: kiln_fleet_core::workload_identity::WorkloadIdentityPolicy,
) -> Result<WorkloadIdentityIssuer, String> {
    let bytes = crate::config::read_bounded(key_path, super::MAX_KEY_FILE_BYTES)
        .map_err(|error| format!("workload_identity_key_file: {error}"))?;
    let parsed: super::material::PersistedWorkloadKeys =
        serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "workload_identity_key_file: {} is malformed: {error}",
                key_path.display()
            )
        })?;
    if parsed.schema != super::WORKLOAD_KEY_SCHEMA {
        return Err(format!(
            "workload_identity_key_file: schema must be {}",
            super::WORKLOAD_KEY_SCHEMA
        ));
    }
    if parsed.previous_public_keys_hex.len() > super::MAX_PREVIOUS_VERIFICATION_KEYS {
        return Err(format!(
            "workload_identity_key_file: previous_public_keys_hex exceeds {}",
            super::MAX_PREVIOUS_VERIFICATION_KEYS
        ));
    }
    let active_seed = super::material::decode_hex_32(&parsed.active_seed_hex, "active_seed_hex")?;
    let signing_key = ed25519_dalek::SigningKey::from_bytes(&active_seed);
    let kid = super::material::compute_kid(signing_key.verifying_key().as_bytes());

    let mut previous_keys = Vec::with_capacity(parsed.previous_public_keys_hex.len());
    for hex in &parsed.previous_public_keys_hex {
        let public_key_bytes = super::material::decode_hex_32(hex, "previous_public_keys_hex")?;
        let _verifying =
            ed25519_dalek::VerifyingKey::from_bytes(&public_key_bytes).map_err(|error| {
                format!("workload_identity_key_file: invalid Ed25519 previous public key: {error}")
            })?;
        let prev_kid = super::material::compute_kid(&public_key_bytes);
        previous_keys.push(super::material::PreviousVerificationKey {
            kid: prev_kid,
            public_key_bytes,
        });
    }
    Ok(WorkloadIdentityIssuer {
        signing_key,
        kid,
        previous_keys,
        policy,
    })
}
