//! Kiln Basalt adapter boundary for kernel-agnostic `OnixOS` generation sealing,
//! mandatory `BasaltPolicyProjection` admission, bound-action execution brakes,
//! multi-kernel lowering (`nftables` + `pf`), and `ChaosControl` Wave 10
//! 3-node cohort-before-metal gating prior to `onix-deploy`.
//!
//! All evaluation is pure, deterministic, clock-free, and network-free. Wire
//! formats and `BLAKE3` domain-separated framing match `basalt::generation_seal`
//! byte-for-byte.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use basalt::policy_projection::validate_projection;
use basalt::{Policy, SUPPORTED_SCHEMA_VERSION};
use serde::{Deserialize, Serialize};

/// Wire schema version for sealed `OnixOS` generation roots.
pub const GENERATION_SEAL_SCHEMA_V1: &str = "basalt.generation-seal.v1";

/// Wire schema version for floating host derivation receipts.
pub const FLOATING_HOST_DERIVATION_SCHEMA_V1: &str = "basalt.floating-host-derivation.v1";

/// Canonical marker emitted when a generation seals with zero exclusions.
pub const GENERATION_SEAL_ZERO_EXCLUSION_MARKER: &str = "GENERATION_SEAL=ZERO_EXCLUSION";

/// Canonical marker emitted when a generation seal fails closed.
pub const GENERATION_SEAL_FAIL_MARKER: &str = "GENERATION_SEAL=FAIL";

/// Required `ChaosControl` Wave 10 cohort identifier before `onix-deploy`.
pub const WAVE10_COHORT_WAVE_ID: &str = "wave10-chaoscontrol-hypervisor";

/// Expected lowercase hexadecimal length of a `BLAKE3`-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Minimum number of distinct passing cohort nodes required prior to `onix-deploy`.
pub const MIN_COHORT_NODES: usize = 3;

/// Maximum byte length of bounded ASCII text fields on generation-seal records.
pub const MAX_GENERATION_SEAL_FIELD_BYTES: usize = 512;

/// Maximum number of approvals admitted in a single [`BoundActionApprovalMatrix`].
pub const MAX_APPROVAL_MATRIX_ENTRIES: usize = 256;

/// Maximum number of blocked argv prefixes admitted in an [`ExecutionBrakePolicy`].
pub const MAX_BLOCKED_ARGV_PREFIXES: usize = 128;

/// Maximum number of services admitted in a single floating host derivation.
pub const MAX_DERIVATION_SERVICES: usize = 128;

/// Maximum number of firewall rules admitted in a [`NetworkPolicyIR`].
pub const MAX_NETWORK_RULES: usize = 512;

/// Maximum number of cohort node boot proofs admitted in a [`ChaosControlCohortReadiness`].
pub const MAX_COHORT_PROOFS: usize = 64;

/// Domain-separation tag for admitted policy projection receipts.
pub const POLICY_PROJECTION_RECEIPT_DOMAIN_V1: &str = "basalt.policy-projection-receipt.v1";

/// Domain-separation tag for sealed generation root digests.
pub const GENERATION_SEAL_ROOT_DOMAIN_V1: &str = "basalt.generation-seal-root.v1";

/// Domain-separation tag for bound host transition effect digests.
pub const HOST_TRANSITION_EFFECT_DOMAIN_V1: &str = "basalt.host-transition-effect.v1";

/// Domain-separation tag for admitted host transition receipts.
pub const HOST_TRANSITION_RECEIPT_DOMAIN_V1: &str = "basalt.host-transition-receipt.v1";

/// Domain-separation tag for floating host derivation receipts.
pub const FLOATING_HOST_DERIVATION_DOMAIN_V1: &str = "basalt.floating-host-derivation.v1";

/// Zero-exclusion generation seal verdict (`GENERATION_SEAL=ZERO_EXCLUSION|FAIL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GenerationSealStatus {
    /// Whole generation tree sealed with zero watchdog exclusions.
    ZeroExclusion,
    /// Generation seal rejected fail-closed.
    Fail,
}

impl GenerationSealStatus {
    /// Return the stable status label (`"ZERO_EXCLUSION"` or `"FAIL"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroExclusion => "ZERO_EXCLUSION",
            Self::Fail => "FAIL",
        }
    }

    /// Return the full wire marker (`GENERATION_SEAL=ZERO_EXCLUSION` or `GENERATION_SEAL=FAIL`).
    #[must_use]
    pub const fn as_marker(self) -> &'static str {
        match self {
            Self::ZeroExclusion => GENERATION_SEAL_ZERO_EXCLUSION_MARKER,
            Self::Fail => GENERATION_SEAL_FAIL_MARKER,
        }
    }

    /// Return `true` when the seal status is [`Self::ZeroExclusion`].
    #[must_use]
    pub const fn is_zero_exclusion(self) -> bool {
        matches!(self, Self::ZeroExclusion)
    }
}

/// Host generation lifecycle transition governed by the bound-action approval matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostTransitionKind {
    /// Activate a newly derived host generation.
    Activate,
    /// Roll back a host to a prior verified generation.
    Rollback,
}

impl HostTransitionKind {
    /// Return the stable wire label (`"activate"` or `"rollback"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Rollback => "rollback",
        }
    }
}

/// Target CPU architecture supported by multi-arch fleet derivations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetArch {
    /// 64-bit `x86_64` host target.
    X86_64,
    /// 64-bit `aarch64` host target (for example `britton-mac-pro`).
    Aarch64,
}

impl TargetArch {
    /// Return the stable architecture label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

/// Target operating-system kernel family for kernel-agnostic lowering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKernel {
    /// Linux kernel (`linux-systemd` + `nftables`).
    Linux,
    /// BSD kernel (`bsd-rc` + `pf`).
    Bsd,
}

impl TargetKernel {
    /// Return the stable kernel label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::Bsd => "bsd",
        }
    }
}

/// Target service supervisor substrate lowered from [`ServiceIR`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceSupervisor {
    /// Linux `systemd` supervisor adapter.
    LinuxSystemd,
    /// BSD `rc` supervisor adapter.
    BsdRc,
}

impl ServiceSupervisor {
    /// Return the stable supervisor substrate identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinuxSystemd => "linux-systemd",
            Self::BsdRc => "bsd-rc",
        }
    }
}

/// Target packet-filter firewall backend lowered from [`NetworkPolicyIR`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirewallBackend {
    /// Linux `nftables` firewall backend.
    Nftables,
    /// BSD `pf` firewall backend.
    Pf,
}

impl FirewallBackend {
    /// Return the stable firewall backend identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nftables => "nftables",
            Self::Pf => "pf",
        }
    }
}

/// Action applied by a kernel-neutral [`NetworkPolicyRule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRuleAction {
    /// Admit matching packets.
    Allow,
    /// Drop or reject matching packets.
    Deny,
}

/// Armed/tripped state of an [`ExecutionBrakePolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBrakeState {
    /// Brake is armed and evaluating transition constraints normally.
    Armed,
    /// Brake is tripped and denies every transition fail-closed.
    Tripped,
}

/// Post-effect observation enforcement requirement on an [`ExecutionBrakePolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostEffectVerificationMode {
    /// Transition requires matching post-effect observed-state digest verification.
    Required,
    /// Post-effect observed-state digest verification is optional.
    Optional,
}

/// Admission receipt proving a [`Policy`] passed `BasaltPolicyProjection` validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BasaltPolicyProjectionReceipt {
    /// Verified Basalt policy schema version.
    pub schema_version: String,
    /// Contract identifier selected for this generation seal.
    pub contract_id: String,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the admitted policy projection.
    pub policy_projection_blake3: String,
    /// Whether `validate_projection` accepted the policy.
    pub admitted: bool,
}

impl BasaltPolicyProjectionReceipt {
    /// Admit a [`Policy`] via `validate_projection` and mint its canonical projection receipt.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when projection validation fails or `contract_id` is absent.
    pub fn admit(
        policy: &Policy,
        contract_id: impl Into<String>,
    ) -> Result<Self, GenerationSealError> {
        let contract_id = contract_id.into();
        validate_text_field("contract_id", &contract_id)?;
        if !validate_projection(policy).is_accepted() {
            return Err(GenerationSealError::InvalidPolicyProjection);
        }
        if policy.contract(&contract_id).is_none() {
            return Err(GenerationSealError::UnknownPolicyContract { contract_id });
        }
        let policy_projection_blake3 = compute_policy_projection_digest(policy, &contract_id);
        Ok(Self {
            schema_version: policy.schema_version.clone(),
            contract_id,
            policy_projection_blake3,
            admitted: true,
        })
    }

    /// Validate this receipt fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when admission is `false`, schema mismatches, or the
    /// digest is non-canonical.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        if !self.admitted {
            return Err(GenerationSealError::PolicyProjectionNotAdmitted);
        }
        if self.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(GenerationSealError::UnsupportedSchemaVersion {
                expected: SUPPORTED_SCHEMA_VERSION,
                actual: self.schema_version.clone(),
            });
        }
        validate_text_field("policy_projection.contract_id", &self.contract_id)?;
        validate_digest(
            "policy_projection.policy_projection_blake3",
            &self.policy_projection_blake3,
        )?;
        Ok(())
    }
}

/// Sealed `OnixOS` generation root bound to a `BasaltPolicyProjectionReceipt` and
/// zero-exclusion watchdog manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationSealRoot {
    /// Wire schema version (`"basalt.generation-seal.v1"`).
    pub schema_version: String,
    /// Target host name owning this generation.
    pub host: String,
    /// Monotonic non-zero generation identifier.
    pub generation_id: u64,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the materialized generation tree.
    pub tree_root_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the watchdog manifest.
    pub watchdog_manifest_blake3: String,
    /// Paths excluded from whole-generation sealing; must be empty for `ZeroExclusion`.
    pub excluded_paths: Vec<String>,
    /// Admitted `BasaltPolicyProjection` receipt bound to this generation.
    pub policy_projection: BasaltPolicyProjectionReceipt,
    /// Computed seal status (`ZeroExclusion` iff `excluded_paths` is empty).
    pub status: GenerationSealStatus,
    /// Canonical lowercase 64-hex `BLAKE3` digest sealing all fields above.
    pub seal_digest: String,
}

impl GenerationSealRoot {
    /// Construct and seal a generation root.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] on invalid fields, zero generation id, or non-canonical digests.
    pub fn seal(
        host: impl Into<String>,
        generation_id: u64,
        tree_root_blake3: impl Into<String>,
        watchdog_manifest_blake3: impl Into<String>,
        excluded_paths: Vec<String>,
        policy_projection: BasaltPolicyProjectionReceipt,
    ) -> Result<Self, GenerationSealError> {
        let host = host.into();
        let tree_root_blake3 = tree_root_blake3.into();
        let watchdog_manifest_blake3 = watchdog_manifest_blake3.into();

        validate_text_field("host", &host)?;
        if generation_id == 0 {
            return Err(GenerationSealError::ZeroGenerationId);
        }
        validate_digest("tree_root_blake3", &tree_root_blake3)?;
        validate_digest("watchdog_manifest_blake3", &watchdog_manifest_blake3)?;
        for path in &excluded_paths {
            validate_text_field("excluded_paths", path)?;
        }
        policy_projection.validate()?;

        let status = if excluded_paths.is_empty() {
            GenerationSealStatus::ZeroExclusion
        } else {
            GenerationSealStatus::Fail
        };

        let mut root = Self {
            schema_version: GENERATION_SEAL_SCHEMA_V1.to_owned(),
            host,
            generation_id,
            tree_root_blake3,
            watchdog_manifest_blake3,
            excluded_paths,
            policy_projection,
            status,
            seal_digest: String::new(),
        };
        root.seal_digest = compute_generation_seal_digest(&root);
        Ok(root)
    }

    /// Return the wire marker (`GENERATION_SEAL=ZERO_EXCLUSION` or `GENERATION_SEAL=FAIL`).
    #[must_use]
    pub const fn status_marker(&self) -> &'static str {
        self.status.as_marker()
    }

    /// Verify schema, canonical digests, policy projection, zero exclusions, and `seal_digest`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] fail-closed if any invariant fails or exclusions are non-empty.
    pub fn verify_zero_exclusion(&self) -> Result<(), GenerationSealError> {
        if self.schema_version != GENERATION_SEAL_SCHEMA_V1 {
            return Err(GenerationSealError::UnsupportedSchemaVersion {
                expected: GENERATION_SEAL_SCHEMA_V1,
                actual: self.schema_version.clone(),
            });
        }
        validate_text_field("host", &self.host)?;
        if self.generation_id == 0 {
            return Err(GenerationSealError::ZeroGenerationId);
        }
        validate_digest("tree_root_blake3", &self.tree_root_blake3)?;
        validate_digest("watchdog_manifest_blake3", &self.watchdog_manifest_blake3)?;
        validate_digest("seal_digest", &self.seal_digest)?;
        self.policy_projection.validate()?;

        let actual_digest = compute_generation_seal_digest(self);
        if self.seal_digest != actual_digest {
            return Err(GenerationSealError::SealDigestMismatch {
                expected: self.seal_digest.clone(),
                actual: actual_digest,
            });
        }
        if !self.excluded_paths.is_empty() || !self.status.is_zero_exclusion() {
            return Err(GenerationSealError::NonZeroExclusions {
                count: self.excluded_paths.len(),
                marker: GENERATION_SEAL_FAIL_MARKER,
            });
        }
        Ok(())
    }
}

/// Exact bound-action approval entry authorizing one host activation or rollback transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundActionApproval {
    /// Task identifier binding this approval.
    pub task_id: String,
    /// Exact target host authorized by this approval.
    pub host: String,
    /// Exact transition kind (`Activate` or `Rollback`).
    pub transition_kind: HostTransitionKind,
    /// Exact non-zero target generation authorized.
    pub target_generation: u64,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the admitted policy revision.
    pub policy_revision_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` effect digest binding target + sealed payload.
    pub effect_digest_blake3: String,
    /// Exclusive Unix timestamp expiry (half-open: `now_unix_s >= expires_at_exclusive_unix_s` fails).
    pub expires_at_exclusive_unix_s: u64,
}

impl BoundActionApproval {
    /// Validate field bounds and canonical digests on this approval entry.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when any field is malformed or generation is zero.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        validate_text_field("approval.task_id", &self.task_id)?;
        validate_text_field("approval.host", &self.host)?;
        if self.target_generation == 0 {
            return Err(GenerationSealError::ZeroGenerationId);
        }
        validate_digest(
            "approval.policy_revision_blake3",
            &self.policy_revision_blake3,
        )?;
        validate_digest("approval.effect_digest_blake3", &self.effect_digest_blake3)?;
        Ok(())
    }
}

/// Matrix of exact bound-action approvals enforced on every host activation and rollback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundActionApprovalMatrix {
    /// Bounded list of exact bound-action approvals.
    pub approvals: Vec<BoundActionApproval>,
}

impl BoundActionApprovalMatrix {
    /// Construct a new matrix from a vector of approvals.
    #[must_use]
    pub const fn new(approvals: Vec<BoundActionApproval>) -> Self {
        Self { approvals }
    }

    /// Authorize `request` fail-closed against exact binding, staleness, and half-open expiry.
    ///
    /// # Errors
    ///
    /// Returns a specific [`GenerationSealError`] on any mismatch, missing binding, or expiry.
    pub fn authorize_transition(
        &self,
        request: &HostTransitionRequest,
        expected_effect_digest: &str,
    ) -> Result<&BoundActionApproval, GenerationSealError> {
        if self.approvals.len() > MAX_APPROVAL_MATRIX_ENTRIES {
            return Err(GenerationSealError::CollectionLimitExceeded {
                field: "approval_matrix.approvals",
                count: self.approvals.len(),
                max: MAX_APPROVAL_MATRIX_ENTRIES,
            });
        }
        if self.approvals.is_empty() {
            return Err(GenerationSealError::UnboundAction {
                host: request.host.clone(),
                transition_kind: request.transition_kind,
            });
        }
        for approval in &self.approvals {
            approval.validate()?;
        }

        if let Some(exact) = self.approvals.iter().find(|entry| {
            entry.task_id == request.task_id
                && entry.host == request.host
                && entry.transition_kind == request.transition_kind
                && entry.target_generation == request.target_generation
                && entry.policy_revision_blake3 == request.policy_revision_blake3
                && entry.effect_digest_blake3 == expected_effect_digest
        }) {
            if request.now_unix_s >= exact.expires_at_exclusive_unix_s {
                return Err(GenerationSealError::ExpiredAtBoundary {
                    now_unix_s: request.now_unix_s,
                    expires_at_exclusive_unix_s: exact.expires_at_exclusive_unix_s,
                });
            }
            return Ok(exact);
        }

        if self.approvals.iter().any(|entry| {
            entry.host == request.host
                && entry.transition_kind == request.transition_kind
                && entry.effect_digest_blake3 == expected_effect_digest
                && entry.task_id != request.task_id
        }) {
            return Err(GenerationSealError::CrossTaskApproval {
                expected_task_id: request.task_id.clone(),
            });
        }
        if self.approvals.iter().any(|entry| {
            entry.task_id == request.task_id
                && (entry.host != request.host || entry.transition_kind != request.transition_kind)
        }) {
            return Err(GenerationSealError::TargetSubstitution {
                host: request.host.clone(),
                transition_kind: request.transition_kind,
            });
        }
        if self.approvals.iter().any(|entry| {
            entry.task_id == request.task_id
                && entry.host == request.host
                && entry.transition_kind == request.transition_kind
                && entry.target_generation != request.target_generation
        }) {
            return Err(GenerationSealError::StaleGeneration {
                requested: request.target_generation,
            });
        }
        if self.approvals.iter().any(|entry| {
            entry.task_id == request.task_id
                && entry.host == request.host
                && entry.transition_kind == request.transition_kind
                && entry.target_generation == request.target_generation
                && entry.policy_revision_blake3 != request.policy_revision_blake3
        }) {
            return Err(GenerationSealError::StalePolicyRevision);
        }
        if self.approvals.iter().any(|entry| {
            entry.task_id == request.task_id
                && entry.host == request.host
                && entry.transition_kind == request.transition_kind
                && entry.target_generation == request.target_generation
                && entry.policy_revision_blake3 == request.policy_revision_blake3
                && entry.effect_digest_blake3 != expected_effect_digest
        }) {
            return Err(GenerationSealError::PayloadSubstitution);
        }

        Err(GenerationSealError::UnboundAction {
            host: request.host.clone(),
            transition_kind: request.transition_kind,
        })
    }
}

/// Deterministic ARTEX execution brake policy enforced before host activation or rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionBrakePolicy {
    /// Whether the brake is armed or tripped.
    pub state: ExecutionBrakeState,
    /// Optional human-readable reason when the brake is tripped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip_reason: Option<String>,
    /// Disallowed command argv prefixes.
    pub blocked_argv_prefixes: Vec<String>,
    /// Explicit set of hosts permitted to undergo transitions.
    pub allowed_target_hosts: BTreeSet<String>,
    /// Maximum simultaneous transitions permitted (`>= 1`).
    pub max_concurrent_transitions: u32,
    /// Number of currently active transitions.
    pub active_transitions: u32,
    /// Whether post-effect observed-state digest verification is required.
    pub post_effect_mode: PostEffectVerificationMode,
}

impl ExecutionBrakePolicy {
    /// Validate and evaluate this brake policy against `request` fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when the brake is tripped, target host is outside
    /// `allowed_target_hosts`, concurrency cap is reached, or argv matches a blocked prefix.
    pub fn enforce(&self, request: &HostTransitionRequest) -> Result<(), GenerationSealError> {
        if self.blocked_argv_prefixes.len() > MAX_BLOCKED_ARGV_PREFIXES {
            return Err(GenerationSealError::CollectionLimitExceeded {
                field: "execution_brake.blocked_argv_prefixes",
                count: self.blocked_argv_prefixes.len(),
                max: MAX_BLOCKED_ARGV_PREFIXES,
            });
        }
        if self.state == ExecutionBrakeState::Tripped {
            return Err(GenerationSealError::ExecutionBrakeTripped {
                reason: self
                    .trip_reason
                    .clone()
                    .unwrap_or_else(|| "execution brake tripped".to_owned()),
            });
        }
        if self.max_concurrent_transitions == 0
            || self.active_transitions >= self.max_concurrent_transitions
        {
            return Err(GenerationSealError::ConcurrencyBrakeTripped {
                active: self.active_transitions,
                max: self.max_concurrent_transitions,
            });
        }
        if !self.allowed_target_hosts.contains(&request.host) {
            return Err(GenerationSealError::TargetHostNotAllowedByBrake {
                host: request.host.clone(),
            });
        }
        if request.command_argv.is_empty() {
            return Err(GenerationSealError::InvalidField {
                field: "request.command_argv",
            });
        }
        let joined = request.command_argv.join(" ");
        for prefix in &self.blocked_argv_prefixes {
            validate_text_field("execution_brake.blocked_argv_prefixes", prefix)?;
            if joined.starts_with(prefix.as_str())
                || request
                    .command_argv
                    .iter()
                    .any(|arg| arg.starts_with(prefix.as_str()))
            {
                return Err(GenerationSealError::BlockedArgvPrefix {
                    prefix: prefix.clone(),
                });
            }
        }
        Ok(())
    }
}

/// Request to activate or roll back a host generation under bound approvals and brakes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTransitionRequest {
    /// Task identifier owning this host transition.
    pub task_id: String,
    /// Target host name.
    pub host: String,
    /// Activation or rollback transition kind.
    pub transition_kind: HostTransitionKind,
    /// Target generation identifier (`> 0`).
    pub target_generation: u64,
    /// Current generation identifier on the host prior to transition.
    pub current_generation: u64,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the admitted policy revision.
    pub policy_revision_blake3: String,
    /// Zero-exclusion sealed generation root for `target_generation`.
    pub generation_seal: GenerationSealRoot,
    /// Command argv inspected by the execution brake.
    pub command_argv: Vec<String>,
    /// Explicit evaluation timestamp in Unix seconds (clock-free).
    pub now_unix_s: u64,
}

/// Receipt emitted after a host activation or rollback passes sealing, approval, and brake gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostTransitionReceipt {
    /// Task identifier bound to this transition.
    pub task_id: String,
    /// Target host name.
    pub host: String,
    /// Transition kind (`Activate` or `Rollback`).
    pub transition_kind: HostTransitionKind,
    /// Target generation admitted.
    pub target_generation: u64,
    /// Expected post-effect observed-state digest (bound to generation tree root).
    pub expected_post_effect_blake3: String,
    /// Bound-action effect digest verified against the approval matrix.
    pub effect_digest_blake3: String,
    /// Generation seal status (always `ZeroExclusion` on admitted receipts).
    pub seal_status: GenerationSealStatus,
    /// Canonical lowercase 64-hex `BLAKE3` receipt digest.
    pub receipt_digest: String,
}

impl HostTransitionReceipt {
    /// Verify a post-effect observed-state digest before marking transition complete.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when `observed_digest` is malformed or diverges.
    pub fn verify_post_effect_observation(
        &self,
        observed_digest: &str,
    ) -> Result<VerifiedTransitionObservation, GenerationSealError> {
        validate_digest("observed_post_effect_blake3", observed_digest)?;
        if observed_digest != self.expected_post_effect_blake3 {
            return Err(GenerationSealError::PostEffectObservationDiverged {
                expected: self.expected_post_effect_blake3.clone(),
                observed: observed_digest.to_owned(),
            });
        }
        Ok(VerifiedTransitionObservation {
            host: self.host.clone(),
            transition_kind: self.transition_kind,
            target_generation: self.target_generation,
            observed_state_blake3: observed_digest.to_owned(),
            receipt_digest: self.receipt_digest.clone(),
        })
    }
}

/// Verified post-effect transition completion attestation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedTransitionObservation {
    /// Target host name.
    pub host: String,
    /// Transition kind completed.
    pub transition_kind: HostTransitionKind,
    /// Target generation now observed on the host.
    pub target_generation: u64,
    /// Canonical lowercase 64-hex `BLAKE3` observed state digest.
    pub observed_state_blake3: String,
    /// Receipt digest of the admitted transition.
    pub receipt_digest: String,
}

/// Kernel-agnostic target host profile (`x86_64-linux`, `aarch64-linux` / `britton-mac-pro`, BSD).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetProfile {
    /// Profile identifier.
    pub profile_id: String,
    /// Fleet host name.
    pub host: String,
    /// Target CPU architecture.
    pub arch: TargetArch,
    /// Target OS kernel.
    pub kernel: TargetKernel,
    /// Service supervisor substrate.
    pub supervisor: ServiceSupervisor,
    /// Packet-filter firewall backend (`nftables` or `pf`).
    pub firewall: FirewallBackend,
    /// Canonical lowercase 64-hex `BLAKE3` `StoreRef` digest.
    pub store_ref_blake3: String,
}

impl TargetProfile {
    /// Validate target profile fields and kernel/substrate consistency.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when fields are invalid or substrate pairing mismatches.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        validate_text_field("target_profile.profile_id", &self.profile_id)?;
        validate_text_field("target_profile.host", &self.host)?;
        validate_digest("target_profile.store_ref_blake3", &self.store_ref_blake3)?;
        let compatible = match self.kernel {
            TargetKernel::Linux => {
                self.supervisor == ServiceSupervisor::LinuxSystemd
                    && self.firewall == FirewallBackend::Nftables
            }
            TargetKernel::Bsd => {
                self.supervisor == ServiceSupervisor::BsdRc && self.firewall == FirewallBackend::Pf
            }
        };
        if !compatible {
            return Err(GenerationSealError::IncompatibleTargetSubstrate {
                kernel: self.kernel,
                supervisor: self.supervisor,
                firewall: self.firewall,
            });
        }
        Ok(())
    }
}

/// Kernel-neutral service intermediate representation lowered onto target supervisors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceIR {
    /// Stable service identifier.
    pub service_id: String,
    /// Canonical lowercase 64-hex `BLAKE3` executable `StoreRef` digest.
    pub exec_store_ref_blake3: String,
    /// Required supervisor/hardening capabilities.
    pub required_capabilities: BTreeSet<String>,
    /// Listening TCP/UDP ports declared by the service.
    pub ports: Vec<u16>,
}

impl ServiceIR {
    /// Validate `ServiceIR` structural fields.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when identifiers, digests, or capabilities are invalid.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        validate_text_field("service_ir.service_id", &self.service_id)?;
        validate_digest(
            "service_ir.exec_store_ref_blake3",
            &self.exec_store_ref_blake3,
        )?;
        for cap in &self.required_capabilities {
            validate_text_field("service_ir.required_capabilities", cap)?;
        }
        Ok(())
    }
}

/// Single rule inside a kernel-neutral [`NetworkPolicyIR`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicyRule {
    /// Stable rule identifier.
    pub rule_id: String,
    /// Protocol token (`"tcp"`, `"udp"`, or `"icmp"`).
    pub protocol: String,
    /// Target port.
    pub port: u16,
    /// Rule disposition (`Allow` or `Deny`).
    pub action: NetworkRuleAction,
    /// Firewall primitives required by this rule.
    pub required_primitives: BTreeSet<String>,
}

/// Kernel-neutral firewall policy IR lowering to both Linux `nftables` and BSD `pf`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicyIR {
    /// Stable policy identifier.
    pub policy_id: String,
    /// Default ingress action.
    pub default_ingress: NetworkRuleAction,
    /// Bounded rule table.
    pub rules: Vec<NetworkPolicyRule>,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the lowered Linux `nftables` ruleset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowered_nftables_blake3: Option<String>,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the lowered BSD `pf` ruleset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lowered_pf_blake3: Option<String>,
}

impl NetworkPolicyIR {
    /// Validate policy structure and require a valid lowering receipt for `firewall`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when fields are invalid or lowering receipt is missing.
    pub fn validate_for_firewall(
        &self,
        firewall: FirewallBackend,
    ) -> Result<&str, GenerationSealError> {
        validate_text_field("network_policy_ir.policy_id", &self.policy_id)?;
        if self.rules.len() > MAX_NETWORK_RULES {
            return Err(GenerationSealError::CollectionLimitExceeded {
                field: "network_policy_ir.rules",
                count: self.rules.len(),
                max: MAX_NETWORK_RULES,
            });
        }
        for rule in &self.rules {
            validate_text_field("network_policy_ir.rule_id", &rule.rule_id)?;
            if !matches!(rule.protocol.as_str(), "tcp" | "udp" | "icmp") {
                return Err(GenerationSealError::InvalidField {
                    field: "network_policy_ir.protocol",
                });
            }
            for primitive in &rule.required_primitives {
                validate_text_field("network_policy_ir.required_primitives", primitive)?;
            }
        }
        let target_digest = match firewall {
            FirewallBackend::Nftables => self.lowered_nftables_blake3.as_deref(),
            FirewallBackend::Pf => self.lowered_pf_blake3.as_deref(),
        };
        let Some(digest) = target_digest else {
            return Err(GenerationSealError::MissingFirewallLoweringReceipt { firewall });
        };
        validate_digest("network_policy_ir.lowered_digest", digest)?;
        Ok(digest)
    }
}

/// Fail-closed capability matrix verifying service and firewall lowering per substrate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubstrateCapabilityMatrix {
    /// Capabilities supported by each [`ServiceSupervisor`].
    pub supervisor_capabilities: BTreeMap<ServiceSupervisor, BTreeSet<String>>,
    /// Primitives supported by each [`FirewallBackend`].
    pub firewall_primitives: BTreeMap<FirewallBackend, BTreeSet<String>>,
}

impl SubstrateCapabilityMatrix {
    /// Build the default `OnixOS` multi-kernel capability matrix (`linux-systemd`/`nftables` + `bsd-rc`/`pf`).
    #[must_use]
    pub fn default_multi_kernel() -> Self {
        let mut supervisor_capabilities = BTreeMap::new();
        supervisor_capabilities.insert(
            ServiceSupervisor::LinuxSystemd,
            [
                "credential.load",
                "hardening.no-new-privileges",
                "hardening.private-tmp",
                "hardening.protect-system-strict",
                "systemd.dynamic-user",
                "systemd.seccomp-filter",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        );
        supervisor_capabilities.insert(
            ServiceSupervisor::BsdRc,
            [
                "bsd.jail-isolation",
                "credential.load",
                "hardening.no-new-privileges",
                "hardening.private-tmp",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        );

        let mut firewall_primitives = BTreeMap::new();
        firewall_primitives.insert(
            FirewallBackend::Nftables,
            [
                "drop-default",
                "nat-masquerade",
                "rate-limit",
                "stateful-ct",
                "table-inet",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        );
        firewall_primitives.insert(
            FirewallBackend::Pf,
            [
                "anchor-rules",
                "drop-default",
                "nat-masquerade",
                "stateful-ct",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        );

        Self {
            supervisor_capabilities,
            firewall_primitives,
        }
    }

    /// Verify that `profile.supervisor` supports every capability declared on `service`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError::UnsupportedSubstrateCapability`] fail-closed if unsupported.
    pub fn verify_service(
        &self,
        profile: &TargetProfile,
        service: &ServiceIR,
    ) -> Result<(), GenerationSealError> {
        service.validate()?;
        let supported = self.supervisor_capabilities.get(&profile.supervisor);
        for capability in &service.required_capabilities {
            if !supported.is_some_and(|caps| caps.contains(capability)) {
                return Err(GenerationSealError::UnsupportedSubstrateCapability {
                    substrate: profile.supervisor.as_str(),
                    capability: capability.clone(),
                });
            }
        }
        Ok(())
    }

    /// Verify that `profile.firewall` supports every primitive declared in `network_policy`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError::UnsupportedSubstrateCapability`] fail-closed if unsupported.
    pub fn verify_network_policy(
        &self,
        profile: &TargetProfile,
        network_policy: &NetworkPolicyIR,
    ) -> Result<(), GenerationSealError> {
        network_policy.validate_for_firewall(profile.firewall)?;
        let supported = self.firewall_primitives.get(&profile.firewall);
        for rule in &network_policy.rules {
            for primitive in &rule.required_primitives {
                if !supported.is_some_and(|prims| prims.contains(primitive)) {
                    return Err(GenerationSealError::UnsupportedSubstrateCapability {
                        substrate: profile.firewall.as_str(),
                        capability: primitive.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// `composefs` read-only projection contract enforcing zero-exclusion generation sealing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComposefsProjectionContract {
    /// Canonical lowercase 64-hex `BLAKE3` digest of the `erofs` image.
    pub erofs_image_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the `fs-verity` root.
    pub fsverity_root_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the post-`_top_script` materialized tree.
    pub post_top_script_tree_blake3: String,
    /// Excluded paths; must be empty to satisfy `GENERATION_SEAL=ZERO_EXCLUSION`.
    pub excluded_paths: Vec<String>,
    /// Whether the projected root filesystem is mounted read-only (must be `true`).
    pub read_only_root: bool,
}

impl ComposefsProjectionContract {
    /// Validate canonical digests, read-only root, and zero exclusions fail-closed.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when any invariant fails.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        validate_digest("composefs.erofs_image_blake3", &self.erofs_image_blake3)?;
        validate_digest("composefs.fsverity_root_blake3", &self.fsverity_root_blake3)?;
        validate_digest(
            "composefs.post_top_script_tree_blake3",
            &self.post_top_script_tree_blake3,
        )?;
        if !self.read_only_root {
            return Err(GenerationSealError::ComposefsNotReadOnly);
        }
        if !self.excluded_paths.is_empty() {
            return Err(GenerationSealError::NonZeroExclusions {
                count: self.excluded_paths.len(),
                marker: GENERATION_SEAL_FAIL_MARKER,
            });
        }
        Ok(())
    }
}

/// Multi-kernel boot generation IR pairing kernel/initrd/toplevel with `composefs` projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootGenerationIR {
    /// Monotonic non-zero generation identifier.
    pub generation_id: u64,
    /// Canonical lowercase 64-hex `BLAKE3` kernel image digest.
    pub kernel_image_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` initrd image digest.
    pub initrd_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` toplevel store reference digest.
    pub toplevel_store_ref_blake3: String,
    /// `composefs` read-only zero-exclusion projection contract.
    pub composefs_projection: ComposefsProjectionContract,
}

impl BootGenerationIR {
    /// Validate boot generation digests and embedded `composefs` contract.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when any field or projection contract fails validation.
    pub fn validate(&self) -> Result<(), GenerationSealError> {
        if self.generation_id == 0 {
            return Err(GenerationSealError::ZeroGenerationId);
        }
        validate_digest("boot_ir.kernel_image_blake3", &self.kernel_image_blake3)?;
        validate_digest("boot_ir.initrd_blake3", &self.initrd_blake3)?;
        validate_digest(
            "boot_ir.toplevel_store_ref_blake3",
            &self.toplevel_store_ref_blake3,
        )?;
        self.composefs_projection.validate()?;
        Ok(())
    }
}

/// Per-node boot verification proof inside `ChaosControl` Wave 10's 3-node `OnixOS` cohort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortNodeBootProof {
    /// Unique cohort node identifier.
    pub node_id: String,
    /// Architecture booted on this cohort node.
    pub arch: TargetArch,
    /// Canonical lowercase 64-hex `BLAKE3` generation tree root booted on this node.
    pub generation_tree_root_blake3: String,
    /// Canonical lowercase 64-hex `BLAKE3` deterministic boot transcript digest.
    pub determinism_digest_blake3: String,
    /// Whether the node booted cleanly and passed all health assertions.
    pub boot_passed: bool,
}

/// `ChaosControl` Wave 10 3-node cohort-before-metal readiness gate required before `onix-deploy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosControlCohortReadiness {
    /// Cohort wave identifier (must match [`WAVE10_COHORT_WAVE_ID`]).
    pub wave_id: String,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the cohort manifest.
    pub cohort_manifest_blake3: String,
    /// Minimum required passing cohort nodes (`>= 3`).
    pub required_node_count: usize,
    /// Individual cohort node boot proofs.
    pub node_proofs: Vec<CohortNodeBootProof>,
}

impl ChaosControlCohortReadiness {
    /// Verify cohort readiness against `expected_tree_root_blake3` prior to `onix-deploy`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when wave id mismatches, fewer than 3 distinct nodes
    /// passed, any node failed boot, or any node booted a mismatched tree root.
    pub fn verify_for_generation(
        &self,
        expected_tree_root_blake3: &str,
    ) -> Result<usize, GenerationSealError> {
        if self.wave_id != WAVE10_COHORT_WAVE_ID {
            return Err(GenerationSealError::InvalidCohortWaveId {
                expected: WAVE10_COHORT_WAVE_ID,
                actual: self.wave_id.clone(),
            });
        }
        validate_digest(
            "cohort.cohort_manifest_blake3",
            &self.cohort_manifest_blake3,
        )?;
        validate_digest("expected_tree_root_blake3", expected_tree_root_blake3)?;
        if self.node_proofs.len() > MAX_COHORT_PROOFS {
            return Err(GenerationSealError::CollectionLimitExceeded {
                field: "cohort.node_proofs",
                count: self.node_proofs.len(),
                max: MAX_COHORT_PROOFS,
            });
        }
        let min_required = self.required_node_count.max(MIN_COHORT_NODES);
        let mut verified_nodes = BTreeSet::new();
        for proof in &self.node_proofs {
            validate_text_field("cohort.node_id", &proof.node_id)?;
            validate_digest(
                "cohort.generation_tree_root_blake3",
                &proof.generation_tree_root_blake3,
            )?;
            validate_digest(
                "cohort.determinism_digest_blake3",
                &proof.determinism_digest_blake3,
            )?;
            if !proof.boot_passed {
                return Err(GenerationSealError::CohortNodeBootFailed {
                    node_id: proof.node_id.clone(),
                });
            }
            if proof.generation_tree_root_blake3 != expected_tree_root_blake3 {
                return Err(GenerationSealError::CohortGenerationMismatch {
                    node_id: proof.node_id.clone(),
                });
            }
            if !verified_nodes.insert(proof.node_id.as_str()) {
                return Err(GenerationSealError::DuplicateCohortNode {
                    node_id: proof.node_id.clone(),
                });
            }
        }
        if verified_nodes.len() < min_required {
            return Err(GenerationSealError::InsufficientCohortNodes {
                verified: verified_nodes.len(),
                required: min_required,
            });
        }
        Ok(verified_nodes.len())
    }
}

/// Complete floating host derivation input evaluated before `onix-deploy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloatingHostDerivation {
    /// Target host profile.
    pub target_profile: TargetProfile,
    /// Kernel-neutral services to lower onto `target_profile.supervisor`.
    pub services: Vec<ServiceIR>,
    /// Kernel-neutral firewall policy to lower onto `target_profile.firewall`.
    pub network_policy: NetworkPolicyIR,
    /// Multi-kernel boot generation IR + `composefs` projection contract.
    pub boot_generation: BootGenerationIR,
    /// Fail-closed substrate capability matrix.
    pub capability_matrix: SubstrateCapabilityMatrix,
    /// Host activation or rollback transition request carrying the generation seal root.
    pub transition_request: HostTransitionRequest,
    /// Bound-action approval matrix authorizing the transition.
    pub approval_matrix: BoundActionApprovalMatrix,
    /// Deterministic ARTEX execution brake policy.
    pub execution_brake: ExecutionBrakePolicy,
    /// `ChaosControl` Wave 10 3-node cohort-before-metal boot proof.
    pub cohort_readiness: ChaosControlCohortReadiness,
}

/// Sealed receipt proving a floating host derivation is eligible for `onix-deploy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingHostDerivationReceipt {
    /// Wire schema version (`"basalt.floating-host-derivation.v1"`).
    pub schema_version: String,
    /// Target host name.
    pub host: String,
    /// Target architecture.
    pub arch: TargetArch,
    /// Target kernel family.
    pub kernel: TargetKernel,
    /// Target firewall backend.
    pub firewall: FirewallBackend,
    /// Admitted generation identifier.
    pub generation_id: u64,
    /// Zero-exclusion generation seal status.
    pub generation_seal_status: GenerationSealStatus,
    /// Full wire marker (`GENERATION_SEAL=ZERO_EXCLUSION`).
    pub generation_seal_marker: String,
    /// Number of verified `ChaosControl` Wave 10 cohort nodes (`>= 3`).
    pub cohort_verified_nodes: usize,
    /// Admitted host transition receipt.
    pub transition_receipt: HostTransitionReceipt,
    /// Canonical lowercase 64-hex `BLAKE3` digest of the complete floating host derivation.
    pub host_generation_blake3: String,
}

/// Fail-closed error taxonomy for generation sealing, approvals, brakes, lowering, and cohort gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationSealError {
    /// Policy failed `BasaltPolicyProjection` admission.
    InvalidPolicyProjection,
    /// Policy projection receipt was not admitted.
    PolicyProjectionNotAdmitted,
    /// Policy did not declare the requested contract identifier.
    UnknownPolicyContract { contract_id: String },
    /// Wire schema version did not match the supported version.
    UnsupportedSchemaVersion {
        expected: &'static str,
        actual: String,
    },
    /// Text field was empty, oversized, or contained control characters.
    InvalidField { field: &'static str },
    /// Digest was not a canonical lowercase 64-hex `BLAKE3` string.
    InvalidDigest { field: &'static str },
    /// Generation identifier was zero.
    ZeroGenerationId,
    /// Bounded collection exceeded its configured ceiling.
    CollectionLimitExceeded {
        field: &'static str,
        count: usize,
        max: usize,
    },
    /// Recomputed generation seal digest differed from claimed `seal_digest`.
    SealDigestMismatch { expected: String, actual: String },
    /// One or more paths were excluded from whole-generation sealing (`GENERATION_SEAL=FAIL`).
    NonZeroExclusions { count: usize, marker: &'static str },
    /// Host transition did not match the sealed generation root.
    TransitionSealMismatch { field: &'static str },
    /// No bound-action approval matched the requested host transition.
    UnboundAction {
        host: String,
        transition_kind: HostTransitionKind,
    },
    /// Approval belonged to a different task identifier.
    CrossTaskApproval { expected_task_id: String },
    /// Approval targeted a different host or transition kind.
    TargetSubstitution {
        host: String,
        transition_kind: HostTransitionKind,
    },
    /// Approval payload/effect digest differed.
    PayloadSubstitution,
    /// Approval bound a different generation.
    StaleGeneration { requested: u64 },
    /// Approval bound a different policy revision.
    StalePolicyRevision,
    /// Approval expired at or before `now_unix_s`.
    ExpiredAtBoundary {
        now_unix_s: u64,
        expires_at_exclusive_unix_s: u64,
    },
    /// Execution brake was tripped.
    ExecutionBrakeTripped { reason: String },
    /// Concurrency brake rejected the transition.
    ConcurrencyBrakeTripped { active: u32, max: u32 },
    /// Target host was outside the execution brake allowlist.
    TargetHostNotAllowedByBrake { host: String },
    /// Command argv matched a blocked execution-brake prefix.
    BlockedArgvPrefix { prefix: String },
    /// Post-effect observed state diverged from the expected sealed generation root.
    PostEffectObservationDiverged { expected: String, observed: String },
    /// Target kernel was paired with an incompatible supervisor or firewall backend.
    IncompatibleTargetSubstrate {
        kernel: TargetKernel,
        supervisor: ServiceSupervisor,
        firewall: FirewallBackend,
    },
    /// Required capability or firewall primitive is unsupported by the target substrate.
    UnsupportedSubstrateCapability {
        substrate: &'static str,
        capability: String,
    },
    /// `NetworkPolicyIR` lacked the lowered digest for the target firewall backend.
    MissingFirewallLoweringReceipt { firewall: FirewallBackend },
    /// `composefs` projection did not enforce a read-only root filesystem.
    ComposefsNotReadOnly,
    /// `ChaosControl` cohort proof referenced an unexpected wave id.
    InvalidCohortWaveId {
        expected: &'static str,
        actual: String,
    },
    /// Cohort node failed boot verification.
    CohortNodeBootFailed { node_id: String },
    /// Cohort node booted a mismatched generation tree root.
    CohortGenerationMismatch { node_id: String },
    /// Cohort proof listed a duplicate node identifier.
    DuplicateCohortNode { node_id: String },
    /// Fewer than the required number of distinct cohort nodes passed boot verification.
    InsufficientCohortNodes { verified: usize, required: usize },
}

impl fmt::Display for GenerationSealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicyProjection => {
                f.write_str("policy failed BasaltPolicyProjection admission")
            }
            Self::PolicyProjectionNotAdmitted => {
                f.write_str("policy projection receipt is not admitted")
            }
            Self::UnknownPolicyContract { contract_id } => {
                write!(f, "unknown Basalt policy contract {contract_id:?}")
            }
            Self::UnsupportedSchemaVersion { expected, actual } => {
                write!(
                    f,
                    "unsupported schema version {actual:?}, expected {expected:?}"
                )
            }
            Self::InvalidField { field } => write!(f, "invalid field {field}"),
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "invalid canonical lowercase 64-hex BLAKE3 digest for {field}"
                )
            }
            Self::ZeroGenerationId => f.write_str("generation_id must be non-zero"),
            Self::CollectionLimitExceeded { field, count, max } => {
                write!(f, "collection {field} count {count} exceeds maximum {max}")
            }
            Self::SealDigestMismatch { expected, actual } => {
                write!(
                    f,
                    "generation seal digest mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::NonZeroExclusions { count, marker } => {
                write!(
                    f,
                    "{marker}: generation seal rejected {count} excluded path(s)"
                )
            }
            Self::TransitionSealMismatch { field } => {
                write!(f, "transition binding mismatch on field {field}")
            }
            Self::UnboundAction {
                host,
                transition_kind,
            } => write!(
                f,
                "unbound host transition {transition_kind:?} for host {host:?}"
            ),
            Self::CrossTaskApproval { expected_task_id } => {
                write!(
                    f,
                    "cross-task approval rejected for task {expected_task_id:?}"
                )
            }
            Self::TargetSubstitution {
                host,
                transition_kind,
            } => write!(
                f,
                "target substitution rejected for {transition_kind:?} on host {host:?}"
            ),
            Self::PayloadSubstitution => {
                f.write_str("payload substitution rejected: effect digest mismatch")
            }
            Self::StaleGeneration { requested } => {
                write!(
                    f,
                    "stale generation approval rejected for generation {requested}"
                )
            }
            Self::StalePolicyRevision => f.write_str("stale policy revision rejected"),
            Self::ExpiredAtBoundary {
                now_unix_s,
                expires_at_exclusive_unix_s,
            } => write!(
                f,
                "approval expired at boundary: now {now_unix_s} >= expires_at_exclusive {expires_at_exclusive_unix_s}"
            ),
            Self::ExecutionBrakeTripped { reason } => {
                write!(f, "execution brake tripped: {reason}")
            }
            Self::ConcurrencyBrakeTripped { active, max } => {
                write!(f, "concurrency brake tripped: active {active} >= max {max}")
            }
            Self::TargetHostNotAllowedByBrake { host } => {
                write!(
                    f,
                    "host {host:?} is not permitted by execution brake allowlist"
                )
            }
            Self::BlockedArgvPrefix { prefix } => {
                write!(
                    f,
                    "command argv matched blocked execution-brake prefix {prefix:?}"
                )
            }
            Self::PostEffectObservationDiverged { expected, observed } => write!(
                f,
                "post-effect observed state diverged: expected {expected}, observed {observed}"
            ),
            Self::IncompatibleTargetSubstrate {
                kernel,
                supervisor,
                firewall,
            } => write!(
                f,
                "incompatible target substrate: kernel={kernel:?}, supervisor={supervisor:?}, firewall={firewall:?}"
            ),
            Self::UnsupportedSubstrateCapability {
                substrate,
                capability,
            } => write!(
                f,
                "substrate {substrate:?} does not support capability {capability:?}"
            ),
            Self::MissingFirewallLoweringReceipt { firewall } => {
                write!(
                    f,
                    "missing lowered firewall receipt for backend {firewall:?}"
                )
            }
            Self::ComposefsNotReadOnly => {
                f.write_str("composefs projection must enforce read_only_root = true")
            }
            Self::InvalidCohortWaveId { expected, actual } => {
                write!(
                    f,
                    "invalid cohort wave id {actual:?}, expected {expected:?}"
                )
            }
            Self::CohortNodeBootFailed { node_id } => {
                write!(
                    f,
                    "ChaosControl cohort node {node_id:?} failed boot verification"
                )
            }
            Self::CohortGenerationMismatch { node_id } => {
                write!(
                    f,
                    "ChaosControl cohort node {node_id:?} booted mismatched generation root"
                )
            }
            Self::DuplicateCohortNode { node_id } => {
                write!(f, "duplicate ChaosControl cohort node proof {node_id:?}")
            }
            Self::InsufficientCohortNodes { verified, required } => write!(
                f,
                "insufficient ChaosControl cohort boot proofs: verified {verified} < required {required}"
            ),
        }
    }
}

impl std::error::Error for GenerationSealError {}

/// Stateless Kiln adapter boundary enforcing `GENERATION_SEAL=ZERO_EXCLUSION`,
/// bound-action execution brakes, multi-kernel lowering, and Wave 10 cohort gating.
#[derive(Debug, Clone, Copy, Default)]
pub struct BasaltGenerationSealAdapter;

impl BasaltGenerationSealAdapter {
    /// Construct a new stateless generation-seal adapter handle.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Admit a Basalt [`Policy`] into a canonical [`BasaltPolicyProjectionReceipt`].
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when projection validation fails or contract is absent.
    pub fn admit_policy_projection(
        &self,
        policy: &Policy,
        contract_id: impl Into<String>,
    ) -> Result<BasaltPolicyProjectionReceipt, GenerationSealError> {
        BasaltPolicyProjectionReceipt::admit(policy, contract_id)
    }

    /// Seal a generation root, marking `GENERATION_SEAL=FAIL` if `excluded_paths` is non-empty.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] on malformed fields or digests.
    pub fn seal_generation(
        &self,
        host: impl Into<String>,
        generation_id: u64,
        tree_root_blake3: impl Into<String>,
        watchdog_manifest_blake3: impl Into<String>,
        excluded_paths: Vec<String>,
        policy_projection: BasaltPolicyProjectionReceipt,
    ) -> Result<GenerationSealRoot, GenerationSealError> {
        GenerationSealRoot::seal(
            host,
            generation_id,
            tree_root_blake3,
            watchdog_manifest_blake3,
            excluded_paths,
            policy_projection,
        )
    }

    /// Verify a sealed generation root fail-closed for `GENERATION_SEAL=ZERO_EXCLUSION`.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] when exclusions are non-empty or seal digest mismatches.
    pub fn verify_generation_seal(
        &self,
        seal: &GenerationSealRoot,
    ) -> Result<(), GenerationSealError> {
        seal.verify_zero_exclusion()
    }

    /// Authorize one host activation or rollback transition against approvals and brakes.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] fail-closed on any seal, approval, or brake violation.
    pub fn authorize_host_transition(
        &self,
        request: &HostTransitionRequest,
        approval_matrix: &BoundActionApprovalMatrix,
        execution_brake: &ExecutionBrakePolicy,
    ) -> Result<HostTransitionReceipt, GenerationSealError> {
        evaluate_host_transition(request, approval_matrix, execution_brake)
    }

    /// Gate `onix-deploy` admission over a complete floating host derivation.
    ///
    /// # Errors
    ///
    /// Returns [`GenerationSealError`] fail-closed if lowering, sealing, approvals, brakes, or
    /// `ChaosControl` Wave 10 3-node cohort boot verification fails.
    pub fn gate_onix_deploy(
        &self,
        derivation: &FloatingHostDerivation,
    ) -> Result<FloatingHostDerivationReceipt, GenerationSealError> {
        evaluate_floating_host_derivation(derivation)
    }
}

/// Returns `true` iff `value` is an exact 64-character lowercase hexadecimal `BLAKE3` digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    kiln_types::is_canonical_blake3_hex(value)
}

/// Compute the deterministic lowercase 64-hex `BLAKE3` digest of an admitted policy projection.
#[must_use]
pub fn compute_policy_projection_digest(policy: &Policy, contract_id: &str) -> String {
    let mut frame = CanonicalFrame::new(POLICY_PROJECTION_RECEIPT_DOMAIN_V1);
    frame.text("schema_version", &policy.schema_version);
    frame.text("selected_contract_id", contract_id);
    frame.count("contract_count", policy.contracts.len());
    for (key, contract) in &policy.contracts {
        frame.text("contract_key", key);
        frame.text("contract_id", &contract.id);
        frame.text("description", &contract.description);
        frame.count("resource_prefix_count", contract.resource_prefixes.len());
        for prefix in &contract.resource_prefixes {
            frame.text("resource_prefix", prefix);
        }
        frame.count("ability_count", contract.abilities.len());
        for ability in &contract.abilities {
            frame.text("ability", ability);
        }
    }
    frame.count("backend_count", policy.backends.len());
    for (key, backend) in &policy.backends {
        frame.text("backend_key", key);
        frame.text("backend_id", &backend.id);
        frame.text("backend_description", &backend.description);
        frame.bytes(
            "supports_higher_order",
            &[u8::from(backend.supports_higher_order)],
        );
    }
    frame.finish_hex()
}

/// Compute the canonical lowercase 64-hex `BLAKE3` digest of a [`GenerationSealRoot`].
#[must_use]
pub fn compute_generation_seal_digest(root: &GenerationSealRoot) -> String {
    let mut frame = CanonicalFrame::new(GENERATION_SEAL_ROOT_DOMAIN_V1);
    frame.text("schema_version", &root.schema_version);
    frame.text("host", &root.host);
    frame.u64_le("generation_id", root.generation_id);
    frame.text("tree_root_blake3", &root.tree_root_blake3);
    frame.text("watchdog_manifest_blake3", &root.watchdog_manifest_blake3);
    frame.count("excluded_path_count", root.excluded_paths.len());
    for path in &root.excluded_paths {
        frame.text("excluded_path", path);
    }
    frame.text(
        "policy_projection.schema_version",
        &root.policy_projection.schema_version,
    );
    frame.text(
        "policy_projection.contract_id",
        &root.policy_projection.contract_id,
    );
    frame.text(
        "policy_projection.policy_projection_blake3",
        &root.policy_projection.policy_projection_blake3,
    );
    frame.bytes(
        "policy_projection.admitted",
        &[u8::from(root.policy_projection.admitted)],
    );
    frame.text("status", root.status.as_str());
    frame.finish_hex()
}

/// Compute the canonical lowercase 64-hex `BLAKE3` bound-action effect digest for a host transition.
#[must_use]
pub fn compute_transition_effect_digest(
    host: &str,
    transition_kind: HostTransitionKind,
    target_generation: u64,
    seal_digest: &str,
    tree_root_blake3: &str,
) -> String {
    let mut frame = CanonicalFrame::new(HOST_TRANSITION_EFFECT_DOMAIN_V1);
    frame.text("host", host);
    frame.text("transition_kind", transition_kind.as_str());
    frame.u64_le("target_generation", target_generation);
    frame.text("seal_digest", seal_digest);
    frame.text("tree_root_blake3", tree_root_blake3);
    frame.finish_hex()
}

/// Evaluate a host activation or rollback transition fail-closed.
///
/// # Errors
///
/// Returns [`GenerationSealError`] on seal, brake, or approval failure.
pub fn evaluate_host_transition(
    request: &HostTransitionRequest,
    approval_matrix: &BoundActionApprovalMatrix,
    execution_brake: &ExecutionBrakePolicy,
) -> Result<HostTransitionReceipt, GenerationSealError> {
    validate_text_field("request.task_id", &request.task_id)?;
    validate_text_field("request.host", &request.host)?;
    if request.target_generation == 0 {
        return Err(GenerationSealError::ZeroGenerationId);
    }
    validate_digest(
        "request.policy_revision_blake3",
        &request.policy_revision_blake3,
    )?;

    request.generation_seal.verify_zero_exclusion()?;

    if request.generation_seal.host != request.host {
        return Err(GenerationSealError::TransitionSealMismatch { field: "host" });
    }
    if request.generation_seal.generation_id != request.target_generation {
        return Err(GenerationSealError::TransitionSealMismatch {
            field: "generation_id",
        });
    }
    if request
        .generation_seal
        .policy_projection
        .policy_projection_blake3
        != request.policy_revision_blake3
    {
        return Err(GenerationSealError::TransitionSealMismatch {
            field: "policy_revision_blake3",
        });
    }

    execution_brake.enforce(request)?;

    let effect_digest_blake3 = compute_transition_effect_digest(
        &request.host,
        request.transition_kind,
        request.target_generation,
        &request.generation_seal.seal_digest,
        &request.generation_seal.tree_root_blake3,
    );
    approval_matrix.authorize_transition(request, &effect_digest_blake3)?;

    let mut frame = CanonicalFrame::new(HOST_TRANSITION_RECEIPT_DOMAIN_V1);
    frame.text("task_id", &request.task_id);
    frame.text("host", &request.host);
    frame.text("transition_kind", request.transition_kind.as_str());
    frame.u64_le("target_generation", request.target_generation);
    frame.u64_le("current_generation", request.current_generation);
    frame.text("policy_revision_blake3", &request.policy_revision_blake3);
    frame.text("seal_digest", &request.generation_seal.seal_digest);
    frame.text("effect_digest_blake3", &effect_digest_blake3);
    frame.u64_le("now_unix_s", request.now_unix_s);

    Ok(HostTransitionReceipt {
        task_id: request.task_id.clone(),
        host: request.host.clone(),
        transition_kind: request.transition_kind,
        target_generation: request.target_generation,
        expected_post_effect_blake3: request.generation_seal.tree_root_blake3.clone(),
        effect_digest_blake3,
        seal_status: GenerationSealStatus::ZeroExclusion,
        receipt_digest: frame.finish_hex(),
    })
}

/// Evaluate a complete Wave 12 floating host derivation and gate `onix-deploy` admission.
///
/// # Errors
///
/// Returns [`GenerationSealError`] fail-closed if any invariant fails.
pub fn evaluate_floating_host_derivation(
    derivation: &FloatingHostDerivation,
) -> Result<FloatingHostDerivationReceipt, GenerationSealError> {
    derivation.target_profile.validate()?;
    if derivation.services.len() > MAX_DERIVATION_SERVICES {
        return Err(GenerationSealError::CollectionLimitExceeded {
            field: "derivation.services",
            count: derivation.services.len(),
            max: MAX_DERIVATION_SERVICES,
        });
    }
    for service in &derivation.services {
        derivation
            .capability_matrix
            .verify_service(&derivation.target_profile, service)?;
    }
    derivation
        .capability_matrix
        .verify_network_policy(&derivation.target_profile, &derivation.network_policy)?;
    let lowered_fw_digest = derivation
        .network_policy
        .validate_for_firewall(derivation.target_profile.firewall)?;

    derivation.boot_generation.validate()?;
    if derivation.target_profile.host != derivation.transition_request.host {
        return Err(GenerationSealError::TransitionSealMismatch {
            field: "target_profile.host",
        });
    }
    if derivation.boot_generation.generation_id != derivation.transition_request.target_generation {
        return Err(GenerationSealError::TransitionSealMismatch {
            field: "boot_generation.generation_id",
        });
    }
    if derivation
        .boot_generation
        .composefs_projection
        .post_top_script_tree_blake3
        != derivation
            .transition_request
            .generation_seal
            .tree_root_blake3
    {
        return Err(GenerationSealError::TransitionSealMismatch {
            field: "composefs_projection.post_top_script_tree_blake3",
        });
    }

    let transition_receipt = evaluate_host_transition(
        &derivation.transition_request,
        &derivation.approval_matrix,
        &derivation.execution_brake,
    )?;

    let cohort_verified_nodes = derivation.cohort_readiness.verify_for_generation(
        &derivation
            .transition_request
            .generation_seal
            .tree_root_blake3,
    )?;

    let host_generation_blake3 = compute_floating_derivation_digest(
        derivation,
        lowered_fw_digest,
        &transition_receipt,
        cohort_verified_nodes,
    );

    Ok(FloatingHostDerivationReceipt {
        schema_version: FLOATING_HOST_DERIVATION_SCHEMA_V1.to_owned(),
        host: derivation.target_profile.host.clone(),
        arch: derivation.target_profile.arch,
        kernel: derivation.target_profile.kernel,
        firewall: derivation.target_profile.firewall,
        generation_id: derivation.boot_generation.generation_id,
        generation_seal_status: GenerationSealStatus::ZeroExclusion,
        generation_seal_marker: GENERATION_SEAL_ZERO_EXCLUSION_MARKER.to_owned(),
        cohort_verified_nodes,
        transition_receipt,
        host_generation_blake3,
    })
}

fn compute_floating_derivation_digest(
    derivation: &FloatingHostDerivation,
    lowered_fw_digest: &str,
    transition_receipt: &HostTransitionReceipt,
    cohort_verified_nodes: usize,
) -> String {
    let mut frame = CanonicalFrame::new(FLOATING_HOST_DERIVATION_DOMAIN_V1);
    frame.text("schema_version", FLOATING_HOST_DERIVATION_SCHEMA_V1);
    frame.text("profile_id", &derivation.target_profile.profile_id);
    frame.text("host", &derivation.target_profile.host);
    frame.text("arch", derivation.target_profile.arch.as_str());
    frame.text("kernel", derivation.target_profile.kernel.as_str());
    frame.text("supervisor", derivation.target_profile.supervisor.as_str());
    frame.text("firewall", derivation.target_profile.firewall.as_str());
    frame.text("store_ref", &derivation.target_profile.store_ref_blake3);
    frame.count("service_count", derivation.services.len());
    for service in &derivation.services {
        frame.text("service_id", &service.service_id);
        frame.text("exec_store_ref", &service.exec_store_ref_blake3);
    }
    frame.text("network_policy_id", &derivation.network_policy.policy_id);
    frame.text("lowered_fw_digest", lowered_fw_digest);
    frame.u64_le("generation_id", derivation.boot_generation.generation_id);
    frame.text(
        "kernel_image_blake3",
        &derivation.boot_generation.kernel_image_blake3,
    );
    frame.text("initrd_blake3", &derivation.boot_generation.initrd_blake3);
    frame.text(
        "erofs_image_blake3",
        &derivation
            .boot_generation
            .composefs_projection
            .erofs_image_blake3,
    );
    frame.text(
        "fsverity_root_blake3",
        &derivation
            .boot_generation
            .composefs_projection
            .fsverity_root_blake3,
    );
    frame.text(
        "transition_receipt_digest",
        &transition_receipt.receipt_digest,
    );
    frame.text("cohort_wave_id", &derivation.cohort_readiness.wave_id);
    frame.text(
        "cohort_manifest_blake3",
        &derivation.cohort_readiness.cohort_manifest_blake3,
    );
    frame.count("cohort_verified_nodes", cohort_verified_nodes);
    frame.finish_hex()
}

pub(crate) fn bounded_non_empty_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}

fn validate_text_field(field: &'static str, value: &str) -> Result<(), GenerationSealError> {
    if bounded_non_empty_text(value, MAX_GENERATION_SEAL_FIELD_BYTES) {
        Ok(())
    } else {
        Err(GenerationSealError::InvalidField { field })
    }
}

fn validate_digest(field: &'static str, value: &str) -> Result<(), GenerationSealError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(GenerationSealError::InvalidDigest { field })
    }
}

pub(crate) struct CanonicalFrame(blake3::Hasher);

impl CanonicalFrame {
    pub(crate) fn new(domain: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(domain.as_bytes());
        Self(hasher)
    }

    pub(crate) fn bytes(&mut self, label: &str, value: &[u8]) {
        self.part(label.as_bytes());
        self.part(value);
    }

    pub(crate) fn text(&mut self, label: &str, value: &str) {
        self.bytes(label, value.as_bytes());
    }

    pub(crate) fn u64_le(&mut self, label: &str, value: u64) {
        self.bytes(label, &value.to_le_bytes());
    }

    pub(crate) fn count(&mut self, label: &str, count: usize) {
        let encoded = u64::try_from(count).unwrap_or(u64::MAX);
        self.u64_le(label, encoded);
    }

    pub(crate) fn part(&mut self, value: &[u8]) {
        let length = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&length.to_le_bytes());
        self.0.update(value);
    }

    pub(crate) fn finish_hex(self) -> String {
        self.0.finalize().to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn sample_policy_json() -> &'static str {
        r#"{
          "schema_version": "ucan-nickel-contracts.policy.v1",
          "contracts": {
            "onixos-activate": {
              "id": "onixos-activate",
              "description": "Activate sealed OnixOS host generations.",
              "resource_prefixes": ["onixos://fleet/"],
              "abilities": ["generation/activate", "generation/rollback"]
            }
          }
        }"#
    }

    fn build_derivation(
        host: &str,
        arch: TargetArch,
        kernel: TargetKernel,
        transition_kind: HostTransitionKind,
    ) -> Result<FloatingHostDerivation, Box<dyn std::error::Error>> {
        let adapter = BasaltGenerationSealAdapter::new();
        let policy = basalt::parse_policy_json(sample_policy_json())?;
        let policy_projection = adapter.admit_policy_projection(&policy, "onixos-activate")?;
        let tree_root = hash_of(&format!("{host}-gen-42-tree"));
        let generation_seal = adapter.seal_generation(
            host,
            42,
            tree_root.clone(),
            hash_of(&format!("{host}-gen-42-watchdog")),
            Vec::new(),
            policy_projection.clone(),
        )?;

        let effect_digest = compute_transition_effect_digest(
            host,
            transition_kind,
            42,
            &generation_seal.seal_digest,
            &generation_seal.tree_root_blake3,
        );

        let (supervisor, firewall, profile_id) = match (arch, kernel) {
            (TargetArch::X86_64, TargetKernel::Linux) => (
                ServiceSupervisor::LinuxSystemd,
                FirewallBackend::Nftables,
                "x86_64-linux",
            ),
            (TargetArch::Aarch64, TargetKernel::Linux) => (
                ServiceSupervisor::LinuxSystemd,
                FirewallBackend::Nftables,
                "aarch64-linux",
            ),
            (TargetArch::X86_64, TargetKernel::Bsd) => {
                (ServiceSupervisor::BsdRc, FirewallBackend::Pf, "x86_64-bsd")
            }
            (TargetArch::Aarch64, TargetKernel::Bsd) => {
                (ServiceSupervisor::BsdRc, FirewallBackend::Pf, "aarch64-bsd")
            }
        };

        Ok(FloatingHostDerivation {
            target_profile: TargetProfile {
                profile_id: profile_id.to_owned(),
                host: host.to_owned(),
                arch,
                kernel,
                supervisor,
                firewall,
                store_ref_blake3: hash_of(&format!("store-ref-{profile_id}")),
            },
            services: vec![ServiceIR {
                service_id: "mantle-fleet-agent".to_owned(),
                exec_store_ref_blake3: hash_of("mantle-fleet-agent-bin"),
                required_capabilities: ["credential.load", "hardening.no-new-privileges"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                ports: vec![443, 8443],
            }],
            network_policy: NetworkPolicyIR {
                policy_id: "fleet-ingress-v1".to_owned(),
                default_ingress: NetworkRuleAction::Deny,
                rules: vec![NetworkPolicyRule {
                    rule_id: "allow-https".to_owned(),
                    protocol: "tcp".to_owned(),
                    port: 443,
                    action: NetworkRuleAction::Allow,
                    required_primitives: ["drop-default", "stateful-ct"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                }],
                lowered_nftables_blake3: Some(hash_of("lowered-nftables-v1")),
                lowered_pf_blake3: Some(hash_of("lowered-pf-v1")),
            },
            boot_generation: BootGenerationIR {
                generation_id: 42,
                kernel_image_blake3: hash_of(&format!("{profile_id}-kernel")),
                initrd_blake3: hash_of(&format!("{profile_id}-initrd")),
                toplevel_store_ref_blake3: hash_of(&format!("{profile_id}-toplevel")),
                composefs_projection: ComposefsProjectionContract {
                    erofs_image_blake3: hash_of(&format!("{host}-erofs")),
                    fsverity_root_blake3: hash_of(&format!("{host}-fsverity")),
                    post_top_script_tree_blake3: tree_root.clone(),
                    excluded_paths: Vec::new(),
                    read_only_root: true,
                },
            },
            capability_matrix: SubstrateCapabilityMatrix::default_multi_kernel(),
            transition_request: HostTransitionRequest {
                task_id: "wave12-deploy-001".to_owned(),
                host: host.to_owned(),
                transition_kind,
                target_generation: 42,
                current_generation: 41,
                policy_revision_blake3: policy_projection.policy_projection_blake3.clone(),
                generation_seal,
                command_argv: vec!["onix-deploy".to_owned(), host.to_owned()],
                now_unix_s: 1_790_000_000,
            },
            approval_matrix: BoundActionApprovalMatrix::new(vec![BoundActionApproval {
                task_id: "wave12-deploy-001".to_owned(),
                host: host.to_owned(),
                transition_kind,
                target_generation: 42,
                policy_revision_blake3: policy_projection.policy_projection_blake3,
                effect_digest_blake3: effect_digest,
                expires_at_exclusive_unix_s: 1_790_000_600,
            }]),
            execution_brake: ExecutionBrakePolicy {
                state: ExecutionBrakeState::Armed,
                trip_reason: None,
                blocked_argv_prefixes: vec![
                    "rm -rf /".to_owned(),
                    "switch-to-configuration".to_owned(),
                ],
                allowed_target_hosts: [host.to_owned()].into_iter().collect(),
                max_concurrent_transitions: 2,
                active_transitions: 0,
                post_effect_mode: PostEffectVerificationMode::Required,
            },
            cohort_readiness: ChaosControlCohortReadiness {
                wave_id: WAVE10_COHORT_WAVE_ID.to_owned(),
                cohort_manifest_blake3: hash_of("wave10-cohort-manifest"),
                required_node_count: 3,
                node_proofs: vec![
                    CohortNodeBootProof {
                        node_id: "cohort-node-1".to_owned(),
                        arch,
                        generation_tree_root_blake3: tree_root.clone(),
                        determinism_digest_blake3: hash_of("cohort-boot-1"),
                        boot_passed: true,
                    },
                    CohortNodeBootProof {
                        node_id: "cohort-node-2".to_owned(),
                        arch,
                        generation_tree_root_blake3: tree_root.clone(),
                        determinism_digest_blake3: hash_of("cohort-boot-2"),
                        boot_passed: true,
                    },
                    CohortNodeBootProof {
                        node_id: "cohort-node-3".to_owned(),
                        arch,
                        generation_tree_root_blake3: tree_root,
                        determinism_digest_blake3: hash_of("cohort-boot-3"),
                        boot_passed: true,
                    },
                ],
            },
        })
    }

    #[test]
    fn gates_multi_arch_linux_and_bsd_pf_derivations() -> Result<(), Box<dyn std::error::Error>> {
        let adapter = BasaltGenerationSealAdapter::new();
        let mac_pro = build_derivation(
            "britton-mac-pro",
            TargetArch::Aarch64,
            TargetKernel::Linux,
            HostTransitionKind::Activate,
        )?;
        let receipt = adapter.gate_onix_deploy(&mac_pro)?;
        assert_eq!(receipt.arch, TargetArch::Aarch64);
        assert_eq!(
            receipt.generation_seal_marker,
            GENERATION_SEAL_ZERO_EXCLUSION_MARKER
        );
        assert_eq!(receipt.cohort_verified_nodes, 3);

        let bsd = build_derivation(
            "edge-bsd-01",
            TargetArch::Aarch64,
            TargetKernel::Bsd,
            HostTransitionKind::Rollback,
        )?;
        let bsd_receipt = adapter.gate_onix_deploy(&bsd)?;
        assert_eq!(bsd_receipt.firewall, FirewallBackend::Pf);
        assert_eq!(
            bsd_receipt.transition_receipt.transition_kind,
            HostTransitionKind::Rollback
        );
        Ok(())
    }

    #[test]
    fn fails_closed_on_exclusions_tripped_brake_missing_pf_and_missing_cohort()
    -> Result<(), Box<dyn std::error::Error>> {
        let adapter = BasaltGenerationSealAdapter::new();
        let base = build_derivation(
            "edge-bsd-01",
            TargetArch::Aarch64,
            TargetKernel::Bsd,
            HostTransitionKind::Activate,
        )?;

        // 1. Excluded file -> GENERATION_SEAL=FAIL
        let mut with_exclusion = base.clone();
        let bad_seal = adapter.seal_generation(
            "edge-bsd-01",
            42,
            base.transition_request
                .generation_seal
                .tree_root_blake3
                .clone(),
            hash_of("watchdog"),
            vec!["/var/lib/unsealed".to_owned()],
            base.transition_request
                .generation_seal
                .policy_projection
                .clone(),
        )?;
        assert_eq!(bad_seal.status_marker(), GENERATION_SEAL_FAIL_MARKER);
        with_exclusion.transition_request.generation_seal = bad_seal;
        assert_eq!(
            adapter.gate_onix_deploy(&with_exclusion),
            Err(GenerationSealError::NonZeroExclusions {
                count: 1,
                marker: GENERATION_SEAL_FAIL_MARKER,
            })
        );

        // 2. Tripped execution brake
        let mut tripped = base.clone();
        tripped.execution_brake.state = ExecutionBrakeState::Tripped;
        tripped.execution_brake.trip_reason = Some("emergency-stop".to_owned());
        assert_eq!(
            adapter.gate_onix_deploy(&tripped),
            Err(GenerationSealError::ExecutionBrakeTripped {
                reason: "emergency-stop".to_owned(),
            })
        );

        // 3. Missing pf lowering receipt
        let mut missing_pf = base.clone();
        missing_pf.network_policy.lowered_pf_blake3 = None;
        assert_eq!(
            adapter.gate_onix_deploy(&missing_pf),
            Err(GenerationSealError::MissingFirewallLoweringReceipt {
                firewall: FirewallBackend::Pf,
            })
        );

        // 4. Failed / insufficient ChaosControl 3-node cohort boot proof
        let mut failed_cohort = base;
        if let Some(first) = failed_cohort.cohort_readiness.node_proofs.first_mut() {
            first.boot_passed = false;
        }
        assert_eq!(
            adapter.gate_onix_deploy(&failed_cohort),
            Err(GenerationSealError::CohortNodeBootFailed {
                node_id: "cohort-node-1".to_owned(),
            })
        );
        Ok(())
    }
}
