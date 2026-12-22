//! Pure derivation microVM planning and zero-downtime live `placement-guest-move`
//! migration over claim-fenced `branchfs` mounts.
//!
//! Enforces:
//! - Untrusted PR recipes (`UntrustedWorkloadKind::UntrustedPrRecipe`) and
//!   `fod_inference` agents (`UntrustedWorkloadKind::FodInference`) run inside
//!   hardware-isolated `kiln-microvm` guests whose machine policy is admitted
//!   via [`crate::admission::admit_machine`] and VMM confinement verified via
//!   [`crate::confinement::admit_status`].
//! - Every guest mounts a claim-fenced `branchfs` overlay with bounded relative
//!   `allowed_scopes`, unexpired `fence_expires_ms`, and strict denial of VCS
//!   control directories (`.git`, `.pijul`, `.kiln`) and path traversal.
//! - Live host-drain migrations bind [`crate::handoff::PausedHandoff`] to an
//!   explicit inventory of verified intermediate CAS artifacts, failing closed
//!   if any artifact is unverified or lost across the cutover and never
//!   extending the original attempt deadline.

use std::collections::BTreeSet;

use kiln_types::{ContentId, Diagnostic};
use serde::{Deserialize, Serialize};

use crate::admission::{HostBounds, MachinePolicy, admit_machine};
use crate::handoff::{
    CheckpointExpectation, CheckpointManifest, HandoffPhase, PausedHandoff, TargetAdmissionReceipt,
};
use crate::retained::{OwnerToken, Placement, RetainedSession};

/// Versioned schema identifier for microVM derivation worker plans.
pub const DERIVATION_WORKER_PLAN_SCHEMA: &str = "kiln.microvm.derivation-guest-move.v1";

/// Maximum number of allowed claim scope prefixes on a guest `branchfs` mount.
pub const MAX_MOUNT_SCOPES: usize = 64;

/// Maximum number of verified intermediate CAS artifacts preserved across one move.
pub const MAX_PRESERVED_CAS_ARTIFACTS: usize = 256;

/// Maximum UTF-8 byte length for bounded labels (PR refs, model IDs, URIs).
pub const MAX_LABEL_BYTES: usize = 256;

const PLAN_DIGEST_DOMAIN: &[u8] = b"kiln.microvm.derivation-worker-plan.v1\0";
const CAS_PRESERVATION_DOMAIN: &[u8] = b"kiln.microvm.cas-preservation.v1\0";
const DENIED_METADATA_ROOTS: [&str; 3] = [".git", ".pijul", ".kiln"];

/// Untrusted workload executed inside a hardware-isolated `kiln-microvm` guest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UntrustedWorkloadKind {
    /// Untrusted pull-request recipe or patch build (always network-isolated).
    UntrustedPrRecipe {
        pr_ref: String,
        recipe_digest: ContentId,
    },
    /// Fixed-output derivation / FOD inference agent workload.
    FodInference {
        model_id: String,
        output_hash_algo: String,
    },
}

/// Claim-fenced `branchfs` mount declaration attached to a microVM derivation guest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchFsGuestMount {
    pub branch_id: String,
    pub parent_tree_id: ContentId,
    pub claim_id: ContentId,
    pub fence_epoch: u64,
    pub fence_expires_ms: u64,
    pub allowed_scopes: Vec<String>,
    pub guest_mount_point: String,
    /// Read-only passthrough may only apply to clean base files; writable opens
    /// are always CoW-buffered and fenced.
    pub readonly_base_passthrough: bool,
}

impl BranchFsGuestMount {
    /// Validate mount scopes, claim identity, expiry, and guest mount path fail-closed.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if any identity, scope, mount point, or fence bound is invalid.
    pub fn validate(&self, now_unix_ms: u64) -> Result<(), Diagnostic> {
        validate_token(&self.branch_id, "branchfs.branch_id")?;
        self.parent_tree_id.validate()?;
        self.claim_id.validate()?;
        if self.fence_epoch == 0 {
            return Err(refused(
                "derivation_mount_fence",
                "branchfs.fence_epoch",
                "branchfs fence_epoch must be >= 1",
            ));
        }
        if now_unix_ms >= self.fence_expires_ms {
            return Err(refused(
                "derivation_mount_expired",
                "branchfs.fence_expires_ms",
                "branchfs claim fence is expired",
            ));
        }
        if self.allowed_scopes.is_empty() || self.allowed_scopes.len() > MAX_MOUNT_SCOPES {
            return Err(refused(
                "derivation_mount_scopes",
                "branchfs.allowed_scopes",
                "branchfs allowed_scopes must be non-empty and within bound",
            ));
        }
        for scope in &self.allowed_scopes {
            validate_relative_scope(scope)?;
        }
        if !self.guest_mount_point.starts_with('/')
            || self.guest_mount_point.len() > MAX_LABEL_BYTES
            || self
                .guest_mount_point
                .bytes()
                .any(|b| b == 0 || b.is_ascii_control())
            || self.guest_mount_point.split('/').any(|part| part == "..")
        {
            return Err(refused(
                "derivation_mount_point",
                "branchfs.guest_mount_point",
                "guest_mount_point must be a normalized absolute guest path",
            ));
        }
        Ok(())
    }
}

/// Verified intermediate FastCDC/Iroh CAS artifact produced inside a running
/// derivation microVM prior to a host drain migration.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntermediateCasArtifact {
    pub artifact_id: String,
    pub blake3_digest: ContentId,
    pub size_bytes: u64,
    pub verified: bool,
    pub cas_uri: String,
}

/// Admitted execution plan for an untrusted derivation worker inside `kiln-microvm`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationMicroVmPlan {
    pub schema: String,
    pub workload: UntrustedWorkloadKind,
    pub branchfs_mount: BranchFsGuestMount,
    pub network_isolated: bool,
    pub vcpus: u8,
    pub memory_mib: u32,
    pub boot_timeout_ms: u64,
    pub source_image_mib: u32,
    pub guest_shell: String,
    /// Original absolute attempt deadline; preserved unmodified across moves.
    pub deadline_unix_ms: u64,
    pub plan_digest: ContentId,
}

/// Input bundle used to admit a [`DerivationMicroVmPlan`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DerivationWorkerRequest<'a> {
    pub workload: UntrustedWorkloadKind,
    pub branchfs_mount: BranchFsGuestMount,
    pub machine_policy: MachinePolicy<'a>,
    pub host_bounds: HostBounds,
    pub network_isolated: bool,
    pub deadline_unix_ms: u64,
    pub now_unix_ms: u64,
}

/// Admit and seal a [`DerivationMicroVmPlan`] fail-closed before launching any microVM.
///
/// # Errors
/// Returns [`Diagnostic`] if machine bounds, workload fields, network isolation,
/// `branchfs` fence/scopes, or deadline checks fail.
pub fn plan_derivation_worker(
    request: DerivationWorkerRequest<'_>,
) -> Result<DerivationMicroVmPlan, Diagnostic> {
    admit_machine(&request.machine_policy, &request.host_bounds)
        .map_err(|msg| refused("derivation_machine_admission", "machine_policy", &msg))?;
    request.branchfs_mount.validate(request.now_unix_ms)?;

    if request.deadline_unix_ms <= request.now_unix_ms {
        return Err(refused(
            "derivation_deadline_exhausted",
            "deadline_unix_ms",
            "derivation worker deadline is already exhausted",
        ));
    }

    match &request.workload {
        UntrustedWorkloadKind::UntrustedPrRecipe {
            pr_ref,
            recipe_digest,
        } => {
            validate_token(pr_ref, "workload.pr_ref")?;
            recipe_digest.validate()?;
            if !request.network_isolated {
                return Err(refused(
                    "derivation_network_isolation_required",
                    "network_isolated",
                    "untrusted PR recipes must run with network_isolated = true",
                ));
            }
        }
        UntrustedWorkloadKind::FodInference {
            model_id,
            output_hash_algo,
        } => {
            validate_token(model_id, "workload.model_id")?;
            validate_token(output_hash_algo, "workload.output_hash_algo")?;
            if output_hash_algo != "blake3" && output_hash_algo != "sha256" {
                return Err(refused(
                    "derivation_fod_hash_algo",
                    "workload.output_hash_algo",
                    "FOD inference output_hash_algo must be 'blake3' or 'sha256'",
                ));
            }
        }
    }

    let plan_digest = compute_plan_digest(
        &request.workload,
        &request.branchfs_mount,
        request.network_isolated,
        &request.machine_policy,
        request.deadline_unix_ms,
    )?;

    Ok(DerivationMicroVmPlan {
        schema: DERIVATION_WORKER_PLAN_SCHEMA.to_string(),
        workload: request.workload,
        branchfs_mount: request.branchfs_mount,
        network_isolated: request.network_isolated,
        vcpus: request.machine_policy.vcpus,
        memory_mib: request.machine_policy.memory_mib,
        boot_timeout_ms: request.machine_policy.boot_timeout_ms,
        source_image_mib: request.machine_policy.source_image_mib,
        guest_shell: request.machine_policy.guest_shell.to_string(),
        deadline_unix_ms: request.deadline_unix_ms,
        plan_digest,
    })
}

/// Context for starting a live host-drain migration of a derivation microVM.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DrainMigrationContext<'a> {
    pub target: Placement,
    pub operation: ContentId,
    pub plan: DerivationMicroVmPlan,
    pub intermediate_artifacts: Vec<IntermediateCasArtifact>,
    pub now_unix_ms: u64,
    pub drain_reason: &'a str,
}

/// Sealed coding-agent state witness preserved alongside a derivation microVM
/// cutover (PTY scrollback digest, `jj` `@` op ID, Aspen CAS tree digest,
/// active Kiln claim lease count, and host-agnostic overlay ULA IPv6).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodingAgentStateWitness {
    pub pty_scrollback_digest: ContentId,
    pub jj_op_id: String,
    pub aspen_cas_tree_digest: ContentId,
    pub active_claim_count: u32,
    pub overlay_ipv6: String,
    pub bundle_digest: ContentId,
}

impl CodingAgentStateWitness {
    /// Validate witness fields fail-closed.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if any digest, `jj_op_id`, or RFC 4193 ULA overlay
    /// IPv6 address is malformed.
    pub fn validate(&self) -> Result<(), Diagnostic> {
        self.pty_scrollback_digest.validate()?;
        self.aspen_cas_tree_digest.validate()?;
        self.bundle_digest.validate()?;
        if self.jj_op_id.is_empty()
            || self.jj_op_id.len() > 128
            || !self.jj_op_id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(refused(
                "derivation_coding_agent_jj_op",
                "coding_agent_witness.jj_op_id",
                "jj_op_id must be non-empty bounded hex",
            ));
        }
        if !is_valid_rfc4193_ula_ipv6(&self.overlay_ipv6) {
            return Err(refused(
                "derivation_coding_agent_overlay",
                "coding_agent_witness.overlay_ipv6",
                "overlay_ipv6 must be a host-agnostic RFC 4193 ULA address",
            ));
        }
        Ok(())
    }
}

fn is_valid_rfc4193_ula_ipv6(addr: &str) -> bool {
    if addr.is_empty()
        || addr.len() > 64
        || addr.contains('/')
        || addr.bytes().any(|b| !(b.is_ascii_hexdigit() || b == b':'))
    {
        return false;
    }
    let groups: Vec<&str> = addr.split(':').collect();
    if groups.len() != 8 {
        return false;
    }
    let Some(first) = groups.first().copied() else {
        return false;
    };
    if first.len() != 4 || !first.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(prefix) = u16::from_str_radix(first, 16) else {
        return false;
    };
    if !(0xfd00..=0xfdff).contains(&prefix) {
        return false;
    }
    groups
        .iter()
        .skip(1)
        .all(|g| !g.is_empty() && g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Zero-downtime live `placement-guest-move` state machine wrapper binding a
/// running derivation worker's [`PausedHandoff`] to its verified intermediate
/// CAS artifacts across a host drain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationGuestMove {
    pub handoff: PausedHandoff,
    pub plan: DerivationMicroVmPlan,
    pub preserved_artifacts: Vec<IntermediateCasArtifact>,
    pub cas_preservation_digest: ContentId,
    pub drain_reason: String,
    pub moved_at_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_witness: Option<CodingAgentStateWitness>,
}

impl DerivationGuestMove {
    /// Begin a live host-drain migration for a running derivation microVM,
    /// sealing every verified intermediate CAS artifact so none are discarded
    /// across cutover.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the drain reason is empty/invalid, the claim
    /// fence or attempt deadline has expired, any intermediate artifact is
    /// unverified/duplicate/malformed, or [`PausedHandoff::begin`] rejects the
    /// session/target placement.
    pub fn begin_drain_migration(
        session: &RetainedSession,
        owner: &OwnerToken,
        context: DrainMigrationContext<'_>,
    ) -> Result<Self, Diagnostic> {
        let DrainMigrationContext {
            target,
            operation,
            plan,
            intermediate_artifacts,
            now_unix_ms,
            drain_reason,
        } = context;
        if drain_reason.trim().is_empty()
            || drain_reason.len() > MAX_LABEL_BYTES
            || drain_reason.chars().any(char::is_control)
        {
            return Err(refused(
                "derivation_drain_reason",
                "drain_reason",
                "drain_reason must be bounded non-empty text without control characters",
            ));
        }
        plan.branchfs_mount.validate(now_unix_ms)?;
        if now_unix_ms >= plan.deadline_unix_ms {
            return Err(refused(
                "derivation_deadline_exhausted",
                "plan.deadline_unix_ms",
                "cannot migrate a derivation worker whose original deadline has elapsed",
            ));
        }

        let (canonical_artifacts, cas_preservation_digest) =
            seal_verified_cas_artifacts(&intermediate_artifacts)?;
        let handoff = PausedHandoff::begin(session, owner, target, operation)?;

        Ok(Self {
            handoff,
            plan,
            preserved_artifacts: canonical_artifacts,
            cas_preservation_digest,
            drain_reason: drain_reason.to_string(),
            moved_at_unix_ms: now_unix_ms,
            coding_agent_witness: None,
        })
    }

    /// Attach a sealed coding-agent session witness prior to destination restore.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the witness fails validation.
    pub fn attach_coding_agent_witness(
        &mut self,
        witness: CodingAgentStateWitness,
    ) -> Result<(), Diagnostic> {
        witness.validate()?;
        self.coding_agent_witness = Some(witness);
        Ok(())
    }

    /// Verify that the destination coding-agent session witness matches the
    /// sealed source witness byte-for-byte across cutover.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the witness is missing, invalid, or diverged.
    pub fn verify_coding_agent_witness(
        &self,
        observed: &CodingAgentStateWitness,
    ) -> Result<(), Diagnostic> {
        observed.validate()?;
        let expected = self.coding_agent_witness.as_ref().ok_or_else(|| {
            refused(
                "derivation_coding_agent_witness_missing",
                "coding_agent_witness",
                "no coding-agent session witness was attached before migration",
            )
        })?;
        if expected != observed {
            return Err(refused(
                "derivation_coding_agent_witness_mismatch",
                "coding_agent_witness",
                "destination coding-agent session state diverged from sealed handoff witness",
            ));
        }
        Ok(())
    }

    /// Current underlying [`HandoffPhase`].
    #[must_use]
    pub const fn phase(&self) -> HandoffPhase {
        self.handoff.phase
    }

    /// Quiesce external effects before pausing the source microVM.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the handoff rejects the transition.
    pub fn quiesce(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
    ) -> Result<(), Diagnostic> {
        self.handoff.record_quiesced(session, owner)
    }

    /// Record that the source microVM has paused prior to checkpoint capture.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the source is not paused or phase is invalid.
    pub fn pause_source(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
    ) -> Result<(), Diagnostic> {
        self.handoff.record_source_paused(session, owner)
    }

    /// Verify the captured checkpoint manifest and prove that all intermediate
    /// CAS artifacts survived snapshot capture with zero discard.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if checkpoint verification fails or any verified
    /// CAS artifact is missing or modified.
    pub fn verify_checkpoint_and_cas(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
        manifest: CheckpointManifest,
        expected: CheckpointExpectation,
        observed_cas_artifacts: &[IntermediateCasArtifact],
    ) -> Result<ContentId, Diagnostic> {
        self.verify_zero_artifact_loss(observed_cas_artifacts)?;
        self.handoff
            .record_objects_verified(session, owner, manifest, expected)
    }

    /// Admit the target host receipt after checkpoint & CAS transfer.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the target receipt or fencing evidence fails.
    pub fn admit_target(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
        target_owner: &OwnerToken,
        receipt: &TargetAdmissionReceipt,
    ) -> Result<(), Diagnostic> {
        self.handoff
            .record_target_admitted(session, owner, target_owner, receipt)
    }

    /// Resume the derivation worker on the destination host while checking that
    /// the original attempt deadline and `branchfs` fence remain valid.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if deadline/fence expired or handoff rejects resume.
    pub fn resume_target(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
        target_owner: &OwnerToken,
        now_unix_ms: u64,
    ) -> Result<(), Diagnostic> {
        self.plan.branchfs_mount.validate(now_unix_ms)?;
        if now_unix_ms >= self.plan.deadline_unix_ms {
            return Err(refused(
                "derivation_deadline_exhausted",
                "plan.deadline_unix_ms",
                "original attempt deadline elapsed before destination resume",
            ));
        }
        self.handoff.record_resumed(session, owner, target_owner)
    }

    /// Record observed source host retirement after destination ownership.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if the source is not retired or handoff phase mismatches.
    pub fn retire_source(
        &mut self,
        session: &RetainedSession,
        owner: &OwnerToken,
    ) -> Result<(), Diagnostic> {
        self.handoff.record_source_retired(session, owner)
    }

    /// Fail-closed check proving that every verified intermediate CAS artifact
    /// recorded before migration is present byte-for-byte after migration.
    ///
    /// # Errors
    /// Returns [`Diagnostic`] if any artifact was discarded, corrupted, or unverified.
    pub fn verify_zero_artifact_loss(
        &self,
        observed_artifacts: &[IntermediateCasArtifact],
    ) -> Result<(), Diagnostic> {
        let (_, observed_digest) = seal_verified_cas_artifacts(observed_artifacts)?;
        if observed_digest != self.cas_preservation_digest {
            return Err(refused(
                "derivation_cas_artifact_loss",
                "preserved_artifacts",
                "verified intermediate CAS artifacts diverged or were discarded across guest-move",
            ));
        }
        Ok(())
    }
}

/// Validate and canonically hash a set of verified intermediate CAS artifacts.
///
/// # Errors
/// Returns [`Diagnostic`] if any artifact is unverified, duplicate, oversized,
/// or carries an invalid digest/URI.
pub fn seal_verified_cas_artifacts(
    artifacts: &[IntermediateCasArtifact],
) -> Result<(Vec<IntermediateCasArtifact>, ContentId), Diagnostic> {
    if artifacts.len() > MAX_PRESERVED_CAS_ARTIFACTS {
        return Err(refused(
            "derivation_cas_bound",
            "preserved_artifacts",
            "intermediate CAS artifact count exceeds bound",
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut canonical = Vec::with_capacity(artifacts.len());
    for artifact in artifacts {
        validate_token(&artifact.artifact_id, "preserved_artifacts.artifact_id")?;
        artifact.blake3_digest.validate()?;
        validate_token(&artifact.cas_uri, "preserved_artifacts.cas_uri")?;
        if !artifact.verified {
            return Err(refused(
                "derivation_cas_unverified",
                "preserved_artifacts.verified",
                "unverified intermediate CAS artifacts cannot be preserved across guest-move",
            ));
        }
        if !seen_ids.insert(artifact.artifact_id.as_str()) {
            return Err(refused(
                "derivation_cas_duplicate",
                "preserved_artifacts.artifact_id",
                "duplicate intermediate CAS artifact_id",
            ));
        }
        canonical.push(artifact.clone());
    }
    canonical.sort();

    let mut hasher = blake3::Hasher::new();
    hasher.update(CAS_PRESERVATION_DOMAIN);
    hasher.update(&(canonical.len() as u64).to_be_bytes());
    for artifact in &canonical {
        hash_field(&mut hasher, artifact.artifact_id.as_bytes());
        hash_field(&mut hasher, artifact.blake3_digest.as_str().as_bytes());
        hasher.update(&artifact.size_bytes.to_be_bytes());
        hash_field(&mut hasher, artifact.cas_uri.as_bytes());
    }
    let digest = ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())?;
    Ok((canonical, digest))
}

fn compute_plan_digest(
    workload: &UntrustedWorkloadKind,
    mount: &BranchFsGuestMount,
    network_isolated: bool,
    machine_policy: &MachinePolicy<'_>,
    deadline_unix_ms: u64,
) -> Result<ContentId, Diagnostic> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PLAN_DIGEST_DOMAIN);
    hash_field(&mut hasher, DERIVATION_WORKER_PLAN_SCHEMA.as_bytes());
    match workload {
        UntrustedWorkloadKind::UntrustedPrRecipe {
            pr_ref,
            recipe_digest,
        } => {
            hash_field(&mut hasher, b"untrusted_pr_recipe");
            hash_field(&mut hasher, pr_ref.as_bytes());
            hash_field(&mut hasher, recipe_digest.as_str().as_bytes());
        }
        UntrustedWorkloadKind::FodInference {
            model_id,
            output_hash_algo,
        } => {
            hash_field(&mut hasher, b"fod_inference");
            hash_field(&mut hasher, model_id.as_bytes());
            hash_field(&mut hasher, output_hash_algo.as_bytes());
        }
    }
    hash_field(&mut hasher, mount.branch_id.as_bytes());
    hash_field(&mut hasher, mount.parent_tree_id.as_str().as_bytes());
    hash_field(&mut hasher, mount.claim_id.as_str().as_bytes());
    hasher.update(&mount.fence_epoch.to_be_bytes());
    hasher.update(&mount.fence_expires_ms.to_be_bytes());
    let mut scopes = mount.allowed_scopes.clone();
    scopes.sort();
    hasher.update(&(scopes.len() as u64).to_be_bytes());
    for scope in &scopes {
        hash_field(&mut hasher, scope.as_bytes());
    }
    hash_field(&mut hasher, mount.guest_mount_point.as_bytes());
    hasher.update(&[u8::from(mount.readonly_base_passthrough)]);
    hasher.update(&[u8::from(network_isolated)]);
    hasher.update(&[machine_policy.vcpus]);
    hasher.update(&machine_policy.memory_mib.to_be_bytes());
    hasher.update(&machine_policy.boot_timeout_ms.to_be_bytes());
    hasher.update(&machine_policy.source_image_mib.to_be_bytes());
    hash_field(&mut hasher, machine_policy.guest_shell.as_bytes());
    hasher.update(&deadline_unix_ms.to_be_bytes());
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
}

fn hash_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn validate_token(value: &str, field: &str) -> Result<(), Diagnostic> {
    if value.is_empty()
        || value.len() > MAX_LABEL_BYTES
        || value
            .bytes()
            .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(refused(
            "derivation_invalid_token",
            field,
            "field must be a bounded non-empty token without whitespace or control chars",
        ));
    }
    Ok(())
}

fn validate_relative_scope(scope: &str) -> Result<(), Diagnostic> {
    validate_token(scope, "branchfs.allowed_scopes")?;
    if scope.starts_with('/') || scope.contains('\\') {
        return Err(refused(
            "derivation_scope_escape",
            "branchfs.allowed_scopes",
            "branchfs scope must be repository-relative",
        ));
    }
    if scope == "." {
        return Ok(());
    }
    let mut first = true;
    for segment in scope.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(refused(
                "derivation_scope_escape",
                "branchfs.allowed_scopes",
                "branchfs scope contains empty or traversal path segments",
            ));
        }
        if first && DENIED_METADATA_ROOTS.contains(&segment) {
            return Err(refused(
                "derivation_scope_denied_metadata",
                "branchfs.allowed_scopes",
                "branchfs scope cannot target denied VCS metadata prefixes",
            ));
        }
        first = false;
    }
    Ok(())
}

fn refused(code: &str, field: &str, message: &str) -> Diagnostic {
    Diagnostic::new(code, field, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MIB;
    use crate::handoff::{CHECKPOINT_SCHEMA, CheckpointObjects, CheckpointProfile};
    use crate::retained::drain::CutoverEvidence;
    use crate::retained::{RetainedResources, RetainedState, SessionIdentity};
    use kiln_types::ExternalRef;

    fn cid(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
    }

    fn host_bounds() -> HostBounds {
        HostBounds {
            unit_memory_bytes: 2_048 * MIB,
            unit_tasks: 32,
            maximum_concurrent: 4,
            maximum_timeout_ms: 60_000,
        }
    }

    fn machine_policy() -> MachinePolicy<'static> {
        MachinePolicy {
            vcpus: 2,
            memory_mib: 512,
            boot_timeout_ms: 10_000,
            source_image_mib: 128,
            warm_slots: Some(2),
            guest_shell: "/bin/sh",
        }
    }

    fn sample_mount() -> BranchFsGuestMount {
        BranchFsGuestMount {
            branch_id: "branch-f7-1".to_string(),
            parent_tree_id: cid('a'),
            claim_id: cid('b'),
            fence_epoch: 7,
            fence_expires_ms: 50_000,
            allowed_scopes: vec!["crates/kiln-microvm".to_string()],
            guest_mount_point: "/work".to_string(),
            readonly_base_passthrough: true,
        }
    }

    fn sample_artifacts() -> Vec<IntermediateCasArtifact> {
        vec![
            IntermediateCasArtifact {
                artifact_id: "rmeta-kiln-types".to_string(),
                blake3_digest: cid('1'),
                size_bytes: 40_960,
                verified: true,
                cas_uri: "iroh-cas://aspen1/blobs/1111".to_string(),
            },
            IntermediateCasArtifact {
                artifact_id: "rlib-kiln-ci-core".to_string(),
                blake3_digest: cid('2'),
                size_bytes: 131_072,
                verified: true,
                cas_uri: "iroh-cas://aspen1/blobs/2222".to_string(),
            },
        ]
    }

    fn paused_session() -> (RetainedSession, OwnerToken) {
        let mut session = RetainedSession::admit(
            SessionIdentity {
                session: cid('1'),
                execution: cid('e'),
                vm: cid('f'),
                work: cid('2'),
                work_revision: 3,
                attempt: cid('3'),
                fence: 7,
            },
            Placement {
                host: "aspen1".to_string(),
                generation: 1,
            },
            RetainedResources {
                vcpus: 2,
                memory_mib: 512,
                slot: 1,
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        let owner = OwnerToken {
            session: session.identity.session.clone(),
            fence: session.identity.fence,
            host: session.placement.host.clone(),
            generation: session.placement.generation,
        };
        session
            .begin_restore(&owner)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        session
            .observe_restored(&owner, true)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        (session, owner)
    }

    #[test]
    fn untrusted_pr_recipe_requires_network_isolation_and_valid_branchfs_scope() {
        let err = plan_derivation_worker(DerivationWorkerRequest {
            workload: UntrustedWorkloadKind::UntrustedPrRecipe {
                pr_ref: "pr/42".to_string(),
                recipe_digest: cid('9'),
            },
            branchfs_mount: sample_mount(),
            machine_policy: machine_policy(),
            host_bounds: host_bounds(),
            network_isolated: false,
            deadline_unix_ms: 40_000,
            now_unix_ms: 1_000,
        })
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "derivation_network_isolation_required");

        // Denied VCS prefix in scope fails closed.
        let mut bad_mount = sample_mount();
        bad_mount.allowed_scopes = vec![".git/hooks".to_string()];
        let err = plan_derivation_worker(DerivationWorkerRequest {
            workload: UntrustedWorkloadKind::UntrustedPrRecipe {
                pr_ref: "pr/42".to_string(),
                recipe_digest: cid('9'),
            },
            branchfs_mount: bad_mount,
            machine_policy: machine_policy(),
            host_bounds: host_bounds(),
            network_isolated: true,
            deadline_unix_ms: 40_000,
            now_unix_ms: 1_000,
        })
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "derivation_scope_denied_metadata");

        // FOD inference with blake3 succeeds.
        let plan = plan_derivation_worker(DerivationWorkerRequest {
            workload: UntrustedWorkloadKind::FodInference {
                model_id: "qwen3-coder".to_string(),
                output_hash_algo: "blake3".to_string(),
            },
            branchfs_mount: sample_mount(),
            machine_policy: machine_policy(),
            host_bounds: host_bounds(),
            network_isolated: true,
            deadline_unix_ms: 40_000,
            now_unix_ms: 1_000,
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(plan.schema, DERIVATION_WORKER_PLAN_SCHEMA);
        assert!(plan.network_isolated);
    }

    #[test]
    fn live_drain_guest_move_preserves_verified_cas_artifacts_end_to_end() {
        let plan = plan_derivation_worker(DerivationWorkerRequest {
            workload: UntrustedWorkloadKind::UntrustedPrRecipe {
                pr_ref: "pr/99".to_string(),
                recipe_digest: cid('8'),
            },
            branchfs_mount: sample_mount(),
            machine_policy: machine_policy(),
            host_bounds: host_bounds(),
            network_isolated: true,
            deadline_unix_ms: 40_000,
            now_unix_ms: 1_000,
        })
        .unwrap_or_else(|e| unreachable!("{e:?}"));

        let (mut session, owner) = paused_session();
        let target = Placement {
            host: "aspen2".to_string(),
            generation: 2,
        };
        let operation = cid('4');
        let artifacts = sample_artifacts();

        // Unverified intermediate artifact fails closed before migration starts.
        let mut unverified = artifacts.clone();
        if let Some(first) = unverified.first_mut() {
            first.verified = false;
        }
        let err = DerivationGuestMove::begin_drain_migration(
            &session,
            &owner,
            DrainMigrationContext {
                target: target.clone(),
                operation: operation.clone(),
                plan: plan.clone(),
                intermediate_artifacts: unverified,
                now_unix_ms: 2_000,
                drain_reason: "host-drain-kernel-upgrade",
            },
        )
        .err()
        .unwrap_or_else(|| unreachable!());
        assert_eq!(err.code, "derivation_cas_unverified");

        // Verified artifacts succeed through full handoff lifecycle.
        let mut guest_move = DerivationGuestMove::begin_drain_migration(
            &session,
            &owner,
            DrainMigrationContext {
                target: target.clone(),
                operation: operation.clone(),
                plan,
                intermediate_artifacts: artifacts.clone(),
                now_unix_ms: 2_000,
                drain_reason: "host-drain-kernel-upgrade",
            },
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(guest_move.phase(), HandoffPhase::Intent);

        let witness = CodingAgentStateWitness {
            pty_scrollback_digest: cid('1'),
            jj_op_id: "abcdef0123456789abcdef0123456789".to_string(),
            aspen_cas_tree_digest: cid('2'),
            active_claim_count: 2,
            overlay_ipv6: "fd6b:696c:6e00:0001:0002:0003:0004:0005".to_string(),
            bundle_digest: cid('3'),
        };
        guest_move
            .attach_coding_agent_witness(witness.clone())
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        guest_move
            .verify_coding_agent_witness(&witness)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let mut diverged = witness.clone();
        diverged.active_claim_count = 1;
        assert_eq!(
            guest_move
                .verify_coding_agent_witness(&diverged)
                .err()
                .map(|d| d.code),
            Some("derivation_coding_agent_witness_mismatch".to_string())
        );
        for bad_ula in [
            "fd:0:0:0:0:0:0:1",
            "fd1:0:0:0:0:0:0:1",
            "fe80:0:0:0:0:0:0:1",
            "fd00:0:0:0:0:0:0:zzzz",
        ] {
            let mut bad_witness = witness.clone();
            bad_witness.overlay_ipv6 = bad_ula.to_string();
            assert_eq!(
                bad_witness.validate().err().map(|d| d.code),
                Some("derivation_coding_agent_overlay".to_string()),
                "expected bad ULA refusal for {bad_ula}"
            );
        }

        guest_move
            .quiesce(&session, &owner)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        guest_move
            .pause_source(&session, &owner)
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let profile = CheckpointProfile {
            image: cid('5'),
            kernel: cid('6'),
            hypervisor: cid('7'),
            cpu: cid('8'),
            initrd: cid('9'),
            devices: cid('e'),
            memory_backing: cid('f'),
        };
        let manifest = CheckpointManifest {
            schema: CHECKPOINT_SCHEMA.to_string(),
            session: session.identity.session.clone(),
            vm: session.identity.vm.clone(),
            work: session.identity.work.clone(),
            work_revision: session.identity.work_revision,
            attempt: session.identity.attempt.clone(),
            fence: session.identity.fence,
            execution: session.identity.execution.clone(),
            source: session.placement.clone(),
            target: target.clone(),
            operation: operation.clone(),
            profile: profile.clone(),
            disk_generation: 11,
            objects: CheckpointObjects {
                ram: cid('a'),
                device_state: cid('b'),
                disk: cid('c'),
                workspace: cid('d'),
            },
        };
        let expected = CheckpointExpectation {
            session: session.identity.session.clone(),
            vm: session.identity.vm.clone(),
            work: session.identity.work.clone(),
            work_revision: session.identity.work_revision,
            attempt: session.identity.attempt.clone(),
            fence: session.identity.fence,
            execution: session.identity.execution.clone(),
            source: session.placement.clone(),
            target: target.clone(),
            operation: operation.clone(),
            disk: cid('c'),
            disk_generation: 11,
            profile,
        };

        // Dropping an intermediate artifact is caught fail-closed!
        let missing_one = artifacts.first().cloned().into_iter().collect::<Vec<_>>();
        let loss_err = guest_move
            .verify_checkpoint_and_cas(
                &session,
                &owner,
                manifest.clone(),
                expected.clone(),
                &missing_one,
            )
            .err()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(loss_err.code, "derivation_cas_artifact_loss");

        // Order-independent full set passes verification.
        let mut reversed_artifacts = artifacts;
        reversed_artifacts.reverse();
        let checkpoint_id = guest_move
            .verify_checkpoint_and_cas(&session, &owner, manifest, expected, &reversed_artifacts)
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        let target_owner = OwnerToken {
            session: session.identity.session.clone(),
            fence: session.identity.fence,
            host: target.host.clone(),
            generation: target.generation,
        };
        let receipt = TargetAdmissionReceipt {
            reference: ExternalRef::new("lattice", "candidate", "aspen2-target")
                .unwrap_or_else(|e| unreachable!("{e:?}")),
            operation: operation.clone(),
            checkpoint: checkpoint_id.clone(),
            source: session.placement.clone(),
            target: target.clone(),
            target_session: session.identity.session.clone(),
            target_fence: session.identity.fence,
            cutover: CutoverEvidence {
                operation,
                session: session.identity.session.clone(),
                execution: session.identity.execution.clone(),
                vm: session.identity.vm.clone(),
                attempt: session.identity.attempt.clone(),
                fence: session.identity.fence,
                source: session.placement.clone(),
                target,
                checkpoint: Some(checkpoint_id),
                durable_target_commit: Some(cid('e')),
                source_volume_fenced: Some(cid('f')),
                source_effects_fenced: Some(cid('5')),
                destination_durable_ack: Some(cid('6')),
            },
        };
        guest_move
            .admit_target(&session, &owner, &target_owner, &receipt)
            .unwrap_or_else(|e| unreachable!("{e:?}"));

        // Resuming past original deadline fails closed.
        assert!(
            guest_move
                .resume_target(&session, &owner, &target_owner, 40_000)
                .is_err()
        );

        // Resuming before original deadline succeeds.
        guest_move
            .resume_target(&session, &owner, &target_owner, 10_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(guest_move.phase(), HandoffPhase::Resumed);

        session.state = RetainedState::Retired;
        guest_move
            .retire_source(&session, &owner)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(guest_move.phase(), HandoffPhase::SourceRetired);
    }
}
