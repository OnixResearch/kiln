//! Bounded seeded case generation and metamorphic checks.

// r[impl onix.differential_harness.property_cases]
const GENERATOR_DOMAIN: &[u8] = b"differential-execution.generator.v1";
const GENERATED_CASE_DOMAIN: &[u8] = b"differential-execution.generated-case.v1";
const MINIMUM_INPUT_BYTES: usize = 1;

/// Explicit deterministic generator limits and identities.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GeneratorProfile {
    /// Explicit seed.
    pub seed: u64,
    /// Selected case count.
    pub case_count: u32,
    /// Maximum bytes in one generated input.
    pub maximum_input_bytes: u32,
    /// Maximum shrink attempts.
    pub shrink_limit: u32,
    /// Input schema profile identity.
    pub schema: crate::digest::Identity,
    /// Metamorphic relation identity.
    pub relation: crate::digest::Identity,
}

/// One deterministic generated case.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub struct GeneratedCase {
    /// Ordered case position.
    pub sequence: u32,
    /// Generated input bytes.
    pub input: alloc::vec::Vec<u8>,
    /// Identity of seed, profile, sequence, and input.
    pub identity: crate::digest::Identity,
}

/// Why generation stopped.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
pub enum GenerationStop {
    /// The selected finite case count completed.
    CaseLimit,
    /// No cases were selected.
    EmptySelection,
}

/// One bounded generation result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GenerationReport {
    /// Generated cases in deterministic order.
    pub cases: alloc::vec::Vec<GeneratedCase>,
    /// Explicit stopping reason.
    pub stop: GenerationStop,
}

/// Generator admission or framing failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GenerationError {
    /// The input-byte limit is zero.
    ZeroInputBound,
    /// The shrink limit is zero.
    ZeroShrinkBound,
    /// A configured bound cannot be represented locally.
    BoundConversion,
    /// Identity framing failed.
    Identity(crate::digest::IdentityError),
}

/// One metamorphic relation result.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetamorphicVerdict {
    /// The transformed case preserved the selected property.
    Preserved,
    /// The transformed case violated the selected property.
    Violation {
        /// Exact base case identity.
        base: crate::digest::Identity,
        /// Exact transformed case identity.
        transformed: crate::digest::Identity,
    },
}

/// Generates a bounded deterministic case sequence.
pub fn generate_cases(profile: GeneratorProfile) -> Result<GenerationReport, GenerationError> {
    if profile.maximum_input_bytes == 0 {
        return Err(GenerationError::ZeroInputBound);
    }
    if profile.shrink_limit == 0 {
        return Err(GenerationError::ZeroShrinkBound);
    }
    if profile.case_count == 0 {
        return Ok(GenerationReport {
            cases: alloc::vec::Vec::new(),
            stop: GenerationStop::EmptySelection,
        });
    }
    let maximum_cases =
        usize::try_from(profile.case_count).map_err(|_| GenerationError::BoundConversion)?;
    let mut cases = alloc::vec::Vec::with_capacity(maximum_cases);
    for sequence in 0..profile.case_count {
        cases.push(generate_case(profile, sequence)?);
    }
    debug_assert_eq!(cases.len(), maximum_cases);
    Ok(GenerationReport {
        cases,
        stop: GenerationStop::CaseLimit,
    })
}

/// Checks whether one transformed observation property remains equal.
#[must_use]
pub fn check_metamorphic_relation(
    base_case: crate::digest::Identity,
    transformed_case: crate::digest::Identity,
    base_property: crate::digest::Identity,
    transformed_property: crate::digest::Identity,
) -> MetamorphicVerdict {
    if base_property == transformed_property {
        MetamorphicVerdict::Preserved
    } else {
        MetamorphicVerdict::Violation {
            base: base_case,
            transformed: transformed_case,
        }
    }
}

fn generate_case(
    profile: GeneratorProfile,
    sequence: u32,
) -> Result<GeneratedCase, GenerationError> {
    let seed_bytes = profile.seed.to_le_bytes();
    let sequence_bytes = sequence.to_le_bytes();
    let maximum_input_bytes = profile.maximum_input_bytes.to_le_bytes();
    let digest = crate::digest::Identity::derive(
        GENERATOR_DOMAIN,
        &[
            &seed_bytes,
            &sequence_bytes,
            &maximum_input_bytes,
            profile.schema.as_bytes(),
            profile.relation.as_bytes(),
        ],
    )
    .map_err(GenerationError::Identity)?;
    let maximum_input_bytes = usize::try_from(profile.maximum_input_bytes)
        .map_err(|_| GenerationError::BoundConversion)?;
    let digest_bytes = digest.as_bytes();
    let folded_bytes = digest_bytes
        .iter()
        .fold(0_usize, |total, byte| total ^ usize::from(*byte));
    let selected_input_bytes = folded_bytes
        .checked_rem(maximum_input_bytes)
        .ok_or(GenerationError::ZeroInputBound)?;
    let input_bytes = selected_input_bytes
        .checked_add(MINIMUM_INPUT_BYTES)
        .ok_or(GenerationError::BoundConversion)?;
    let mut input = alloc::vec::Vec::with_capacity(input_bytes);
    for byte_index in 0..input_bytes {
        let digest_index = byte_index
            .checked_rem(digest_bytes.len())
            .ok_or(GenerationError::BoundConversion)?;
        input.push(digest_bytes[digest_index]);
    }
    debug_assert_eq!(input.len(), input_bytes);
    let identity = crate::digest::Identity::derive(
        GENERATED_CASE_DOMAIN,
        &[
            &seed_bytes,
            &sequence_bytes,
            profile.schema.as_bytes(),
            profile.relation.as_bytes(),
            &input,
        ],
    )
    .map_err(GenerationError::Identity)?;
    Ok(GeneratedCase {
        sequence,
        input,
        identity,
    })
}
