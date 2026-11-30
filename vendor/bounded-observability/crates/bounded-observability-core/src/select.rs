//! Replayable deterministic sampling.

const SAMPLING_DOMAIN: &str = "bounded-observability.sampling.v1";
const SAMPLE_WORD_BYTES: usize = core::mem::size_of::<u64>();

/// Explicit sampling entropy identities supplied by the shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SamplingEntropy {
    /// Reviewed seed identity.
    pub seed_identity: bounded_observability_identity::Identity,
    /// `bounded_observability_identity::Identity` of supplied entropy material.
    pub entropy_identity: bounded_observability_identity::Identity,
}

/// Inputs that bind one sampling decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SamplingInput {
    /// Profile identity.
    pub profile_identity: bounded_observability_identity::Identity,
    /// Subject identity.
    pub subject_identity: bounded_observability_identity::Identity,
    /// Operation identity.
    pub operation_identity: bounded_observability_identity::Identity,
    /// Envelope identity.
    pub envelope_identity: bounded_observability_identity::Identity,
}

/// Deterministic sampling outcome.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplingDecision {
    /// Envelope remains admitted.
    Selected {
        /// `bounded_observability_identity::Identity` of the sampling decision.
        decision_identity: bounded_observability_identity::Identity,
    },
    /// Envelope is visibly sampled out.
    SampledOut {
        /// `bounded_observability_identity::Identity` of the sampling decision.
        decision_identity: bounded_observability_identity::Identity,
    },
}

/// Sampling failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplingError {
    /// Threshold sampling requires explicit entropy identities.
    MissingEntropy,
    /// Threshold denominator is zero or numerator is too large.
    InvalidThreshold,
    /// `bounded_observability_identity::Identity` framing failed.
    Identity(bounded_observability_identity::IdentityError),
}

impl From<bounded_observability_identity::IdentityError> for SamplingError {
    fn from(error: bounded_observability_identity::IdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Evaluates replayable sampling over explicit identities.
///
/// # Errors
///
/// Returns [`SamplingError`] for missing entropy, invalid policy, or identity
/// framing failure.
pub fn evaluate(
    policy: crate::policy::SamplingRule,
    input: SamplingInput,
    entropy: Option<SamplingEntropy>,
) -> Result<SamplingDecision, SamplingError> {
    match policy {
        crate::policy::SamplingRule::All => {
            let identity = all_decision_identity(input)?;
            Ok(SamplingDecision::Selected {
                decision_identity: identity,
            })
        }
        crate::policy::SamplingRule::Threshold { .. } => evaluate_threshold(policy, input, entropy),
    }
}

fn evaluate_threshold(
    policy: crate::policy::SamplingRule,
    input: SamplingInput,
    entropy: Option<SamplingEntropy>,
) -> Result<SamplingDecision, SamplingError> {
    let crate::policy::SamplingRule::Threshold {
        numerator,
        denominator,
    } = policy
    else {
        return Err(SamplingError::InvalidThreshold);
    };
    if denominator == 0 {
        return Err(SamplingError::InvalidThreshold);
    }
    if numerator > denominator {
        return Err(SamplingError::InvalidThreshold);
    }
    debug_assert!(denominator > 0);
    debug_assert!(numerator <= denominator);
    let supplied = entropy.ok_or(SamplingError::MissingEntropy)?;
    let identity = threshold_decision_identity(input, supplied)?;
    let mut word_bytes = [0_u8; SAMPLE_WORD_BYTES];
    word_bytes.copy_from_slice(&identity.as_bytes()[..SAMPLE_WORD_BYTES]);
    let divisor = u64::from(denominator);
    let slot = u64::from_le_bytes(word_bytes)
        .checked_rem(divisor)
        .ok_or(SamplingError::InvalidThreshold)?;
    if slot < u64::from(numerator) {
        Ok(SamplingDecision::Selected {
            decision_identity: identity,
        })
    } else {
        Ok(SamplingDecision::SampledOut {
            decision_identity: identity,
        })
    }
}

fn all_decision_identity(
    input: SamplingInput,
) -> Result<bounded_observability_identity::Identity, bounded_observability_identity::IdentityError>
{
    bounded_observability_identity::Identity::derive(
        SAMPLING_DOMAIN,
        &[
            input.profile_identity.as_bytes(),
            input.subject_identity.as_bytes(),
            input.operation_identity.as_bytes(),
            input.envelope_identity.as_bytes(),
            b"all",
        ],
    )
}

fn threshold_decision_identity(
    input: SamplingInput,
    entropy: SamplingEntropy,
) -> Result<bounded_observability_identity::Identity, bounded_observability_identity::IdentityError>
{
    bounded_observability_identity::Identity::derive(
        SAMPLING_DOMAIN,
        &[
            input.profile_identity.as_bytes(),
            input.subject_identity.as_bytes(),
            input.operation_identity.as_bytes(),
            input.envelope_identity.as_bytes(),
            entropy.seed_identity.as_bytes(),
            entropy.entropy_identity.as_bytes(),
        ],
    )
}
