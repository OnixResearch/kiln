//! Per-worker short-lived, attenuated UCAN capability tokens backed by
//! `molten-capability-authority-core` and Ed25519 signatures.

use base64::Engine as _;
use ed25519_dalek::Signer as _;
use molten_capability_authority_core::credential::tokens::{
    CapabilityProofset, CapabilityRequest, CapabilityToken, DECISION_PASS, UcanVerificationChecks,
    UcanVerificationInput, admit_capability, capability_proofset_value,
    parse_ucan_verification_receipt_value, ucan_verification_receipt,
};
use molten_capability_authority_core::delegation::{
    AuthorityAdmissionInput, AuthorityGrantCurrentnessInput, Capability, ContextValueInput,
    IdentityValueInput, Revocation, RevocationValueInput, admit_authority, admit_capability_scope,
    authority_grant_currentness, bound_authority_ref, cleanup_for_revocation, context_value,
    identity_value, parse_context, parse_identity, parse_revocation, revocation_hits_context,
    revocation_value,
};
use molten_preserves_core::build::{canonical_hash, record, string};
use molten_preserves_core::identity::validate_ref;
use molten_preserves_core::model::PackedValue;

// r[impl kiln.aspen_molten.capability_auth]
pub(crate) const WORKER_UCAN_PREFIX: &str = "kiln-ucan.v1.";
pub(crate) const WORKER_UCAN_SCHEMA: &str = "kiln.worker-ucan.v1";
pub(crate) const MAX_WORKER_TOKEN_TTL_MS: u64 = 15 * 60 * 1_000;

const MAX_CAPABILITY_TOKEN_BYTES: usize = 16_384;
const MAX_ABILITIES_PER_TOKEN: usize = 16;
const MAX_DELEGATION_REFS: usize = 8;
const MAX_CAVEATS: usize = 16;
const MAX_TRACKED_GRANTS: usize = 4_096;
const MAX_TRACKED_REVOCATIONS: usize = 4_096;
const MAX_IDENT_BYTES: usize = 128;
const SIGNING_DOMAIN_SEPARATOR: &[u8] = b"kiln.web.worker-ucan.v1\0";
const PASS_DECISION: &str = "pass";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) enum WorkerAbility {
    LogAppend,
    ArtifactUpload,
    CacheRead,
    CacheWrite,
    ReportUpload,
    TelemetryUpload,
    ExecutionBinding,
    RunLookup,
    Heartbeat,
    SnapshotRead,
}

impl WorkerAbility {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "jobrunner.log_chunk" | "log:append" => Some(Self::LogAppend),
            "jobrunner.artifact_upload" | "artifact:upload" => Some(Self::ArtifactUpload),
            "jobrunner.cache_restore" | "cache:read" => Some(Self::CacheRead),
            "jobrunner.cache_publish" | "cache:write" => Some(Self::CacheWrite),
            "jobrunner.report_upload" | "report:upload" => Some(Self::ReportUpload),
            "jobrunner.telemetry_upload" | "telemetry:upload" => Some(Self::TelemetryUpload),
            "jobrunner.execution_binding" | "execution:binding" => Some(Self::ExecutionBinding),
            "jobrunner.run_lookup" | "run:lookup" => Some(Self::RunLookup),
            "jobrunner.worker_heartbeat" | "worker:heartbeat" => Some(Self::Heartbeat),
            "jobrunner.snapshot_read" | "snapshot:read" => Some(Self::SnapshotRead),
            _ => None,
        }
    }

    pub(crate) const fn canonical_name(self) -> &'static str {
        match self {
            Self::LogAppend => "jobrunner.log_chunk",
            Self::ArtifactUpload => "jobrunner.artifact_upload",
            Self::CacheRead => "jobrunner.cache_restore",
            Self::CacheWrite => "jobrunner.cache_publish",
            Self::ReportUpload => "jobrunner.report_upload",
            Self::TelemetryUpload => "jobrunner.telemetry_upload",
            Self::ExecutionBinding => "jobrunner.execution_binding",
            Self::RunLookup => "jobrunner.run_lookup",
            Self::Heartbeat => "jobrunner.worker_heartbeat",
            Self::SnapshotRead => "jobrunner.snapshot_read",
        }
    }

    pub(crate) const fn token_kind(self) -> &'static str {
        match self {
            Self::CacheRead | Self::ExecutionBinding | Self::RunLookup | Self::SnapshotRead => {
                "read-token"
            }
            Self::LogAppend
            | Self::ArtifactUpload
            | Self::CacheWrite
            | Self::ReportUpload
            | Self::TelemetryUpload
            | Self::Heartbeat => "write-token",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkerRouteScope {
    pub(crate) resource: String,
    pub(crate) ability: WorkerAbility,
    pub(crate) expected_host_target: Option<String>,
}

impl WorkerRouteScope {
    pub(crate) fn for_run(
        run_id: &str,
        ability: WorkerAbility,
    ) -> Result<Self, CapabilityAuthError> {
        if !valid_scope_segment(run_id) {
            return Err(CapabilityAuthError::Malformed);
        }
        Ok(Self {
            resource: format!("run:{run_id}"),
            ability,
            expected_host_target: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_project(
        project_id: &str,
        ability: WorkerAbility,
    ) -> Result<Self, CapabilityAuthError> {
        if !valid_scope_segment(project_id) {
            return Err(CapabilityAuthError::Malformed);
        }
        Ok(Self {
            resource: format!("project:{project_id}"),
            ability,
            expected_host_target: None,
        })
    }

    pub(crate) fn with_host_target(mut self, host_target: impl Into<String>) -> Self {
        self.expected_host_target = Some(host_target.into());
        self
    }

    pub(crate) fn from_http(method: &str, target: &str) -> Option<Self> {
        let (path, query) = match target.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (target, None),
        };
        if method == "GET" && path == "/api/runs" {
            let project_id = parse_worker_run_lookup_project(query?)?;
            return Some(Self {
                resource: format!("project:{project_id}"),
                ability: WorkerAbility::RunLookup,
                expected_host_target: None,
            });
        }
        if query.is_some() {
            return None;
        }
        if method == "POST" && path == "/api/workers/heartbeat" {
            return Some(Self {
                resource: "worker:heartbeat".to_owned(),
                ability: WorkerAbility::Heartbeat,
                expected_host_target: None,
            });
        }
        if method == "GET"
            && let Some(rest) = path.strip_prefix("/api/snapshots/")
        {
            let mut segments = rest.split('/');
            let project_id = segments.next()?;
            let revision = segments.next()?;
            if segments.next().is_some()
                || !valid_scope_segment(project_id)
                || !valid_scope_segment(revision)
            {
                return None;
            }
            return Some(Self {
                resource: format!("project:{project_id}"),
                ability: WorkerAbility::SnapshotRead,
                expected_host_target: None,
            });
        }
        let rest = path.strip_prefix("/api/runs/")?;
        let mut segments = rest.split('/');
        let run_id = segments.next()?;
        let resource = segments.next()?;
        let sub = segments.next();
        if segments.next().is_some() || !valid_scope_segment(run_id) {
            return None;
        }
        let ability = match (method, resource, sub) {
            ("GET", "execution-binding", None) => WorkerAbility::ExecutionBinding,
            ("POST", "logs", None) => WorkerAbility::LogAppend,
            ("POST", "artifacts", None) => WorkerAbility::ArtifactUpload,
            ("POST", "reports", None) => WorkerAbility::ReportUpload,
            ("POST", "telemetry", None) => WorkerAbility::TelemetryUpload,
            ("POST", "cache", Some("restore")) => WorkerAbility::CacheRead,
            ("POST", "cache", Some("publish")) => WorkerAbility::CacheWrite,
            _ => return None,
        };
        Some(Self {
            resource: format!("run:{run_id}"),
            ability,
            expected_host_target: None,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct WorkerTokenIssueRequest {
    pub(crate) worker_id: String,
    pub(crate) host_target: String,
    pub(crate) session_id: String,
    pub(crate) resource: String,
    pub(crate) abilities: Vec<WorkerAbility>,
    pub(crate) parent_delegation_refs: Vec<String>,
    pub(crate) not_before_ms: u64,
    pub(crate) ttl_ms: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct IssuedWorkerToken {
    pub(crate) bearer: String,
    pub(crate) token_id: String,
    pub(crate) subject_ref: String,
    pub(crate) context_ref: String,
    pub(crate) key_ref: String,
    pub(crate) delegation_refs: Vec<String>,
    pub(crate) not_before_ms: u64,
    pub(crate) expires_at_ms: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedWorkerGrant {
    pub(crate) principal: crate::access::Principal,
    pub(crate) host_target: String,
    pub(crate) resource: String,
    pub(crate) ability: WorkerAbility,
    pub(crate) subject_ref: String,
    pub(crate) context_ref: String,
    pub(crate) authority_receipt_ref: String,
    pub(crate) capability_receipt_ref: String,
    pub(crate) ucan_receipt_ref: String,
}

#[derive(Clone, Debug)]
pub(crate) struct RevocationSweepReceipt {
    pub(crate) revocation_ref: String,
    pub(crate) cleanup_receipt_ref: String,
    pub(crate) removed_assertions: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RevocationTarget<'a> {
    Context(&'a str),
    Delegation(&'a str),
    Principal(&'a str),
    Key(&'a str),
}

impl<'a> RevocationTarget<'a> {
    const fn as_kind_and_ref(self) -> (&'static str, &'a str) {
        match self {
            Self::Context(target) => ("authority-context", target),
            Self::Delegation(target) => ("delegation", target),
            Self::Principal(target) => ("principal", target),
            Self::Key(target) => ("key", target),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CapabilityAuthError {
    #[cfg(test)]
    StaticWorkerSecretRejected,
    Malformed,
    InvalidSignature,
    StaleKey,
    AudienceMismatch,
    HostMismatch,
    NotYetValid,
    Expired,
    Revoked,
    ScopeDenied,
    AuthorityDenied,
    CapacityExceeded,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerCapabilityEnvelope {
    schema: String,
    token_id: String,
    worker_id: String,
    host_target: String,
    audience: String,
    session_id: String,
    resource: String,
    abilities: Vec<String>,
    delegation_refs: Vec<String>,
    caveats: Vec<String>,
    not_before_ms: u64,
    expires_at_ms: u64,
    key_ref: String,
}

struct AuthorityState {
    current_key_refs: Vec<String>,
    revocations: Vec<PackedValue>,
    active_grants: Vec<PackedValue>,
}

// r[impl kiln.aspen_molten.capability_auth]
pub(crate) struct WorkerCapabilityAuthority {
    signing_key: ed25519_dalek::SigningKey,
    verifying_key: ed25519_dalek::VerifyingKey,
    key_ref: String,
    issuer_ref: String,
    root_delegation_ref: String,
    policy_ref: String,
    audience: String,
    minimum_epoch_ms: u64,
    nonce_counter: std::sync::atomic::AtomicU64,
    state: std::sync::Mutex<AuthorityState>,
}

impl std::fmt::Debug for WorkerCapabilityAuthority {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkerCapabilityAuthority")
            .field("key_ref", &self.key_ref)
            .field("issuer_ref", &self.issuer_ref)
            .field("audience", &self.audience)
            .finish_non_exhaustive()
    }
}

struct BuiltEnvelopeAuthority {
    subject_ref: String,
    session_ref: String,
    context_ref: String,
    context_value: PackedValue,
    context: molten_capability_authority_core::delegation::Context,
    abilities: Vec<WorkerAbility>,
}

struct AuthoritySnapshot {
    current_key_refs: Vec<String>,
    revocation_values: Vec<PackedValue>,
    parsed_revocations: Vec<Revocation>,
}

impl WorkerCapabilityAuthority {
    pub(crate) fn from_seed(seed: [u8; 32], audience: &str) -> Result<Self, String> {
        let probe = Self::from_seed_unchecked(seed, audience)?;
        probe.preflight_self_check()?;
        Self::from_seed_unchecked(seed, audience)
    }

    fn from_seed_unchecked(seed: [u8; 32], audience: &str) -> Result<Self, String> {
        if audience.trim().is_empty() || audience.len() > MAX_IDENT_BYTES {
            return Err("worker capability authority audience invalid".to_owned());
        }
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let verifying_key = signing_key.verifying_key();
        let key_ref = blake3_ref(verifying_key.as_bytes());
        let issuer_val = identity_value(IdentityValueInput {
            identity_type: "service",
            id: "kiln-web-service:worker-capability-authority",
            display_name: "Kiln Worker Capability Authority",
            key_refs: std::slice::from_ref(&key_ref),
            parent_refs: &[],
            metadata_refs: &[],
        })
        .map_err(|error| format!("worker capability authority issuer rejected: {error}"))?;
        let issuer = parse_identity(&issuer_val)
            .map_err(|error| format!("worker capability authority issuer malformed: {error}"))?;
        let root_delegation_ref = canonical_hash(&record(
            "kiln-worker-root-delegation-v1",
            vec![
                string(&issuer.identity_ref),
                string(audience),
                string(&key_ref),
            ],
        ));
        let policy_ref = canonical_hash(&record(
            "kiln-worker-capability-policy-v1",
            vec![string(WORKER_UCAN_SCHEMA), string(audience)],
        ));
        Ok(Self {
            signing_key,
            verifying_key,
            key_ref: key_ref.clone(),
            issuer_ref: issuer.identity_ref,
            root_delegation_ref,
            policy_ref,
            audience: audience.to_owned(),
            minimum_epoch_ms: 0,
            nonce_counter: std::sync::atomic::AtomicU64::new(1),
            state: std::sync::Mutex::new(AuthorityState {
                current_key_refs: vec![key_ref],
                revocations: Vec::new(),
                active_grants: Vec::new(),
            }),
        })
    }

    fn preflight_self_check(&self) -> Result<(), String> {
        let issued = self
            .issue_token(&WorkerTokenIssueRequest {
                worker_id: "worker:preflight-probe".to_owned(),
                host_target: "preflight".to_owned(),
                session_id: "preflight-session".to_owned(),
                resource: "run:preflight".to_owned(),
                abilities: vec![WorkerAbility::LogAppend],
                parent_delegation_refs: Vec::new(),
                not_before_ms: 1_000,
                ttl_ms: 60_000,
            })
            .map_err(|error| format!("worker capability preflight issuance failed: {error:?}"))?;
        let scope = WorkerRouteScope::for_run("preflight", WorkerAbility::LogAppend)
            .map_err(|error| format!("worker capability preflight scope failed: {error:?}"))?
            .with_host_target("preflight");
        let grant = self
            .verify_for_scope(&issued.bearer, &scope, 2_000)
            .map_err(|error| format!("worker capability preflight admit failed: {error:?}"))?;
        let is_receipt_valid = validate_ref(&issued.token_id).is_ok()
            && issued.not_before_ms == 1_000
            && issued.expires_at_ms == 61_000
            && grant.principal.id == "worker:preflight-probe"
            && grant.host_target == "preflight"
            && grant.resource == "run:preflight"
            && grant.ability == WorkerAbility::LogAppend
            && grant.subject_ref == issued.subject_ref
            && grant.context_ref == issued.context_ref
            && validate_ref(&grant.authority_receipt_ref).is_ok()
            && validate_ref(&grant.capability_receipt_ref).is_ok()
            && validate_ref(&grant.ucan_receipt_ref).is_ok();
        if !is_receipt_valid {
            return Err("worker capability preflight receipt invariants failed".to_owned());
        }
        let sweep = self
            .revoke(
                RevocationTarget::Context(&issued.context_ref),
                "preflight-self-check",
                2_000,
            )
            .map_err(|error| format!("worker capability preflight revoke failed: {error:?}"))?;
        if sweep.removed_assertions != 1
            || validate_ref(&sweep.revocation_ref).is_err()
            || validate_ref(&sweep.cleanup_receipt_ref).is_err()
        {
            return Err("worker capability preflight cleanup failed".to_owned());
        }
        if self.verify_for_scope(&issued.bearer, &scope, 2_000).is_ok() {
            return Err("worker capability preflight failed to enforce revocation".to_owned());
        }
        for target in [
            RevocationTarget::Delegation(
                issued
                    .delegation_refs
                    .first()
                    .map_or(self.root_delegation_ref.as_str(), String::as_str),
            ),
            RevocationTarget::Principal(&issued.subject_ref),
            RevocationTarget::Key(&issued.key_ref),
        ] {
            self.revoke(target, "preflight-self-check", 2_000)
                .map_err(|error| format!("worker capability preflight axis failed: {error:?}"))?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn root_delegation_ref(&self) -> &str {
        &self.root_delegation_ref
    }

    #[cfg(test)]
    pub(crate) fn active_grant_count(&self) -> usize {
        self.state
            .lock()
            .map_or(0, |guard| guard.active_grants.len())
    }

    // r[impl kiln.aspen_molten.capability_auth]
    pub(crate) fn issue_token(
        &self,
        request: &WorkerTokenIssueRequest,
    ) -> Result<IssuedWorkerToken, CapabilityAuthError> {
        let (issued, assertion) = self.build_signed_token(request)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if guard.active_grants.len() >= MAX_TRACKED_GRANTS {
            return Err(CapabilityAuthError::CapacityExceeded);
        }
        guard.active_grants.push(assertion);
        Ok(issued)
    }

    /// Mint a short-lived, route-scoped worker UCAN without retaining an
    /// in-memory grant assertion (used by long-running worker clients deriving
    /// per-request capability tokens from the shared worker seed).
    pub(crate) fn issue_stateless_token(
        &self,
        request: &WorkerTokenIssueRequest,
    ) -> Result<IssuedWorkerToken, CapabilityAuthError> {
        let (issued, _assertion) = self.build_signed_token(request)?;
        Ok(issued)
    }

    fn build_signed_token(
        &self,
        request: &WorkerTokenIssueRequest,
    ) -> Result<(IssuedWorkerToken, PackedValue), CapabilityAuthError> {
        validate_worker_id(&request.worker_id)?;
        validate_host_target(&request.host_target)?;
        validate_session_id(&request.session_id)?;
        validate_scoped_resource(&request.resource)?;
        if request.abilities.is_empty() || request.abilities.len() > MAX_ABILITIES_PER_TOKEN {
            return Err(CapabilityAuthError::Malformed);
        }
        if request.ttl_ms == 0 || request.ttl_ms > MAX_WORKER_TOKEN_TTL_MS {
            return Err(CapabilityAuthError::Malformed);
        }
        let expires_at_ms = request
            .not_before_ms
            .checked_add(request.ttl_ms)
            .ok_or(CapabilityAuthError::Malformed)?;
        if request.not_before_ms < self.minimum_epoch_ms || expires_at_ms <= request.not_before_ms {
            return Err(CapabilityAuthError::Malformed);
        }

        let mut canonical_abilities = Vec::with_capacity(request.abilities.len());
        let mut seen_abilities = std::collections::BTreeSet::new();
        for ability in &request.abilities {
            if seen_abilities.insert(*ability) {
                canonical_abilities.push(ability.canonical_name().to_owned());
            }
        }

        let mut delegation_refs = Vec::with_capacity(request.parent_delegation_refs.len() + 1);
        delegation_refs.push(self.root_delegation_ref.clone());
        for parent in &request.parent_delegation_refs {
            validate_ref(parent).map_err(|_| CapabilityAuthError::Malformed)?;
            if !delegation_refs.contains(parent) {
                delegation_refs.push(parent.clone());
            }
        }
        if delegation_refs.len() > MAX_DELEGATION_REFS {
            return Err(CapabilityAuthError::Malformed);
        }

        let seq = self
            .nonce_counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token_id = canonical_hash(&record(
            "kiln-worker-token-nonce-v1",
            vec![
                string(&self.issuer_ref),
                string(&request.worker_id),
                string(&request.host_target),
                string(&request.session_id),
                string(&request.resource),
                string(seq.to_string()),
                string(request.not_before_ms.to_string()),
                string(expires_at_ms.to_string()),
            ],
        ));
        let caveats = vec![
            format!("host:{}", request.host_target),
            format!("audience:{}", self.audience),
        ];
        let envelope = WorkerCapabilityEnvelope {
            schema: WORKER_UCAN_SCHEMA.to_owned(),
            token_id: token_id.clone(),
            worker_id: request.worker_id.clone(),
            host_target: request.host_target.clone(),
            audience: self.audience.clone(),
            session_id: request.session_id.clone(),
            resource: request.resource.clone(),
            abilities: canonical_abilities,
            delegation_refs: delegation_refs.clone(),
            caveats,
            not_before_ms: request.not_before_ms,
            expires_at_ms,
            key_ref: self.key_ref.clone(),
        };

        let payload_bytes =
            serde_json::to_vec(&envelope).map_err(|_| CapabilityAuthError::Malformed)?;
        let built = self.build_envelope_authority(&envelope, &payload_bytes)?;
        let signing_input = domain_signing_input(&payload_bytes);
        let signature = self.signing_key.sign(&signing_input);
        let payload_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&payload_bytes);
        let sig_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let bearer = format!("{WORKER_UCAN_PREFIX}{payload_b64}.{sig_b64}");
        if bearer.len() > MAX_CAPABILITY_TOKEN_BYTES {
            return Err(CapabilityAuthError::Malformed);
        }

        let assertion = record(
            "authority-bound-assertion",
            vec![
                record("authority", vec![string(&built.context_ref)]),
                record("worker", vec![string(&envelope.worker_id)]),
            ],
        );
        Ok((
            IssuedWorkerToken {
                bearer,
                token_id,
                subject_ref: built.subject_ref,
                context_ref: built.context_ref,
                key_ref: self.key_ref.clone(),
                delegation_refs,
                not_before_ms: request.not_before_ms,
                expires_at_ms,
            },
            assertion,
        ))
    }

    pub(crate) fn revoke(
        &self,
        target: RevocationTarget<'_>,
        reason: &str,
        effective_at_ms: u64,
    ) -> Result<RevocationSweepReceipt, CapabilityAuthError> {
        let (target_kind, target_ref) = target.as_kind_and_ref();
        let rev_val = revocation_value(RevocationValueInput {
            target_kind,
            target_ref,
            reason,
            effective_at: effective_at_ms,
            issuer_ref: &self.issuer_ref,
            evidence_refs: &[],
        })
        .map_err(|_| CapabilityAuthError::Malformed)?;
        let parsed = parse_revocation(&rev_val).map_err(|_| CapabilityAuthError::Malformed)?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if guard.revocations.len() >= MAX_TRACKED_REVOCATIONS {
            return Err(CapabilityAuthError::CapacityExceeded);
        }
        let before = guard.active_grants.len();
        let (remaining, cleanup_receipt) = cleanup_for_revocation(
            &guard.active_grants,
            &rev_val,
            effective_at_ms,
            bound_authority_ref,
        )
        .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        let removed_assertions = before.saturating_sub(remaining.len());
        guard.active_grants = remaining;
        if target_kind == "key" {
            guard.current_key_refs.retain(|key| key != target_ref);
        }
        guard.revocations.push(rev_val);
        Ok(RevocationSweepReceipt {
            revocation_ref: parsed.revocation_ref,
            cleanup_receipt_ref: cleanup_receipt.receipt_ref,
            removed_assertions,
        })
    }

    /// Verifies signature, liveness, key currentness, and revocations for a worker token
    /// using its own first attenuated capability scope (for route-independent `authenticate`).
    pub(crate) fn verify_liveness(
        &self,
        raw_token: &str,
        now_ms: u64,
    ) -> Result<VerifiedWorkerGrant, CapabilityAuthError> {
        let (envelope, payload_bytes) = self.decode_and_verify_signature(raw_token)?;
        let first_ability = envelope
            .abilities
            .first()
            .and_then(|raw| WorkerAbility::parse(raw))
            .ok_or(CapabilityAuthError::Malformed)?;
        let scope = WorkerRouteScope {
            resource: envelope.resource.clone(),
            ability: first_ability,
            expected_host_target: Some(envelope.host_target.clone()),
        };
        self.verify_decoded(&envelope, &payload_bytes, raw_token, &scope, now_ms)
    }

    // r[impl kiln.aspen_molten.capability_auth]
    pub(crate) fn verify_for_scope(
        &self,
        raw_token: &str,
        scope: &WorkerRouteScope,
        now_ms: u64,
    ) -> Result<VerifiedWorkerGrant, CapabilityAuthError> {
        let (envelope, payload_bytes) = self.decode_and_verify_signature(raw_token)?;
        self.verify_decoded(&envelope, &payload_bytes, raw_token, scope, now_ms)
    }

    fn decode_and_verify_signature(
        &self,
        raw_token: &str,
    ) -> Result<(WorkerCapabilityEnvelope, Vec<u8>), CapabilityAuthError> {
        if raw_token.len() > MAX_CAPABILITY_TOKEN_BYTES {
            return Err(CapabilityAuthError::Malformed);
        }
        let body = raw_token
            .strip_prefix(WORKER_UCAN_PREFIX)
            .ok_or(CapabilityAuthError::Malformed)?;
        let (payload_b64, sig_b64) = body
            .split_once('.')
            .ok_or(CapabilityAuthError::Malformed)?;
        if sig_b64.contains('.') || payload_b64.is_empty() || sig_b64.is_empty() {
            return Err(CapabilityAuthError::Malformed);
        }
        let payload_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| CapabilityAuthError::Malformed)?;
        let sig_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| CapabilityAuthError::Malformed)?;
        let signature = ed25519_dalek::Signature::from_slice(&sig_bytes)
            .map_err(|_| CapabilityAuthError::InvalidSignature)?;
        let signing_input = domain_signing_input(&payload_bytes);
        self.verifying_key
            .verify_strict(&signing_input, &signature)
            .map_err(|_| CapabilityAuthError::InvalidSignature)?;
        let envelope: WorkerCapabilityEnvelope =
            serde_json::from_slice(&payload_bytes).map_err(|_| CapabilityAuthError::Malformed)?;
        validate_envelope_fields(&envelope)?;
        Ok((envelope, payload_bytes))
    }

    fn verify_decoded(
        &self,
        envelope: &WorkerCapabilityEnvelope,
        payload_bytes: &[u8],
        raw_token: &str,
        scope: &WorkerRouteScope,
        now_ms: u64,
    ) -> Result<VerifiedWorkerGrant, CapabilityAuthError> {
        if envelope.audience != self.audience {
            return Err(CapabilityAuthError::AudienceMismatch);
        }
        if let Some(expected_host) = scope.expected_host_target.as_deref()
            && envelope.host_target != expected_host
        {
            return Err(CapabilityAuthError::HostMismatch);
        }
        let built = self.build_envelope_authority(envelope, payload_bytes)?;
        let snapshot = self.snapshot_state()?;

        if !snapshot.current_key_refs.contains(&envelope.key_ref) {
            return Err(CapabilityAuthError::StaleKey);
        }
        if now_ms < envelope.not_before_ms {
            return Err(CapabilityAuthError::NotYetValid);
        }
        if now_ms >= envelope.expires_at_ms {
            return Err(CapabilityAuthError::Expired);
        }
        if snapshot
            .parsed_revocations
            .iter()
            .any(|rev| revocation_hits_context(rev, &built.context, now_ms))
        {
            return Err(CapabilityAuthError::Revoked);
        }

        let requested_ability = scope.ability.canonical_name();
        let currentness = authority_grant_currentness(AuthorityGrantCurrentnessInput {
            context: &built.context,
            requested_principal_ref: &built.subject_ref,
            requested_capability: requested_ability,
            requested_operation: requested_ability,
            requested_scope: &scope.resource,
            logical_time: now_ms,
            grant_epoch: envelope.not_before_ms,
            minimum_epoch: self.minimum_epoch_ms,
            current_epoch: now_ms,
            current_key_refs: &snapshot.current_key_refs,
            revocations: &snapshot.parsed_revocations,
        })
        .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if currentness.decision != PASS_DECISION {
            return Err(classify_currentness_denial(&currentness.diagnostics));
        }

        let authority_admission = admit_authority(AuthorityAdmissionInput {
            context_value: &built.context_value,
            expected_principal_ref: &built.subject_ref,
            requested_capability: requested_ability,
            requested_scope: &scope.resource,
            logical_time: now_ms,
            minimum_epoch: self.minimum_epoch_ms,
            current_key_refs: &snapshot.current_key_refs,
            revocation_values: &snapshot.revocation_values,
        })
        .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if authority_admission.decision != PASS_DECISION {
            return Err(CapabilityAuthError::AuthorityDenied);
        }

        let scope_admission = admit_capability_scope(
            &built.context_value,
            requested_ability,
            &scope.resource,
            now_ms,
            &snapshot.revocation_values,
        )
        .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if scope_admission.decision != PASS_DECISION {
            return Err(CapabilityAuthError::ScopeDenied);
        }

        let resource_ref = resource_content_ref(&scope.resource);
        let token_resource_ref = resource_content_ref(&envelope.resource);
        let effective_revocation_refs = snapshot
            .parsed_revocations
            .iter()
            .filter(|rev| rev.effective_at <= now_ms)
            .map(|rev| rev.target_ref.clone())
            .collect::<Vec<_>>();

        let cap_tokens =
            self.build_capability_tokens(envelope, &built, &token_resource_ref, scope.ability);
        let proofset = CapabilityProofset {
            holder_ref: built.subject_ref.clone(),
            session_ref: built.session_ref.clone(),
            context_ref: built.context_ref.clone(),
            tokens: cap_tokens,
            policy_refs: vec![self.policy_ref.clone()],
            resource_refs: vec![token_resource_ref],
            revocation_refs: effective_revocation_refs.clone(),
            evidence_refs: vec![authority_admission.receipt.receipt_ref.clone()],
        };
        let proofset_val = capability_proofset_value(&proofset)
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        let proofset_ref = canonical_hash(&proofset_val);

        let caveat_context = vec![
            format!("host:{}", envelope.host_target),
            format!("audience:{}", self.audience),
        ];
        let cap_request = CapabilityRequest {
            holder_ref: built.subject_ref.clone(),
            session_ref: built.session_ref.clone(),
            context_ref: built.context_ref.clone(),
            resource_ref: resource_ref.clone(),
            ability: requested_ability.to_owned(),
            scope: scope.resource.clone(),
            at_tick: now_ms,
            required_policy_refs: vec![self.policy_ref.clone()],
            required_resource_refs: vec![resource_ref.clone()],
            required_token_kind: Some(scope.ability.token_kind().to_owned()),
            caveat_context,
        };
        let cap_receipt = admit_capability(&proofset, &cap_request)
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if cap_receipt.decision != DECISION_PASS || cap_receipt.admitted_token_refs.is_empty() {
            return Err(CapabilityAuthError::ScopeDenied);
        }

        let compact_token_ref = blake3_ref(raw_token.as_bytes());
        let request_ref = canonical_hash(&record(
            "kiln-worker-capability-request-v1",
            vec![
                string(&built.subject_ref),
                string(&scope.resource),
                string(requested_ability),
                string(now_ms.to_string()),
            ],
        ));
        let ucan_input = UcanVerificationInput {
            compact_token_ref,
            proofset_ref,
            proof_refs: envelope.delegation_refs.clone(),
            verification_key_refs: vec![envelope.key_ref.clone()],
            caveat_decision_refs: vec![scope_admission.receipt.receipt_ref.clone()],
            revocation_fact_refs: effective_revocation_refs,
            replay_fact_refs: vec![envelope.token_id.clone()],
            derived_grant_refs: cap_receipt.admitted_token_refs.clone(),
            request_ref,
            holder_ref: built.subject_ref.clone(),
            session_ref: built.session_ref.clone(),
            context_ref: built.context_ref.clone(),
            resource_ref,
            ability: requested_ability.to_owned(),
            scope: scope.resource.clone(),
            checks: UcanVerificationChecks::all_pass(),
        };
        let ucan_receipt = ucan_verification_receipt(&ucan_input)
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        let parsed_ucan = parse_ucan_verification_receipt_value(&ucan_receipt.value)
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        if parsed_ucan.decision != DECISION_PASS {
            return Err(CapabilityAuthError::AuthorityDenied);
        }

        Ok(VerifiedWorkerGrant {
            principal: crate::access::Principal {
                id: envelope.worker_id.clone(),
                label: format!("Worker {} ({})", envelope.worker_id, envelope.host_target),
                role: crate::engine::Role::Worker,
                agent: None,
            },
            host_target: envelope.host_target.clone(),
            resource: scope.resource.clone(),
            ability: scope.ability,
            subject_ref: built.subject_ref,
            context_ref: built.context_ref,
            authority_receipt_ref: authority_admission.receipt.receipt_ref,
            capability_receipt_ref: cap_receipt.receipt_ref,
            ucan_receipt_ref: parsed_ucan.receipt_ref,
        })
    }

    fn build_envelope_authority(
        &self,
        envelope: &WorkerCapabilityEnvelope,
        payload_bytes: &[u8],
    ) -> Result<BuiltEnvelopeAuthority, CapabilityAuthError> {
        let mut abilities = Vec::with_capacity(envelope.abilities.len());
        let mut capabilities = Vec::with_capacity(envelope.abilities.len());
        for raw in &envelope.abilities {
            let ability = WorkerAbility::parse(raw).ok_or(CapabilityAuthError::Malformed)?;
            abilities.push(ability);
            capabilities.push(Capability {
                capability: ability.canonical_name().to_owned(),
                scope: envelope.resource.clone(),
                attenuation: "scoped".to_owned(),
            });
        }
        let host_meta_ref = canonical_hash(&record(
            "kiln-worker-host-target-v1",
            vec![string(&envelope.host_target), string(&envelope.audience)],
        ));
        let identity_val = identity_value(IdentityValueInput {
            identity_type: "actor",
            id: &envelope.worker_id,
            display_name: &envelope.worker_id,
            key_refs: std::slice::from_ref(&envelope.key_ref),
            parent_refs: &envelope.delegation_refs,
            metadata_refs: std::slice::from_ref(&host_meta_ref),
        })
        .map_err(|_| CapabilityAuthError::Malformed)?;
        let identity = parse_identity(&identity_val).map_err(|_| CapabilityAuthError::Malformed)?;
        let session_ref = canonical_hash(&record(
            "kiln-worker-session-v1",
            vec![string(&identity.identity_ref), string(&envelope.session_id)],
        ));
        let envelope_ref = blake3_ref(payload_bytes);
        let ctx_val = context_value(ContextValueInput {
            subject_ref: &identity.identity_ref,
            capabilities: &capabilities,
            delegation_refs: &envelope.delegation_refs,
            not_before: Some(envelope.not_before_ms),
            expires_at: Some(envelope.expires_at_ms),
            revocation_refs: &[],
            key_refs: std::slice::from_ref(&envelope.key_ref),
            policy_refs: std::slice::from_ref(&self.policy_ref),
            evidence_refs: &[envelope_ref, envelope.token_id.clone()],
        })
        .map_err(|_| CapabilityAuthError::Malformed)?;
        let context = parse_context(&ctx_val).map_err(|_| CapabilityAuthError::Malformed)?;
        Ok(BuiltEnvelopeAuthority {
            subject_ref: identity.identity_ref,
            session_ref,
            context_ref: context.context_ref.clone(),
            context_value: ctx_val,
            context,
            abilities,
        })
    }

    fn build_capability_tokens(
        &self,
        envelope: &WorkerCapabilityEnvelope,
        built: &BuiltEnvelopeAuthority,
        token_resource_ref: &str,
        requested_ability: WorkerAbility,
    ) -> Vec<CapabilityToken> {
        let mut token_delegation_refs = envelope.delegation_refs.clone();
        if !token_delegation_refs.contains(&built.context_ref) {
            token_delegation_refs.push(built.context_ref.clone());
        }
        let make_token = |ability: WorkerAbility| CapabilityToken {
            token_kind: ability.token_kind().to_owned(),
            issuer_ref: self.issuer_ref.clone(),
            holder_ref: built.subject_ref.clone(),
            session_ref: built.session_ref.clone(),
            context_ref: built.context_ref.clone(),
            resource_ref: token_resource_ref.to_owned(),
            ability: ability.canonical_name().to_owned(),
            scope: envelope.resource.clone(),
            attenuation: "attenuated".to_owned(),
            caveats: envelope.caveats.clone(),
            expires_at_tick: envelope.expires_at_ms.saturating_sub(1),
            revoked_refs: Vec::new(),
            policy_refs: vec![self.policy_ref.clone()],
            resource_refs: vec![token_resource_ref.to_owned()],
            delegation_refs: token_delegation_refs.clone(),
            evidence_refs: vec![envelope.token_id.clone()],
        };
        if built.abilities.contains(&requested_ability) {
            vec![make_token(requested_ability)]
        } else {
            built.abilities.iter().copied().map(make_token).collect()
        }
    }

    fn snapshot_state(&self) -> Result<AuthoritySnapshot, CapabilityAuthError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| CapabilityAuthError::AuthorityDenied)?;
        let mut parsed_revocations = Vec::with_capacity(guard.revocations.len());
        for value in &guard.revocations {
            parsed_revocations
                .push(parse_revocation(value).map_err(|_| CapabilityAuthError::AuthorityDenied)?);
        }
        Ok(AuthoritySnapshot {
            current_key_refs: guard.current_key_refs.clone(),
            revocation_values: guard.revocations.clone(),
            parsed_revocations,
        })
    }
}

fn classify_currentness_denial(diagnostics: &[String]) -> CapabilityAuthError {
    if diagnostics.iter().any(|item| item == "revoked") {
        CapabilityAuthError::Revoked
    } else if diagnostics.iter().any(|item| item == "expired") {
        CapabilityAuthError::Expired
    } else if diagnostics
        .iter()
        .any(|item| item == "not-yet-valid" || item == "not-yet-current-epoch")
    {
        CapabilityAuthError::NotYetValid
    } else if diagnostics
        .iter()
        .any(|item| item == "key-not-current" || item == "no-signing-keys")
    {
        CapabilityAuthError::StaleKey
    } else if diagnostics.iter().any(|item| item == "capability-denied") {
        CapabilityAuthError::ScopeDenied
    } else {
        CapabilityAuthError::AuthorityDenied
    }
}

fn domain_signing_input(payload_bytes: &[u8]) -> Vec<u8> {
    let mut input = Vec::with_capacity(SIGNING_DOMAIN_SEPARATOR.len() + payload_bytes.len());
    input.extend_from_slice(SIGNING_DOMAIN_SEPARATOR);
    input.extend_from_slice(payload_bytes);
    input
}

fn blake3_ref(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

fn resource_content_ref(resource: &str) -> String {
    canonical_hash(&record("kiln-worker-resource-v1", vec![string(resource)]))
}

fn validate_envelope_fields(
    envelope: &WorkerCapabilityEnvelope,
) -> Result<(), CapabilityAuthError> {
    if envelope.schema != WORKER_UCAN_SCHEMA {
        return Err(CapabilityAuthError::Malformed);
    }
    validate_ref(&envelope.token_id).map_err(|_| CapabilityAuthError::Malformed)?;
    validate_ref(&envelope.key_ref).map_err(|_| CapabilityAuthError::Malformed)?;
    validate_worker_id(&envelope.worker_id)?;
    validate_host_target(&envelope.host_target)?;
    validate_session_id(&envelope.session_id)?;
    validate_scoped_resource(&envelope.resource)?;
    if envelope.abilities.is_empty() || envelope.abilities.len() > MAX_ABILITIES_PER_TOKEN {
        return Err(CapabilityAuthError::Malformed);
    }
    if envelope.delegation_refs.is_empty() || envelope.delegation_refs.len() > MAX_DELEGATION_REFS {
        return Err(CapabilityAuthError::Malformed);
    }
    for delegation in &envelope.delegation_refs {
        validate_ref(delegation).map_err(|_| CapabilityAuthError::Malformed)?;
    }
    if envelope.caveats.len() > MAX_CAVEATS
        || envelope
            .caveats
            .iter()
            .any(|caveat| caveat.is_empty() || caveat.len() > MAX_IDENT_BYTES)
    {
        return Err(CapabilityAuthError::Malformed);
    }
    if envelope.expires_at_ms <= envelope.not_before_ms {
        return Err(CapabilityAuthError::Malformed);
    }
    let ttl_ms = envelope
        .expires_at_ms
        .saturating_sub(envelope.not_before_ms);
    if ttl_ms == 0 || ttl_ms > MAX_WORKER_TOKEN_TTL_MS {
        return Err(CapabilityAuthError::Malformed);
    }
    Ok(())
}

fn validate_worker_id(worker_id: &str) -> Result<(), CapabilityAuthError> {
    let Some(suffix) = worker_id.strip_prefix("worker:") else {
        return Err(CapabilityAuthError::Malformed);
    };
    if suffix.is_empty() || worker_id.len() > MAX_IDENT_BYTES || !valid_scope_segment(suffix) {
        return Err(CapabilityAuthError::Malformed);
    }
    Ok(())
}

fn validate_host_target(host_target: &str) -> Result<(), CapabilityAuthError> {
    if host_target.is_empty()
        || host_target.len() > MAX_IDENT_BYTES
        || !valid_scope_segment(host_target)
    {
        return Err(CapabilityAuthError::Malformed);
    }
    Ok(())
}

fn validate_session_id(session_id: &str) -> Result<(), CapabilityAuthError> {
    if session_id.is_empty()
        || session_id.len() > MAX_IDENT_BYTES
        || !session_id
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'*')
    {
        return Err(CapabilityAuthError::Malformed);
    }
    Ok(())
}

fn validate_scoped_resource(resource: &str) -> Result<(), CapabilityAuthError> {
    let suffix = resource
        .strip_prefix("run:")
        .or_else(|| resource.strip_prefix("project:"))
        .or_else(|| resource.strip_prefix("worker:"))
        .ok_or(CapabilityAuthError::Malformed)?;
    if !valid_scope_segment(suffix) {
        return Err(CapabilityAuthError::Malformed);
    }
    Ok(())
}

fn valid_scope_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= MAX_IDENT_BYTES
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn parse_worker_run_lookup_project(query: &str) -> Option<&str> {
    let mut project_id: Option<&str> = None;
    let mut has_source_revision = false;
    let mut count = 0_usize;
    for pair in query.split('&') {
        count = count.saturating_add(1);
        if count > 2 {
            return None;
        }
        let (key, value) = pair.split_once('=')?;
        if value.is_empty() {
            return None;
        }
        match key {
            "project_id" if project_id.is_none() && valid_scope_segment(value) => {
                project_id = Some(value);
            }
            "source_revision" if !has_source_revision => {
                has_source_revision = true;
            }
            _ => return None,
        }
    }
    // `project_id` + `source_revision` is an exact lookup; `project_id` alone is
    // discovery of the same project's active runs under the same `RunLookup`
    // ability. Anything else (paging, search, other projects) stays denied.
    if count == 1 || has_source_revision {
        project_id
    } else {
        None
    }
}
