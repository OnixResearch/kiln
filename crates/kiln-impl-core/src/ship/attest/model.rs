//! Wire contracts and constants for backend-neutral proof evidence.

pub const PROOF_EVIDENCE_SCHEMA: &str = "kiln.proof-evidence.v1";
pub const MAX_PROOF_CLAIMS: usize = 256;
pub const MAX_PROOF_CHECKS: usize = 64;
pub const MAX_PROOF_IDENTITIES: usize = 64;
pub const MAX_PROOF_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PROOF_LABEL_BYTES: usize = 256;
pub const MAX_PROOF_TEXT_BYTES: usize = 4096;
pub const MAX_PROOF_RAW_OUTPUT_BYTES: usize = 1024 * 1024;
pub const LEAN_INVALID_CONTROL_COUNT: usize = 9;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofBackend {
    Lean,
    Mm0,
    Egglog,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofDisposition {
    Passed,
    Failed,
    Skipped,
    NoClaim,
    Approximate,
    Dead,
    TimedOut,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofClaim {
    pub id: alloc::string::String,
    pub theorem: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCheckRequirement {
    pub id: alloc::string::String,
    pub role: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofArtifact {
    pub path: alloc::string::String,
    pub blake3: crate::types::Blake3Hex,
    pub bytes: u64,
}

/// Artifact facts retained by the verifier, not deserializable manifest claims.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedProofArtifact {
    pub path: alloc::string::String,
    pub blake3: crate::types::Blake3Hex,
    pub bytes: u64,
}

/// Raw semantic/process outcome emitted by the frozen proof adapter. It is
/// accepted only when the complete role inventory matches the trusted profile.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCheckResult {
    pub id: alloc::string::String,
    pub role: alloc::string::String,
    pub stdout: alloc::string::String,
    pub stderr: alloc::string::String,
    pub disposition: ProofDisposition,
    pub exit_code: Option<i32>,
    pub stdout_blake3: alloc::string::String,
    pub stderr_blake3: alloc::string::String,
}

/// Bounded, versioned proof evidence. Digests in this document do not establish
/// execution; the implementer must compare it with independently approved
/// policy and actual retained artifact/process observations.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofEvidenceManifest {
    pub schema: alloc::string::String,
    pub backend: ProofBackend,
    pub work_id: alloc::string::String,
    pub work_version: u64,
    pub attempt_id: alloc::string::String,
    pub fence: u64,
    pub repository: alloc::string::String,
    pub candidate: alloc::string::String,
    pub tree: alloc::string::String,
    pub acceptance_digest: crate::types::ContentId,
    pub profile_digest: crate::types::ContentId,
    pub module: alloc::string::String,
    pub toolchain: alloc::string::String,
    pub adapter_invocation_blake3: alloc::string::String,
    pub claims: alloc::vec::Vec<ProofClaim>,
    pub specification_blake3: alloc::string::String,
    pub semantic_dependencies: alloc::vec::Vec<alloc::string::String>,
    pub assumption_policy_blake3: alloc::string::String,
    pub assumptions: alloc::vec::Vec<alloc::string::String>,
    pub proof_artifact: ProofArtifact,
    /// Provider-native identities remain explicit, e.g. Lean's SHA-256 pins.
    pub producer_source_revision: alloc::string::String,
    pub producer_profile_sha256: alloc::string::String,
    pub producer_executable_sha256: alloc::string::String,
    pub checker_source_revision: alloc::string::String,
    pub checker_executable_sha256: alloc::string::String,
    pub build_configuration_blake3: alloc::string::String,
    pub producer_runtime_identity_blake3: alloc::string::String,
    pub replay_runtime_identity_blake3: alloc::string::String,
    pub limit_identity_blake3: alloc::string::String,
    pub tools: alloc::vec::Vec<ProofToolIdentity>,
    pub checks: alloc::vec::Vec<ProofCheckResult>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofToolIdentity {
    pub name: alloc::string::String,
    pub path: alloc::string::String,
    pub source_revision: alloc::string::String,
    /// SHA-256 is preserved for upstream Compiler Lab tool pins.
    pub sha256: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofApprovedInput {
    pub id: alloc::string::String,
    pub path: alloc::string::String,
    pub blake3: crate::types::Blake3Hex,
}

/// Frozen proof policy belongs to the trusted verification profile, never to
/// candidate-authored files. `qualified` is an operator qualification fact.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofVerificationPolicy {
    pub backend: ProofBackend,
    pub qualified: bool,
    pub manifest_artifact: alloc::string::String,
    pub adapter_check_id: alloc::string::String,
    pub adapter_invocation_blake3: alloc::string::String,
    pub module: alloc::string::String,
    pub toolchain: alloc::string::String,
    pub proof_artifact: alloc::string::String,
    pub claims: alloc::vec::Vec<ProofClaim>,
    pub specification_blake3: alloc::string::String,
    pub semantic_dependencies: alloc::vec::Vec<alloc::string::String>,
    pub assumption_policy_blake3: alloc::string::String,
    pub allowed_assumptions: alloc::vec::Vec<alloc::string::String>,
    pub required_checks: alloc::vec::Vec<ProofCheckRequirement>,
    pub approved_inputs: alloc::vec::Vec<ProofApprovedInput>,
    pub producer_source_revision: alloc::string::String,
    pub producer_profile_sha256: alloc::string::String,
    pub producer_executable_sha256: alloc::string::String,
    pub checker_source_revision: alloc::string::String,
    pub checker_executable_sha256: alloc::string::String,
    pub build_configuration_blake3: alloc::string::String,
    pub producer_runtime_identity_blake3: alloc::string::String,
    pub replay_runtime_identity_blake3: alloc::string::String,
    pub limit_identity_blake3: alloc::string::String,
    pub tools: alloc::vec::Vec<ProofToolIdentity>,
}

/// Exact verifier-side context, assembled from admitted Kiln records and actual
/// execution, not copied from the submitted manifest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProofExpectedBinding {
    pub work_id: alloc::string::String,
    pub work_version: u64,
    pub attempt_id: alloc::string::String,
    pub fence: u64,
    pub repository: alloc::string::String,
    pub candidate: alloc::string::String,
    pub tree: alloc::string::String,
    pub acceptance_digest: crate::types::ContentId,
    pub profile_digest: crate::types::ContentId,
    pub artifact: RetainedProofArtifact,
}
