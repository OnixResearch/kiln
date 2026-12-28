//! Wave 12 multi-kernel & multi-arch (`x86_64` + `aarch64` / `britton-mac-pro`) fleet
//! generation continuum gate prior to `onix-deploy`.
//!
//! Enforces `GENERATION_SEAL=ZERO_EXCLUSION`, bound-action execution brakes,
//! `mantle-fleet` + declarative `mneme` agent-client module invariants, multi-kernel
//! `nftables` + `pf` lowering receipts, and `ChaosControl` Wave 10 3-node
//! cohort-before-metal boot readiness fail-closed.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::service_bundle::MANTLE_STORE_PREFIX;

/// Canonical schema version for multi-kernel, multi-arch fleet manifests.
pub const MULTI_KERNEL_FLEET_MANIFEST_SCHEMA: &str = "onixos.multi-kernel-fleet-manifest.v1";

/// Canonical schema version for `onix-deploy` admission receipts.
pub const ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA: &str = "onixos.deploy-admission-receipt.v1";

/// Canonical wire marker emitted when every host generation seals with zero exclusions.
pub const GENERATION_SEAL_ZERO_EXCLUSION_MARKER: &str = "GENERATION_SEAL=ZERO_EXCLUSION";

/// Canonical wire marker emitted when any host generation seal fails closed.
pub const GENERATION_SEAL_FAIL_MARKER: &str = "GENERATION_SEAL=FAIL";

/// Required `ChaosControl` Wave 10 cohort identifier prior to `onix-deploy`.
pub const WAVE10_COHORT_WAVE_ID: &str = "wave10-chaoscontrol-hypervisor";

/// Minimum number of distinct passing cohort nodes required prior to `onix-deploy`.
pub const MIN_COHORT_NODES: usize = 3;

/// Expected lowercase hexadecimal length for canonical `BLAKE3` digests.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Legacy Nix store prefix explicitly forbidden in `mantle-fleet` module paths.
const NIX_STORE_PREFIX: &str = "/nix/store";

/// Maximum bounded text field byte length.
const MAX_FIELD_BYTES: usize = 512;

/// Maximum hosts permitted in a single multi-arch fleet manifest.
const MAX_FLEET_HOSTS: usize = 512;

/// Maximum cohort node proofs permitted.
const MAX_COHORT_NODES: usize = 64;

/// Maximum blocked argv prefixes permitted in a fleet execution brake.
const MAX_BLOCKED_ARGV_PREFIXES: usize = 128;

/// Domain separator for host transition effect digests.
const FLEET_TRANSITION_EFFECT_DOMAIN: &[u8] = b"onixos.multi-kernel-fleet.transition-effect.v1\0";

/// Domain separator for fleet manifest canonical digests.
const FLEET_MANIFEST_DOMAIN: &[u8] = b"onixos.multi-kernel-fleet.manifest.v1\0";

/// Domain separator for `onix-deploy` admission receipts.
const DEPLOY_ADMISSION_RECEIPT_DOMAIN: &[u8] = b"onixos.deploy-admission-receipt.v1\0";

/// Zero-exclusion generation seal status (`GENERATION_SEAL=ZERO_EXCLUSION|FAIL`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GenerationSealStatus {
    ZeroExclusion,
    Fail,
}

impl GenerationSealStatus {
    /// Return the full wire marker (`GENERATION_SEAL=ZERO_EXCLUSION` or `GENERATION_SEAL=FAIL`).
    #[must_use]
    pub const fn as_marker(self) -> &'static str {
        match self {
            Self::ZeroExclusion => GENERATION_SEAL_ZERO_EXCLUSION_MARKER,
            Self::Fail => GENERATION_SEAL_FAIL_MARKER,
        }
    }
}

/// Multi-arch, multi-kernel target triple for an `OnixOS` fleet host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FleetTargetArch {
    X86_64Linux,
    Aarch64Linux,
    X86_64Bsd,
    Aarch64Bsd,
}

impl FleetTargetArch {
    /// Return the canonical target triple string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64Linux => "x86_64-linux",
            Self::Aarch64Linux => "aarch64-linux",
            Self::X86_64Bsd => "x86_64-bsd",
            Self::Aarch64Bsd => "aarch64-bsd",
        }
    }

    /// Return `true` when this target is `x86_64`.
    #[must_use]
    pub const fn is_x86_64(self) -> bool {
        matches!(self, Self::X86_64Linux | Self::X86_64Bsd)
    }

    /// Return `true` when this target is `aarch64` (for example `britton-mac-pro`).
    #[must_use]
    pub const fn is_aarch64(self) -> bool {
        matches!(self, Self::Aarch64Linux | Self::Aarch64Bsd)
    }

    /// Return the required firewall backend for this target's kernel.
    #[must_use]
    pub const fn expected_firewall(self) -> FirewallBackend {
        match self {
            Self::X86_64Linux | Self::Aarch64Linux => FirewallBackend::Nftables,
            Self::X86_64Bsd | Self::Aarch64Bsd => FirewallBackend::Pf,
        }
    }
}

/// Kernel firewall backend lowered from `NetworkPolicyIR`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirewallBackend {
    Nftables,
    Pf,
}

impl FirewallBackend {
    /// Return the canonical backend string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nftables => "nftables",
            Self::Pf => "pf",
        }
    }
}

/// Host generation transition governed by bound approvals and execution brakes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetTransitionKind {
    Activate,
    Rollback,
}

impl FleetTransitionKind {
    /// Return the canonical transition label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Rollback => "rollback",
        }
    }
}

/// `mantle-fleet` module invariants bound to a host derivation (`onix-core`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MantleFleetModuleInvariant {
    pub store_path: String,
    pub rustc_wrapper_blake3: String,
    pub fleet_module_blake3: String,
    pub binary_cache_uri: String,
}

impl MantleFleetModuleInvariant {
    /// Validate Nix-free `/mantle/store/` prefix and canonical `BLAKE3` digests.
    pub fn validate(&self, host: &str) -> Result<(), MultiKernelFleetError> {
        if self.store_path.starts_with(NIX_STORE_PREFIX) {
            return Err(MultiKernelFleetError::MantleFleetInvariantViolated {
                host: host.to_owned(),
                detail: format!("forbidden legacy /nix/store path: {:?}", self.store_path),
            });
        }
        if !self.store_path.starts_with(MANTLE_STORE_PREFIX)
            || self.store_path.len() <= MANTLE_STORE_PREFIX.len()
            || self.store_path.contains("..")
            || !bounded_non_empty_text(&self.store_path)
        {
            return Err(MultiKernelFleetError::MantleFleetInvariantViolated {
                host: host.to_owned(),
                detail: format!("invalid mantle store path: {:?}", self.store_path),
            });
        }
        validate_digest(
            "mantle_fleet.rustc_wrapper_blake3",
            &self.rustc_wrapper_blake3,
        )?;
        validate_digest(
            "mantle_fleet.fleet_module_blake3",
            &self.fleet_module_blake3,
        )?;
        if !bounded_non_empty_text(&self.binary_cache_uri) {
            return Err(MultiKernelFleetError::MantleFleetInvariantViolated {
                host: host.to_owned(),
                detail: "binary_cache_uri must be non-empty bounded text".to_owned(),
            });
        }
        Ok(())
    }
}

/// Declarative `mneme` agent-client module invariants (`dots-onixos`) bound to the host derivation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MnemeAgentClientInvariant {
    pub module_id: String,
    pub client_module_blake3: String,
    pub host_derivation_blake3: String,
    pub endpoint_uri: String,
    pub declared_capabilities: BTreeSet<String>,
}

impl MnemeAgentClientInvariant {
    /// Validate declarative `mneme` agent-client binding to the host generation tree root.
    pub fn validate(
        &self,
        host: &str,
        expected_tree_root_blake3: &str,
    ) -> Result<(), MultiKernelFleetError> {
        if !bounded_non_empty_text(&self.module_id) {
            return Err(MultiKernelFleetError::MnemeClientInvariantViolated {
                host: host.to_owned(),
                detail: "module_id must be non-empty bounded text".to_owned(),
            });
        }
        validate_digest(
            "mneme_client.client_module_blake3",
            &self.client_module_blake3,
        )?;
        validate_digest(
            "mneme_client.host_derivation_blake3",
            &self.host_derivation_blake3,
        )?;
        if self.host_derivation_blake3 != expected_tree_root_blake3 {
            return Err(MultiKernelFleetError::MnemeClientInvariantViolated {
                host: host.to_owned(),
                detail: "host_derivation_blake3 does not match host generation tree root"
                    .to_owned(),
            });
        }
        if !bounded_non_empty_text(&self.endpoint_uri) {
            return Err(MultiKernelFleetError::MnemeClientInvariantViolated {
                host: host.to_owned(),
                detail: "endpoint_uri must be non-empty bounded text".to_owned(),
            });
        }
        if self.declared_capabilities.is_empty() {
            return Err(MultiKernelFleetError::MnemeClientInvariantViolated {
                host: host.to_owned(),
                detail: "declared_capabilities must not be empty".to_owned(),
            });
        }
        for capability in &self.declared_capabilities {
            if !bounded_non_empty_text(capability) {
                return Err(MultiKernelFleetError::MnemeClientInvariantViolated {
                    host: host.to_owned(),
                    detail: "invalid capability token in declared_capabilities".to_owned(),
                });
            }
        }
        Ok(())
    }
}

/// Multi-kernel lowering receipts verifying `ServiceIR`, `BootGenerationIR`, `nftables`, and `pf`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiKernelLoweringReceipts {
    pub service_ir_blake3: String,
    pub boot_generation_ir_blake3: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nftables_lowering_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pf_lowering_blake3: Option<String>,
}

impl MultiKernelLoweringReceipts {
    /// Require canonical lowering receipts for `ServiceIR`, `BootGenerationIR`, `nftables`, and `pf`.
    pub fn validate(&self) -> Result<(), MultiKernelFleetError> {
        validate_digest("lowering.service_ir_blake3", &self.service_ir_blake3)?;
        validate_digest(
            "lowering.boot_generation_ir_blake3",
            &self.boot_generation_ir_blake3,
        )?;
        let Some(nftables) = self.nftables_lowering_blake3.as_deref() else {
            return Err(MultiKernelFleetError::MissingLoweringReceipt {
                backend: FirewallBackend::Nftables,
            });
        };
        validate_digest("lowering.nftables_lowering_blake3", nftables)?;

        let Some(pf) = self.pf_lowering_blake3.as_deref() else {
            return Err(MultiKernelFleetError::MissingLoweringReceipt {
                backend: FirewallBackend::Pf,
            });
        };
        validate_digest("lowering.pf_lowering_blake3", pf)?;
        Ok(())
    }
}

/// Per-host declarative entry inside a [`MultiArchFleetManifest`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiArchHostManifest {
    pub host: String,
    pub arch: FleetTargetArch,
    pub generation_id: u64,
    pub firewall_backend: FirewallBackend,
    pub tree_root_blake3: String,
    pub composefs_erofs_blake3: String,
    pub policy_projection_blake3: String,
    pub excluded_paths: Vec<String>,
    pub mantle_fleet: MantleFleetModuleInvariant,
    pub mneme_agent_client: MnemeAgentClientInvariant,
}

impl MultiArchHostManifest {
    /// Compute this host's seal status (`ZeroExclusion` iff `excluded_paths` is empty).
    #[must_use]
    pub fn seal_status(&self) -> GenerationSealStatus {
        if self.excluded_paths.is_empty() {
            GenerationSealStatus::ZeroExclusion
        } else {
            GenerationSealStatus::Fail
        }
    }

    /// Validate zero-exclusion sealing, substrate consistency, and module invariants fail-closed.
    pub fn validate(&self) -> Result<(), MultiKernelFleetError> {
        if !bounded_non_empty_text(&self.host) {
            return Err(MultiKernelFleetError::InvalidField { field: "host.host" });
        }
        if self.generation_id == 0 {
            return Err(MultiKernelFleetError::ZeroGenerationId {
                host: self.host.clone(),
            });
        }
        if self.firewall_backend != self.arch.expected_firewall() {
            return Err(MultiKernelFleetError::IncompatibleFirewallBackend {
                host: self.host.clone(),
                arch: self.arch,
                firewall: self.firewall_backend,
            });
        }
        validate_digest("host.tree_root_blake3", &self.tree_root_blake3)?;
        validate_digest("host.composefs_erofs_blake3", &self.composefs_erofs_blake3)?;
        validate_digest(
            "host.policy_projection_blake3",
            &self.policy_projection_blake3,
        )?;
        if !self.excluded_paths.is_empty() {
            return Err(MultiKernelFleetError::GenerationSealFailed {
                host: self.host.clone(),
                excluded_count: self.excluded_paths.len(),
                marker: GENERATION_SEAL_FAIL_MARKER,
            });
        }
        self.mantle_fleet.validate(&self.host)?;
        self.mneme_agent_client
            .validate(&self.host, &self.tree_root_blake3)?;
        Ok(())
    }
}

/// Multi-arch (`x86_64` + `aarch64`) fleet manifest checked prior to `onix-deploy`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiArchFleetManifest {
    pub schema_version: String,
    pub fleet_revision_blake3: String,
    pub lowering_receipts: MultiKernelLoweringReceipts,
    pub hosts: Vec<MultiArchHostManifest>,
}

impl MultiArchFleetManifest {
    /// Validate schema, multi-kernel lowering receipts, `x86_64` + `aarch64` coverage, and all hosts.
    pub fn validate(&self) -> Result<(usize, usize), MultiKernelFleetError> {
        if self.schema_version != MULTI_KERNEL_FLEET_MANIFEST_SCHEMA {
            return Err(MultiKernelFleetError::InvalidSchema {
                expected: MULTI_KERNEL_FLEET_MANIFEST_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_digest(
            "manifest.fleet_revision_blake3",
            &self.fleet_revision_blake3,
        )?;
        self.lowering_receipts.validate()?;
        if self.hosts.is_empty() {
            return Err(MultiKernelFleetError::EmptyFleetManifest);
        }
        if self.hosts.len() > MAX_FLEET_HOSTS {
            return Err(MultiKernelFleetError::CollectionLimitExceeded {
                field: "manifest.hosts",
                count: self.hosts.len(),
                max: MAX_FLEET_HOSTS,
            });
        }

        let mut seen = BTreeSet::new();
        let mut x86_64_count = 0_usize;
        let mut aarch64_count = 0_usize;
        for host in &self.hosts {
            host.validate()?;
            if !seen.insert(host.host.as_str()) {
                return Err(MultiKernelFleetError::DuplicateHost {
                    host: host.host.clone(),
                });
            }
            if host.arch.is_x86_64() {
                x86_64_count = x86_64_count.saturating_add(1);
            }
            if host.arch.is_aarch64() {
                aarch64_count = aarch64_count.saturating_add(1);
            }
        }
        if x86_64_count == 0 {
            return Err(MultiKernelFleetError::MissingArchCoverage { arch: "x86_64" });
        }
        if aarch64_count == 0 {
            return Err(MultiKernelFleetError::MissingArchCoverage { arch: "aarch64" });
        }
        Ok((x86_64_count, aarch64_count))
    }

    /// Compute the canonical lowercase 64-hex `BLAKE3` digest of this fleet manifest.
    #[must_use]
    pub fn canonical_digest(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(FLEET_MANIFEST_DOMAIN);
        hash_str(&mut hasher, &self.schema_version);
        hash_str(&mut hasher, &self.fleet_revision_blake3);
        hash_str(&mut hasher, &self.lowering_receipts.service_ir_blake3);
        hash_str(
            &mut hasher,
            &self.lowering_receipts.boot_generation_ir_blake3,
        );
        hash_str(
            &mut hasher,
            self.lowering_receipts
                .nftables_lowering_blake3
                .as_deref()
                .unwrap_or(""),
        );
        hash_str(
            &mut hasher,
            self.lowering_receipts
                .pf_lowering_blake3
                .as_deref()
                .unwrap_or(""),
        );

        let mut ordered: Vec<&MultiArchHostManifest> = self.hosts.iter().collect();
        ordered.sort_by(|left, right| left.host.cmp(&right.host));
        hash_u64(
            &mut hasher,
            u64::try_from(ordered.len()).unwrap_or(u64::MAX),
        );
        for host in ordered {
            hash_str(&mut hasher, &host.host);
            hash_str(&mut hasher, host.arch.as_str());
            hash_u64(&mut hasher, host.generation_id);
            hash_str(&mut hasher, host.firewall_backend.as_str());
            hash_str(&mut hasher, &host.tree_root_blake3);
            hash_str(&mut hasher, &host.composefs_erofs_blake3);
            hash_str(&mut hasher, &host.policy_projection_blake3);
            hash_str(&mut hasher, &host.mantle_fleet.store_path);
            hash_str(&mut hasher, &host.mantle_fleet.rustc_wrapper_blake3);
            hash_str(&mut hasher, &host.mantle_fleet.fleet_module_blake3);
            hash_str(&mut hasher, &host.mneme_agent_client.module_id);
            hash_str(&mut hasher, &host.mneme_agent_client.client_module_blake3);
        }
        hasher.finalize().to_hex().to_string()
    }
}

/// Exact bound-action approval entry for a single fleet host transition.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetBoundApproval {
    pub task_id: String,
    pub host: String,
    pub transition_kind: FleetTransitionKind,
    pub target_generation: u64,
    pub policy_revision_blake3: String,
    pub effect_digest_blake3: String,
    pub expires_at_exclusive_unix_s: u64,
}

/// Deterministic execution brake protecting `onix-deploy` fleet activations and rollbacks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetExecutionBrake {
    pub tripped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip_reason: Option<String>,
    pub blocked_argv_prefixes: Vec<String>,
    pub allowed_hosts: BTreeSet<String>,
    pub max_concurrent_deploys: u32,
    pub active_deploys: u32,
}

impl FleetExecutionBrake {
    /// Enforce execution brake invariants against a single host transition command.
    pub fn enforce(
        &self,
        host: &str,
        command_argv: &[String],
    ) -> Result<(), MultiKernelFleetError> {
        if self.blocked_argv_prefixes.len() > MAX_BLOCKED_ARGV_PREFIXES {
            return Err(MultiKernelFleetError::CollectionLimitExceeded {
                field: "brake.blocked_argv_prefixes",
                count: self.blocked_argv_prefixes.len(),
                max: MAX_BLOCKED_ARGV_PREFIXES,
            });
        }
        if self.tripped {
            return Err(MultiKernelFleetError::ExecutionBrakeTripped {
                reason: self
                    .trip_reason
                    .clone()
                    .unwrap_or_else(|| "fleet execution brake tripped".to_owned()),
            });
        }
        if self.max_concurrent_deploys == 0 || self.active_deploys >= self.max_concurrent_deploys {
            return Err(MultiKernelFleetError::ConcurrencyBrakeTripped {
                active: self.active_deploys,
                max: self.max_concurrent_deploys,
            });
        }
        if !self.allowed_hosts.contains(host) {
            return Err(MultiKernelFleetError::HostBlockedByExecutionBrake {
                host: host.to_owned(),
            });
        }
        if command_argv.is_empty() {
            return Err(MultiKernelFleetError::InvalidField {
                field: "transition.command_argv",
            });
        }
        let joined = command_argv.join(" ");
        for prefix in &self.blocked_argv_prefixes {
            if !bounded_non_empty_text(prefix) {
                return Err(MultiKernelFleetError::InvalidField {
                    field: "brake.blocked_argv_prefixes",
                });
            }
            if joined.starts_with(prefix.as_str())
                || command_argv
                    .iter()
                    .any(|arg| arg.starts_with(prefix.as_str()))
            {
                return Err(MultiKernelFleetError::BlockedArgvPrefix {
                    prefix: prefix.clone(),
                });
            }
        }
        Ok(())
    }
}

/// One host activation or rollback command scheduled under `onix-deploy`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetTransitionCommand {
    pub host: String,
    pub transition_kind: FleetTransitionKind,
    pub command_argv: Vec<String>,
}

/// Per-node boot verification proof inside `ChaosControl` Wave 10's 3-node cohort.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortBootNodeReceipt {
    pub node_id: String,
    pub arch: FleetTargetArch,
    pub fleet_manifest_digest: String,
    pub determinism_digest_blake3: String,
    pub boot_passed: bool,
}

/// `ChaosControl` Wave 10 3-node cohort-before-metal boot readiness proof.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortBeforeMetalProof {
    pub wave_id: String,
    pub cohort_manifest_blake3: String,
    pub nodes: Vec<CohortBootNodeReceipt>,
}

impl CohortBeforeMetalProof {
    /// Verify at least 3 distinct passing cohort nodes bound to `expected_manifest_digest`.
    pub fn verify_against_manifest(
        &self,
        expected_manifest_digest: &str,
    ) -> Result<usize, MultiKernelFleetError> {
        if self.wave_id != WAVE10_COHORT_WAVE_ID {
            return Err(MultiKernelFleetError::InvalidCohortWaveId {
                expected: WAVE10_COHORT_WAVE_ID,
                actual: self.wave_id.clone(),
            });
        }
        validate_digest(
            "cohort.cohort_manifest_blake3",
            &self.cohort_manifest_blake3,
        )?;
        validate_digest("expected_manifest_digest", expected_manifest_digest)?;
        if self.nodes.len() > MAX_COHORT_NODES {
            return Err(MultiKernelFleetError::CollectionLimitExceeded {
                field: "cohort.nodes",
                count: self.nodes.len(),
                max: MAX_COHORT_NODES,
            });
        }
        let mut seen_nodes = BTreeSet::new();
        for node in &self.nodes {
            if !bounded_non_empty_text(&node.node_id) {
                return Err(MultiKernelFleetError::InvalidField {
                    field: "cohort.node_id",
                });
            }
            validate_digest("cohort.fleet_manifest_digest", &node.fleet_manifest_digest)?;
            validate_digest(
                "cohort.determinism_digest_blake3",
                &node.determinism_digest_blake3,
            )?;
            if !node.boot_passed {
                return Err(MultiKernelFleetError::CohortBootFailed {
                    node_id: node.node_id.clone(),
                });
            }
            if node.fleet_manifest_digest != expected_manifest_digest {
                return Err(MultiKernelFleetError::CohortManifestMismatch {
                    node_id: node.node_id.clone(),
                });
            }
            if !seen_nodes.insert(node.node_id.as_str()) {
                return Err(MultiKernelFleetError::DuplicateCohortNode {
                    node_id: node.node_id.clone(),
                });
            }
        }
        if seen_nodes.len() < MIN_COHORT_NODES {
            return Err(MultiKernelFleetError::InsufficientCohortNodes {
                verified: seen_nodes.len(),
                required: MIN_COHORT_NODES,
            });
        }
        Ok(seen_nodes.len())
    }
}

/// Complete admission request gated prior to `onix-deploy`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixDeployAdmissionRequest {
    pub task_id: String,
    pub now_unix_s: u64,
    pub manifest: MultiArchFleetManifest,
    pub transitions: Vec<FleetTransitionCommand>,
    pub approvals: Vec<FleetBoundApproval>,
    pub execution_brake: FleetExecutionBrake,
    pub cohort_proof: CohortBeforeMetalProof,
}

/// Sealed `onix-deploy` admission receipt emitted only when all Wave 12 gates pass.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnixDeployAdmissionReceipt {
    pub schema_version: String,
    pub task_id: String,
    pub fleet_manifest_digest: String,
    pub generation_seal_status: GenerationSealStatus,
    pub generation_seal_marker: String,
    pub x86_64_host_count: usize,
    pub aarch64_host_count: usize,
    pub cohort_verified_nodes: usize,
    pub admitted_hosts: Vec<String>,
    pub receipt_digest: String,
}

/// Exhaustive fail-closed errors for Wave 12 multi-kernel fleet admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MultiKernelFleetError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidField {
        field: &'static str,
    },
    InvalidDigest {
        field: &'static str,
    },
    ZeroGenerationId {
        host: String,
    },
    EmptyFleetManifest,
    EmptyTransitions,
    CollectionLimitExceeded {
        field: &'static str,
        count: usize,
        max: usize,
    },
    DuplicateHost {
        host: String,
    },
    UnknownTransitionHost {
        host: String,
    },
    MissingArchCoverage {
        arch: &'static str,
    },
    MissingLoweringReceipt {
        backend: FirewallBackend,
    },
    IncompatibleFirewallBackend {
        host: String,
        arch: FleetTargetArch,
        firewall: FirewallBackend,
    },
    GenerationSealFailed {
        host: String,
        excluded_count: usize,
        marker: &'static str,
    },
    MantleFleetInvariantViolated {
        host: String,
        detail: String,
    },
    MnemeClientInvariantViolated {
        host: String,
        detail: String,
    },
    ExecutionBrakeTripped {
        reason: String,
    },
    ConcurrencyBrakeTripped {
        active: u32,
        max: u32,
    },
    HostBlockedByExecutionBrake {
        host: String,
    },
    BlockedArgvPrefix {
        prefix: String,
    },
    UnboundHostTransition {
        host: String,
        transition_kind: FleetTransitionKind,
    },
    ApprovalExpiredAtBoundary {
        host: String,
        now_unix_s: u64,
        expires_at_exclusive_unix_s: u64,
    },
    InvalidCohortWaveId {
        expected: &'static str,
        actual: String,
    },
    CohortBootFailed {
        node_id: String,
    },
    CohortManifestMismatch {
        node_id: String,
    },
    DuplicateCohortNode {
        node_id: String,
    },
    InsufficientCohortNodes {
        verified: usize,
        required: usize,
    },
    ReceiptDigestMismatch {
        expected: String,
        actual: String,
    },
}

impl fmt::Display for MultiKernelFleetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(
                    f,
                    "invalid schema_version {actual:?}, expected {expected:?}"
                )
            }
            Self::InvalidField { field } => write!(f, "invalid field {field}"),
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "invalid canonical lowercase 64-hex BLAKE3 digest for {field}"
                )
            }
            Self::ZeroGenerationId { host } => {
                write!(f, "host {host:?} declared zero generation_id")
            }
            Self::EmptyFleetManifest => f.write_str("multi-arch fleet manifest has no hosts"),
            Self::EmptyTransitions => {
                f.write_str("onix-deploy admission request has no host transitions")
            }
            Self::CollectionLimitExceeded { field, count, max } => {
                write!(f, "collection {field} count {count} exceeds maximum {max}")
            }
            Self::DuplicateHost { host } => write!(f, "duplicate host in manifest: {host:?}"),
            Self::UnknownTransitionHost { host } => {
                write!(f, "transition references unknown manifest host {host:?}")
            }
            Self::MissingArchCoverage { arch } => {
                write!(
                    f,
                    "multi-arch fleet manifest lacks required {arch} host coverage"
                )
            }
            Self::MissingLoweringReceipt { backend } => {
                write!(
                    f,
                    "multi-kernel lowering lacks required {:?} firewall receipt",
                    backend.as_str()
                )
            }
            Self::IncompatibleFirewallBackend {
                host,
                arch,
                firewall,
            } => write!(
                f,
                "host {host:?} arch {} is incompatible with firewall {}",
                arch.as_str(),
                firewall.as_str()
            ),
            Self::GenerationSealFailed {
                host,
                excluded_count,
                marker,
            } => write!(
                f,
                "{marker}: host {host:?} has {excluded_count} excluded path(s)"
            ),
            Self::MantleFleetInvariantViolated { host, detail } => {
                write!(f, "mantle-fleet invariant violated on {host:?}: {detail}")
            }
            Self::MnemeClientInvariantViolated { host, detail } => {
                write!(
                    f,
                    "mneme agent-client invariant violated on {host:?}: {detail}"
                )
            }
            Self::ExecutionBrakeTripped { reason } => {
                write!(f, "fleet execution brake tripped: {reason}")
            }
            Self::ConcurrencyBrakeTripped { active, max } => {
                write!(
                    f,
                    "fleet concurrency brake tripped: active {active} >= max {max}"
                )
            }
            Self::HostBlockedByExecutionBrake { host } => {
                write!(f, "host {host:?} is not permitted by execution brake")
            }
            Self::BlockedArgvPrefix { prefix } => {
                write!(f, "command argv matched blocked prefix {prefix:?}")
            }
            Self::UnboundHostTransition {
                host,
                transition_kind,
            } => write!(
                f,
                "unbound {} transition for host {host:?}",
                transition_kind.as_str()
            ),
            Self::ApprovalExpiredAtBoundary {
                host,
                now_unix_s,
                expires_at_exclusive_unix_s,
            } => write!(
                f,
                "approval for {host:?} expired at boundary: now {now_unix_s} >= {expires_at_exclusive_unix_s}"
            ),
            Self::InvalidCohortWaveId { expected, actual } => {
                write!(
                    f,
                    "invalid cohort wave id {actual:?}, expected {expected:?}"
                )
            }
            Self::CohortBootFailed { node_id } => {
                write!(f, "ChaosControl cohort node {node_id:?} failed boot")
            }
            Self::CohortManifestMismatch { node_id } => {
                write!(
                    f,
                    "ChaosControl cohort node {node_id:?} booted mismatched fleet manifest"
                )
            }
            Self::DuplicateCohortNode { node_id } => {
                write!(f, "duplicate ChaosControl cohort node {node_id:?}")
            }
            Self::InsufficientCohortNodes { verified, required } => write!(
                f,
                "insufficient ChaosControl cohort boot proofs: verified {verified} < required {required}"
            ),
            Self::ReceiptDigestMismatch { expected, actual } => write!(
                f,
                "onix-deploy admission receipt digest mismatch: expected {expected}, actual {actual}"
            ),
        }
    }
}

impl std::error::Error for MultiKernelFleetError {}

/// Compute the canonical lowercase 64-hex `BLAKE3` bound-action effect digest for a host transition.
#[must_use]
pub fn compute_fleet_transition_effect_digest(
    host: &MultiArchHostManifest,
    transition_kind: FleetTransitionKind,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(FLEET_TRANSITION_EFFECT_DOMAIN);
    hash_str(&mut hasher, &host.host);
    hash_str(&mut hasher, host.arch.as_str());
    hash_str(&mut hasher, transition_kind.as_str());
    hash_u64(&mut hasher, host.generation_id);
    hash_str(&mut hasher, &host.tree_root_blake3);
    hash_str(&mut hasher, &host.policy_projection_blake3);
    hasher.finalize().to_hex().to_string()
}

/// Gate `onix-deploy` admission across multi-arch hosts, zero-exclusion sealing,
/// bound-action execution brakes, module invariants, and Wave 10 3-node cohort proofs.
pub fn admit_multi_kernel_onix_deploy(
    request: &OnixDeployAdmissionRequest,
) -> Result<OnixDeployAdmissionReceipt, MultiKernelFleetError> {
    if !bounded_non_empty_text(&request.task_id) {
        return Err(MultiKernelFleetError::InvalidField { field: "task_id" });
    }
    if request.transitions.is_empty() {
        return Err(MultiKernelFleetError::EmptyTransitions);
    }

    let (x86_64_host_count, aarch64_host_count) = request.manifest.validate()?;
    let fleet_manifest_digest = request.manifest.canonical_digest();

    let cohort_verified_nodes = request
        .cohort_proof
        .verify_against_manifest(&fleet_manifest_digest)?;

    let mut admitted_hosts = Vec::with_capacity(request.transitions.len());
    for transition in &request.transitions {
        let Some(host_manifest) = request
            .manifest
            .hosts
            .iter()
            .find(|entry| entry.host == transition.host)
        else {
            return Err(MultiKernelFleetError::UnknownTransitionHost {
                host: transition.host.clone(),
            });
        };

        request
            .execution_brake
            .enforce(&transition.host, &transition.command_argv)?;

        let expected_effect =
            compute_fleet_transition_effect_digest(host_manifest, transition.transition_kind);
        let Some(approval) = request.approvals.iter().find(|entry| {
            entry.task_id == request.task_id
                && entry.host == host_manifest.host
                && entry.transition_kind == transition.transition_kind
                && entry.target_generation == host_manifest.generation_id
                && entry.policy_revision_blake3 == host_manifest.policy_projection_blake3
                && entry.effect_digest_blake3 == expected_effect
        }) else {
            return Err(MultiKernelFleetError::UnboundHostTransition {
                host: transition.host.clone(),
                transition_kind: transition.transition_kind,
            });
        };

        if request.now_unix_s >= approval.expires_at_exclusive_unix_s {
            return Err(MultiKernelFleetError::ApprovalExpiredAtBoundary {
                host: transition.host.clone(),
                now_unix_s: request.now_unix_s,
                expires_at_exclusive_unix_s: approval.expires_at_exclusive_unix_s,
            });
        }

        admitted_hosts.push(host_manifest.host.clone());
    }
    admitted_hosts.sort();
    admitted_hosts.dedup();

    let mut receipt = OnixDeployAdmissionReceipt {
        schema_version: ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA.to_owned(),
        task_id: request.task_id.clone(),
        fleet_manifest_digest,
        generation_seal_status: GenerationSealStatus::ZeroExclusion,
        generation_seal_marker: GENERATION_SEAL_ZERO_EXCLUSION_MARKER.to_owned(),
        x86_64_host_count,
        aarch64_host_count,
        cohort_verified_nodes,
        admitted_hosts,
        receipt_digest: String::new(),
    };
    receipt.receipt_digest = compute_admission_receipt_digest(&receipt);
    Ok(receipt)
}

/// Verify a sealed [`OnixDeployAdmissionReceipt`] fail-closed.
pub fn verify_onix_deploy_admission_receipt(
    receipt: &OnixDeployAdmissionReceipt,
) -> Result<(), MultiKernelFleetError> {
    if receipt.schema_version != ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA {
        return Err(MultiKernelFleetError::InvalidSchema {
            expected: ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA,
            actual: receipt.schema_version.clone(),
        });
    }
    validate_digest(
        "receipt.fleet_manifest_digest",
        &receipt.fleet_manifest_digest,
    )?;
    validate_digest("receipt.receipt_digest", &receipt.receipt_digest)?;
    if receipt.generation_seal_status != GenerationSealStatus::ZeroExclusion
        || receipt.generation_seal_marker != GENERATION_SEAL_ZERO_EXCLUSION_MARKER
    {
        return Err(MultiKernelFleetError::GenerationSealFailed {
            host: "fleet".to_owned(),
            excluded_count: 1,
            marker: GENERATION_SEAL_FAIL_MARKER,
        });
    }
    if receipt.cohort_verified_nodes < MIN_COHORT_NODES {
        return Err(MultiKernelFleetError::InsufficientCohortNodes {
            verified: receipt.cohort_verified_nodes,
            required: MIN_COHORT_NODES,
        });
    }
    let actual = compute_admission_receipt_digest(receipt);
    if receipt.receipt_digest != actual {
        return Err(MultiKernelFleetError::ReceiptDigestMismatch {
            expected: receipt.receipt_digest.clone(),
            actual,
        });
    }
    Ok(())
}

/// Compute the canonical lowercase 64-hex `BLAKE3` digest of an [`OnixDeployAdmissionReceipt`].
#[must_use]
pub fn compute_admission_receipt_digest(receipt: &OnixDeployAdmissionReceipt) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(DEPLOY_ADMISSION_RECEIPT_DOMAIN);
    hash_str(&mut hasher, &receipt.schema_version);
    hash_str(&mut hasher, &receipt.task_id);
    hash_str(&mut hasher, &receipt.fleet_manifest_digest);
    hash_str(&mut hasher, receipt.generation_seal_status.as_marker());
    hash_str(&mut hasher, &receipt.generation_seal_marker);
    hash_u64(
        &mut hasher,
        u64::try_from(receipt.x86_64_host_count).unwrap_or(u64::MAX),
    );
    hash_u64(
        &mut hasher,
        u64::try_from(receipt.aarch64_host_count).unwrap_or(u64::MAX),
    );
    hash_u64(
        &mut hasher,
        u64::try_from(receipt.cohort_verified_nodes).unwrap_or(u64::MAX),
    );
    hash_u64(
        &mut hasher,
        u64::try_from(receipt.admitted_hosts.len()).unwrap_or(u64::MAX),
    );
    for host in &receipt.admitted_hosts {
        hash_str(&mut hasher, host);
    }
    hasher.finalize().to_hex().to_string()
}

/// Return `true` iff `value` is a canonical 64-character lowercase hexadecimal `BLAKE3` digest.
pub use kiln_types::is_valid_lowercase_blake3_hex as is_canonical_blake3_hex;

fn validate_digest(field: &'static str, value: &str) -> Result<(), MultiKernelFleetError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(MultiKernelFleetError::InvalidDigest { field })
    }
}

fn bounded_non_empty_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_FIELD_BYTES && !value.chars().any(char::is_control)
}

fn hash_u64(hasher: &mut blake3::Hasher, value: u64) {
    hasher.update(&value.to_le_bytes());
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    hash_u64(hasher, u64::try_from(value.len()).unwrap_or(u64::MAX));
    hasher.update(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_of(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn host_entry(host: &str, arch: FleetTargetArch, generation_id: u64) -> MultiArchHostManifest {
        let tree_root = hash_of(&format!("{host}-gen-{generation_id}-tree"));
        MultiArchHostManifest {
            host: host.to_owned(),
            arch,
            generation_id,
            firewall_backend: arch.expected_firewall(),
            tree_root_blake3: tree_root.clone(),
            composefs_erofs_blake3: hash_of(&format!("{host}-erofs")),
            policy_projection_blake3: hash_of(&format!("{host}-policy-proj")),
            excluded_paths: Vec::new(),
            mantle_fleet: MantleFleetModuleInvariant {
                store_path: format!("/mantle/store/{host}-mantle-fleet-v1"),
                rustc_wrapper_blake3: hash_of("mantle-rustc-wrapper"),
                fleet_module_blake3: hash_of("mantle-fleet-module"),
                binary_cache_uri: "https://cache.mantle.internal".to_owned(),
            },
            mneme_agent_client: MnemeAgentClientInvariant {
                module_id: "dots-onixos.mneme-agent-client".to_owned(),
                client_module_blake3: hash_of("dots-onixos-mneme-client"),
                host_derivation_blake3: tree_root,
                endpoint_uri: "unix:///run/mneme/agent.sock".to_owned(),
                declared_capabilities: ["mneme/read-vault", "mneme/write-observation"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            },
        }
    }

    fn sample_request() -> OnixDeployAdmissionRequest {
        let hosts = vec![
            host_entry("aspen1", FleetTargetArch::X86_64Linux, 12),
            host_entry("britton-mac-pro", FleetTargetArch::Aarch64Linux, 12),
            host_entry("edge-bsd-01", FleetTargetArch::Aarch64Bsd, 12),
        ];
        let manifest = MultiArchFleetManifest {
            schema_version: MULTI_KERNEL_FLEET_MANIFEST_SCHEMA.to_owned(),
            fleet_revision_blake3: hash_of("onix-core-wave12-main"),
            lowering_receipts: MultiKernelLoweringReceipts {
                service_ir_blake3: hash_of("service-ir-wave12"),
                boot_generation_ir_blake3: hash_of("boot-generation-ir-wave12"),
                nftables_lowering_blake3: Some(hash_of("nftables-lowering-wave12")),
                pf_lowering_blake3: Some(hash_of("pf-lowering-wave12")),
            },
            hosts: hosts.clone(),
        };
        let manifest_digest = manifest.canonical_digest();

        let transitions = vec![
            FleetTransitionCommand {
                host: "aspen1".to_owned(),
                transition_kind: FleetTransitionKind::Activate,
                command_argv: vec!["onix-deploy".to_owned(), "aspen1".to_owned()],
            },
            FleetTransitionCommand {
                host: "britton-mac-pro".to_owned(),
                transition_kind: FleetTransitionKind::Rollback,
                command_argv: vec![
                    "onix-deploy".to_owned(),
                    "--rollback".to_owned(),
                    "britton-mac-pro".to_owned(),
                ],
            },
            FleetTransitionCommand {
                host: "edge-bsd-01".to_owned(),
                transition_kind: FleetTransitionKind::Activate,
                command_argv: vec!["onix-deploy".to_owned(), "edge-bsd-01".to_owned()],
            },
        ];

        let approvals = hosts
            .iter()
            .zip(transitions.iter())
            .map(|(host, tr)| FleetBoundApproval {
                task_id: "wave12-fleet-rollout".to_owned(),
                host: host.host.clone(),
                transition_kind: tr.transition_kind,
                target_generation: host.generation_id,
                policy_revision_blake3: host.policy_projection_blake3.clone(),
                effect_digest_blake3: compute_fleet_transition_effect_digest(
                    host,
                    tr.transition_kind,
                ),
                expires_at_exclusive_unix_s: 1_790_000_600,
            })
            .collect();

        let cohort_proof = CohortBeforeMetalProof {
            wave_id: WAVE10_COHORT_WAVE_ID.to_owned(),
            cohort_manifest_blake3: hash_of("wave10-cohort-manifest"),
            nodes: vec![
                CohortBootNodeReceipt {
                    node_id: "cohort-x86-1".to_owned(),
                    arch: FleetTargetArch::X86_64Linux,
                    fleet_manifest_digest: manifest_digest.clone(),
                    determinism_digest_blake3: hash_of("cohort-boot-1"),
                    boot_passed: true,
                },
                CohortBootNodeReceipt {
                    node_id: "cohort-arm-2".to_owned(),
                    arch: FleetTargetArch::Aarch64Linux,
                    fleet_manifest_digest: manifest_digest.clone(),
                    determinism_digest_blake3: hash_of("cohort-boot-2"),
                    boot_passed: true,
                },
                CohortBootNodeReceipt {
                    node_id: "cohort-bsd-3".to_owned(),
                    arch: FleetTargetArch::Aarch64Bsd,
                    fleet_manifest_digest: manifest_digest,
                    determinism_digest_blake3: hash_of("cohort-boot-3"),
                    boot_passed: true,
                },
            ],
        };

        OnixDeployAdmissionRequest {
            task_id: "wave12-fleet-rollout".to_owned(),
            now_unix_s: 1_790_000_000,
            manifest,
            transitions,
            approvals,
            execution_brake: FleetExecutionBrake {
                tripped: false,
                trip_reason: None,
                blocked_argv_prefixes: vec!["switch-to-configuration".to_owned()],
                allowed_hosts: ["aspen1", "britton-mac-pro", "edge-bsd-01"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                max_concurrent_deploys: 3,
                active_deploys: 0,
            },
            cohort_proof,
        }
    }

    #[test]
    fn admits_multi_arch_multi_kernel_fleet_with_verified_receipt()
    -> Result<(), Box<dyn std::error::Error>> {
        let request = sample_request();
        let receipt = admit_multi_kernel_onix_deploy(&request)?;
        assert_eq!(receipt.schema_version, ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA);
        assert_eq!(
            receipt.generation_seal_status,
            GenerationSealStatus::ZeroExclusion
        );
        assert_eq!(
            receipt.generation_seal_marker,
            GENERATION_SEAL_ZERO_EXCLUSION_MARKER
        );
        assert_eq!(receipt.x86_64_host_count, 1);
        assert_eq!(receipt.aarch64_host_count, 2);
        assert_eq!(receipt.cohort_verified_nodes, 3);
        assert_eq!(
            receipt.admitted_hosts,
            vec!["aspen1", "britton-mac-pro", "edge-bsd-01"]
        );
        verify_onix_deploy_admission_receipt(&receipt)?;
        Ok(())
    }

    #[test]
    fn fails_closed_on_exclusions_tripped_brake_missing_aarch64_or_pf_and_cohort() {
        let base = sample_request();

        // 1. Excluded file -> GENERATION_SEAL=FAIL
        let mut excluded = base.clone();
        if let Some(host) = excluded.manifest.hosts.first_mut() {
            host.excluded_paths.push("/etc/unsealed".to_owned());
        }
        assert_eq!(
            admit_multi_kernel_onix_deploy(&excluded),
            Err(MultiKernelFleetError::GenerationSealFailed {
                host: "aspen1".to_owned(),
                excluded_count: 1,
                marker: GENERATION_SEAL_FAIL_MARKER,
            })
        );

        // 2. Tripped execution brake
        let mut tripped = base.clone();
        tripped.execution_brake.tripped = true;
        tripped.execution_brake.trip_reason = Some("deploy-freeze".to_owned());
        assert_eq!(
            admit_multi_kernel_onix_deploy(&tripped),
            Err(MultiKernelFleetError::ExecutionBrakeTripped {
                reason: "deploy-freeze".to_owned(),
            })
        );

        // 3. Missing aarch64 host coverage (dropping britton-mac-pro & edge-bsd-01)
        let mut missing_aarch64 = base.clone();
        missing_aarch64
            .manifest
            .hosts
            .retain(|h| h.arch.is_x86_64());
        assert_eq!(
            admit_multi_kernel_onix_deploy(&missing_aarch64),
            Err(MultiKernelFleetError::MissingArchCoverage { arch: "aarch64" })
        );

        // 4. Missing pf lowering receipt
        let mut missing_pf = base.clone();
        missing_pf.manifest.lowering_receipts.pf_lowering_blake3 = None;
        assert_eq!(
            admit_multi_kernel_onix_deploy(&missing_pf),
            Err(MultiKernelFleetError::MissingLoweringReceipt {
                backend: FirewallBackend::Pf,
            })
        );

        // 5. Missing/failed 3-node ChaosControl cohort boot proof
        let mut two_node_cohort = base.clone();
        two_node_cohort.cohort_proof.nodes.pop();
        assert_eq!(
            admit_multi_kernel_onix_deploy(&two_node_cohort),
            Err(MultiKernelFleetError::InsufficientCohortNodes {
                verified: 2,
                required: 3,
            })
        );

        let mut failed_node_cohort = base.clone();
        if let Some(node) = failed_node_cohort.cohort_proof.nodes.first_mut() {
            node.boot_passed = false;
        }
        assert_eq!(
            admit_multi_kernel_onix_deploy(&failed_node_cohort),
            Err(MultiKernelFleetError::CohortBootFailed {
                node_id: "cohort-x86-1".to_owned(),
            })
        );

        // 6. Legacy /nix/store path violates mantle-fleet invariant
        let mut nix_leak = base.clone();
        if let Some(host) = nix_leak.manifest.hosts.first_mut() {
            host.mantle_fleet.store_path = "/nix/store/legacy-fleet".to_owned();
        }
        assert!(matches!(
            admit_multi_kernel_onix_deploy(&nix_leak),
            Err(MultiKernelFleetError::MantleFleetInvariantViolated { .. })
        ));

        // 7. Detached mneme agent-client derivation violates declarative invariant
        let mut detached_mneme = base;
        if let Some(host) = detached_mneme.manifest.hosts.first_mut() {
            host.mneme_agent_client.host_derivation_blake3 = hash_of("wrong-derivation");
        }
        assert!(matches!(
            admit_multi_kernel_onix_deploy(&detached_mneme),
            Err(MultiKernelFleetError::MnemeClientInvariantViolated { .. })
        ));
    }
}
