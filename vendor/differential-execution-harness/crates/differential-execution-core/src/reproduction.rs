//! Identity-bound replay artifacts and profile-drift admission.

// r[impl onix.differential_harness.replay_artifact]
// r[impl onix.differential_harness.chaoscontrol_adapter]
const REPLAY_IDENTITY_DOMAIN: &[u8] = b"differential-execution.replay.v1";
const ENTROPY_IDENTITY_DOMAIN: &[u8] = b"differential-execution.entropy.v1";
const COMPARISON_IDENTITY_DOMAIN: &[u8] = b"differential-execution.comparison.v1";
const AGREEMENT_TAG: &[u8] = b"agreement";
const DIVERGENCE_TAG: &[u8] = b"divergence";
const NO_MISMATCH_TAG: &[u8] = b"none";

/// Every identity required to replay one comparison.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ReplayContext {
    /// Case identity.
    pub case: crate::digest::Identity,
    /// Adapter contract identity.
    pub adapter_contract: crate::digest::Identity,
    /// Backend cohort identity.
    pub backend_cohort: crate::digest::Identity,
    /// Runtime cohort identity.
    pub runtime_cohort: crate::digest::Identity,
    /// Resource profile identity.
    pub resources: crate::digest::Identity,
    /// Normalization profile identity.
    pub normalization: crate::digest::Identity,
    /// Left backend implementation identity.
    pub left_backend: crate::digest::Identity,
    /// Right backend implementation identity.
    pub right_backend: crate::digest::Identity,
}

/// Entropy binding for replay.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum EntropyBinding {
    /// The case requires no entropy.
    NoneRequired,
    /// Every entropy input is explicitly identified.
    Declared(alloc::vec::Vec<crate::digest::Identity>),
    /// The artifact reports undeclared entropy dependence.
    Undeclared,
}

/// One saved identity-bound comparison artifact.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct ReplayArtifact {
    /// Required current identities.
    pub context: ReplayContext,
    /// Entropy declaration.
    pub entropy: EntropyBinding,
    /// Left observation identity.
    pub left_observation: crate::digest::Identity,
    /// Right observation identity.
    pub right_observation: crate::digest::Identity,
    /// Comparison identity.
    pub comparison: crate::digest::Identity,
    /// Artifact identity.
    pub identity: crate::digest::Identity,
}

/// Exact optional ChaosControl campaign binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChaosControlBinding {
    /// Guest artifact identity.
    pub guest_artifact: crate::digest::Identity,
    /// Explicit seed identity.
    pub seed: crate::digest::Identity,
    /// Fault schedule identity.
    pub schedule: crate::digest::Identity,
    /// Snapshot identity.
    pub snapshot: crate::digest::Identity,
    /// Differential case identity.
    pub case: crate::digest::Identity,
}

impl ChaosControlBinding {
    /// Derives the exact campaign-binding identity.
    pub fn identity(self) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
        crate::digest::Identity::derive(
            b"differential-execution.chaoscontrol-binding.v1",
            &[
                self.guest_artifact.as_bytes(),
                self.seed.as_bytes(),
                self.schedule.as_bytes(),
                self.snapshot.as_bytes(),
                self.case.as_bytes(),
            ],
        )
    }
}

/// Replay validation failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayError {
    /// One execution identity changed.
    ProfileDrift,
    /// The artifact depends on undeclared entropy.
    UndeclaredEntropy,
    /// One observation identity cannot be derived.
    ObservationIdentity(crate::digest::IdentityError),
    /// Replay framing failed.
    Identity(crate::digest::IdentityError),
    /// The stored artifact identity is invalid.
    ArtifactIdentity,
}

struct ReplayMaterial<'entropy> {
    context: ReplayContext,
    entropy: &'entropy EntropyBinding,
    left_observation: crate::digest::Identity,
    right_observation: crate::digest::Identity,
    comparison: crate::digest::Identity,
}

/// Builds a replay artifact from observed comparison facts.
pub fn build_replay_artifact(
    context: ReplayContext,
    entropy: EntropyBinding,
    left: &crate::record::AdmittedObservation,
    right: &crate::record::AdmittedObservation,
    comparison: crate::diff::ComparisonReport,
) -> Result<ReplayArtifact, ReplayError> {
    if entropy == EntropyBinding::Undeclared {
        return Err(ReplayError::UndeclaredEntropy);
    }
    debug_assert_eq!(left.observation().case, context.case);
    debug_assert_eq!(right.observation().case, context.case);
    let left_observation = left.identity().map_err(ReplayError::ObservationIdentity)?;
    let right_observation = right.identity().map_err(ReplayError::ObservationIdentity)?;
    let comparison = comparison_identity(comparison).map_err(ReplayError::Identity)?;
    let identity = artifact_identity(ReplayMaterial {
        context,
        entropy: &entropy,
        left_observation,
        right_observation,
        comparison,
    })
    .map_err(ReplayError::Identity)?;
    Ok(ReplayArtifact {
        context,
        entropy,
        left_observation,
        right_observation,
        comparison,
        identity,
    })
}

/// Validates exact current identities and the artifact identity.
pub fn validate_replay(
    artifact: &ReplayArtifact,
    current: ReplayContext,
) -> Result<(), ReplayError> {
    if artifact.context != current {
        return Err(ReplayError::ProfileDrift);
    }
    if artifact.entropy == EntropyBinding::Undeclared {
        return Err(ReplayError::UndeclaredEntropy);
    }
    let expected = artifact_identity(ReplayMaterial {
        context: artifact.context,
        entropy: &artifact.entropy,
        left_observation: artifact.left_observation,
        right_observation: artifact.right_observation,
        comparison: artifact.comparison,
    })
    .map_err(ReplayError::Identity)?;
    if artifact.identity != expected {
        return Err(ReplayError::ArtifactIdentity);
    }
    debug_assert_eq!(artifact.context, current);
    debug_assert_eq!(artifact.identity, expected);
    Ok(())
}

fn artifact_identity(
    material: ReplayMaterial<'_>,
) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
    let entropy = entropy_identity(material.entropy)?;
    debug_assert_ne!(
        material.context.left_backend,
        material.context.right_backend
    );
    crate::digest::Identity::derive(
        REPLAY_IDENTITY_DOMAIN,
        &[
            material.context.case.as_bytes(),
            material.context.adapter_contract.as_bytes(),
            material.context.backend_cohort.as_bytes(),
            material.context.runtime_cohort.as_bytes(),
            material.context.resources.as_bytes(),
            material.context.normalization.as_bytes(),
            material.context.left_backend.as_bytes(),
            material.context.right_backend.as_bytes(),
            entropy.as_bytes(),
            material.left_observation.as_bytes(),
            material.right_observation.as_bytes(),
            material.comparison.as_bytes(),
        ],
    )
}

fn entropy_identity(
    entropy: &EntropyBinding,
) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
    let mut parts: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
    match entropy {
        EntropyBinding::NoneRequired => parts.push(b"none-required"),
        EntropyBinding::Declared(identities) => {
            parts.reserve(identities.len());
            for identity in identities {
                parts.push(identity.as_bytes());
            }
        }
        EntropyBinding::Undeclared => parts.push(b"undeclared"),
    }
    debug_assert!(!parts.is_empty());
    crate::digest::Identity::derive(ENTROPY_IDENTITY_DOMAIN, &parts)
}

fn comparison_identity(
    report: crate::diff::ComparisonReport,
) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
    let verdict = match report.verdict {
        crate::diff::ComparisonVerdict::Agreement => AGREEMENT_TAG,
        crate::diff::ComparisonVerdict::Divergence => DIVERGENCE_TAG,
    };
    let mut mismatch_parts: alloc::vec::Vec<&[u8]> = alloc::vec::Vec::new();
    let index_bytes;
    match report.mismatch {
        Some(path) => {
            mismatch_parts.push(surface_tag(path.surface));
            match path.index {
                Some(index) => {
                    mismatch_parts.push(b"indexed");
                    index_bytes = index.to_le_bytes();
                    mismatch_parts.push(&index_bytes);
                }
                None => mismatch_parts.push(b"unindexed"),
            }
        }
        None => mismatch_parts.push(NO_MISMATCH_TAG),
    }
    let mismatch =
        crate::digest::Identity::derive(b"differential-execution.mismatch.v1", &mismatch_parts)?;
    debug_assert!(!mismatch_parts.is_empty());
    crate::digest::Identity::derive(COMPARISON_IDENTITY_DOMAIN, &[verdict, mismatch.as_bytes()])
}

const fn surface_tag(surface: crate::diff::MismatchSurface) -> &'static [u8] {
    match surface {
        crate::diff::MismatchSurface::ValueSchema => b"value-schema",
        crate::diff::MismatchSurface::ValueBytes => b"value-bytes",
        crate::diff::MismatchSurface::EventCount => b"event-count",
        crate::diff::MismatchSurface::EventClass => b"event-class",
        crate::diff::MismatchSurface::EventOperation => b"event-operation",
        crate::diff::MismatchSurface::EventPayload => b"event-payload",
        crate::diff::MismatchSurface::Trap => b"trap",
        crate::diff::MismatchSurface::Interrupt => b"interrupt",
        crate::diff::MismatchSurface::Resource => b"resource",
        crate::diff::MismatchSurface::FinalState => b"final-state",
        crate::diff::MismatchSurface::SetMetadata => b"set-metadata",
    }
}
