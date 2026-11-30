//! Pure replay retention planning without deletion authority.
// r[impl onix.authority_state.retention_plan]

extern crate alloc;

/// Positive bound for supplied retention inventories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InventoryLimit(u32);

impl InventoryLimit {
    /// Admit a positive inventory bound.
    ///
    /// # Errors
    /// Returns [`RetentionError::ZeroLimit`] for zero.
    pub const fn new(value: u32) -> Result<Self, RetentionError> {
        if value == 0 {
            return Err(RetentionError::ZeroLimit);
        }
        Ok(Self(value))
    }

    const fn get(self) -> u32 {
        self.0
    }
}

/// Caller-supplied Unix time in whole seconds.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct UnixTime(u64);

impl UnixTime {
    /// Construct an explicit time observation.
    #[must_use]
    pub const fn from_seconds(seconds: u64) -> Self {
        Self(seconds)
    }

    const fn seconds(self) -> u64 {
        self.0
    }
}

/// Retention facts for one replay record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetentionRecord {
    /// Record identity.
    pub identity: crate::ReplayRecordIdentity,
    /// Authority generation that owns the record.
    pub generation: crate::AuthorityGeneration,
    /// Expiry time supplied by the consumer.
    pub expires_at: UnixTime,
    /// True only for a terminal record.
    pub is_terminal: bool,
}

/// Explicit replay retention policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetentionPolicy {
    /// Minimum age after expiry before candidacy.
    pub minimum_expired_age_seconds: u64,
    /// This generation and newer generations remain retained.
    pub minimum_retained_generation: crate::AuthorityGeneration,
    /// Maximum admitted records and references in each inventory.
    pub inventory_limit: InventoryLimit,
}

/// Complete inputs for one retention plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionInput {
    /// Supplied current time.
    pub current_time: UnixTime,
    /// Explicit policy.
    pub policy: RetentionPolicy,
    /// Supplied replay inventory.
    pub records: alloc::vec::Vec<RetentionRecord>,
    /// Records known to remain referenced.
    pub current_references: alloc::vec::Vec<crate::ReplayRecordIdentity>,
    /// True only when the record inventory is complete.
    pub records_complete: bool,
    /// True only when the reference inventory is complete.
    pub references_complete: bool,
}

/// Retention planning failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionError {
    /// A supplied inventory bound was zero.
    ZeroLimit,
    /// A supplied inventory exceeded its explicit bound.
    InventoryTooLarge,
}

/// Pure retention result. It never grants or performs deletion.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionPlan {
    /// Completeness evidence was insufficient for any definitive candidate.
    BlockedIncomplete,
    /// Complete evidence produced these deterministic candidates.
    Candidates(alloc::vec::Vec<crate::ReplayRecordIdentity>),
}

/// Plan replay retention over complete, bounded supplied inventories.
///
/// # Errors
/// Returns [`RetentionError::InventoryTooLarge`] when an inventory exceeds its bound.
pub fn plan_retention(input: RetentionInput) -> Result<RetentionPlan, RetentionError> {
    admit_lengths(&input)?;
    debug_assert!(u32::try_from(input.records.len()).is_ok());
    debug_assert!(u32::try_from(input.current_references.len()).is_ok());
    if !input.records_complete {
        return Ok(RetentionPlan::BlockedIncomplete);
    }
    if !input.references_complete {
        return Ok(RetentionPlan::BlockedIncomplete);
    }
    let mut references = input.current_references;
    references.sort_unstable();
    references.dedup();
    let mut candidates = alloc::vec::Vec::with_capacity(input.records.len());
    for record in input.records {
        if is_candidate(record, input.current_time, input.policy, &references) {
            candidates.push(record.identity);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    Ok(RetentionPlan::Candidates(candidates))
}

fn admit_lengths(input: &RetentionInput) -> Result<(), RetentionError> {
    let record_count =
        u32::try_from(input.records.len()).map_err(|_| RetentionError::InventoryTooLarge)?;
    let reference_count = u32::try_from(input.current_references.len())
        .map_err(|_| RetentionError::InventoryTooLarge)?;
    if record_count > input.policy.inventory_limit.get() {
        return Err(RetentionError::InventoryTooLarge);
    }
    if reference_count > input.policy.inventory_limit.get() {
        return Err(RetentionError::InventoryTooLarge);
    }
    Ok(())
}

fn is_candidate(
    record: RetentionRecord,
    current_time: UnixTime,
    policy: RetentionPolicy,
    references: &[crate::ReplayRecordIdentity],
) -> bool {
    if !record.is_terminal {
        return false;
    }
    if record.generation >= policy.minimum_retained_generation {
        return false;
    }
    if references.binary_search(&record.identity).is_ok() {
        return false;
    }
    let Some(expired_age_seconds) = current_time
        .seconds()
        .checked_sub(record.expires_at.seconds())
    else {
        return false;
    };
    expired_age_seconds >= policy.minimum_expired_age_seconds
}
