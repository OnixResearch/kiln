//! Pure currentness and lookup decisions over supplied time and policy.
// r[impl onix.authority_state.revocation_currentness]

/// Exact receiver requirements for one lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentnessRequirement {
    /// Required source identity.
    pub source: crate::SourceDigest,
    /// Oldest admitted source generation.
    pub minimum_generation: crate::SourceGeneration,
    /// Explicit caller-supplied current time.
    pub current_time: crate::UnixTime,
}

/// Closed currentness classification.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CurrentnessDecision {
    /// The snapshot is admitted for lookup.
    Admitted,
    /// Snapshot source differs from the required source.
    WrongSource,
    /// Snapshot generation is older than required.
    GenerationTooOld,
    /// Supplied time precedes the effective interval.
    NotYetEffective,
    /// Supplied time follows expiry.
    Expired,
    /// Snapshot is not complete.
    Incomplete,
    /// Caller did not supply successful authenticity evidence.
    Unauthenticated,
}

/// Lookup decision that preserves incomplete-view uncertainty.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LookupDecision {
    /// The canonical snapshot contains the queried identifier.
    Revoked,
    /// A current, complete, authentic snapshot excludes the queried identifier.
    NotRevoked,
    /// Currentness evidence cannot support a definitive lookup.
    Unknown(CurrentnessDecision),
}

/// Evaluate one source-bound snapshot against explicit receiver requirements.
#[must_use]
pub fn evaluate_currentness(
    snapshot: &crate::RevocationSnapshot,
    requirement: CurrentnessRequirement,
) -> CurrentnessDecision {
    debug_assert!(
        snapshot.effective_from() <= snapshot.expires_at(),
        "admitted snapshots preserve ordered effective intervals"
    );
    if snapshot.source() != requirement.source {
        return CurrentnessDecision::WrongSource;
    }
    if snapshot.generation() < requirement.minimum_generation {
        return CurrentnessDecision::GenerationTooOld;
    }
    if requirement.current_time < snapshot.effective_from() {
        return CurrentnessDecision::NotYetEffective;
    }
    if requirement.current_time > snapshot.expires_at() {
        return CurrentnessDecision::Expired;
    }
    if snapshot.completeness() == crate::CompletenessObservation::Partial {
        return CurrentnessDecision::Incomplete;
    }
    if snapshot.authenticity() != crate::AuthenticityObservation::Verified {
        return CurrentnessDecision::Unauthenticated;
    }
    CurrentnessDecision::Admitted
}

/// Look up one identifier only after currentness admission.
#[must_use]
pub fn lookup(
    snapshot: &crate::RevocationSnapshot,
    requirement: CurrentnessRequirement,
    identifier: crate::RevocationEntryDigest,
) -> LookupDecision {
    let currentness = evaluate_currentness(snapshot, requirement);
    if currentness != CurrentnessDecision::Admitted {
        return LookupDecision::Unknown(currentness);
    }
    if snapshot.entries().binary_search(&identifier).is_ok() {
        return LookupDecision::Revoked;
    }
    LookupDecision::NotRevoked
}
