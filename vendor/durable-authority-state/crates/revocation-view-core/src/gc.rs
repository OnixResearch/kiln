//! Pure snapshot retention planning without deletion authority.

extern crate alloc;

/// Positive bound for supplied retention inventories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Retention facts for one stored snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionSnapshot {
    /// Canonical snapshot identity.
    pub identity: crate::SnapshotIdentity,
    /// Snapshot source generation.
    pub generation: crate::SourceGeneration,
    /// Snapshot expiry.
    pub expires_at: crate::UnixTime,
}

/// Explicit snapshot retention policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// Minimum age after expiry before candidacy.
    pub minimum_expired_age_seconds: u64,
    /// This generation and newer generations remain retained.
    pub minimum_retained_generation: crate::SourceGeneration,
    /// Maximum admitted snapshots and references.
    pub inventory_limit: InventoryLimit,
}

/// Complete supplied retention facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionInput {
    /// Explicit current time.
    pub current_time: crate::UnixTime,
    /// Explicit retention policy.
    pub policy: RetentionPolicy,
    /// Stored snapshot inventory.
    pub snapshots: alloc::vec::Vec<RetentionSnapshot>,
    /// Snapshots known to remain referenced.
    pub current_references: alloc::vec::Vec<crate::SnapshotIdentity>,
    /// True only when stored inventory is complete.
    pub snapshots_complete: bool,
    /// True only when reference inventory is complete.
    pub references_complete: bool,
}

/// Retention admission failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionError {
    /// Supplied bound was zero.
    ZeroLimit,
    /// Supplied inventory exceeded its explicit bound.
    InventoryTooLarge,
}

/// Pure retention output. It never grants or performs deletion.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionPlan {
    /// Incomplete evidence blocks definitive candidates.
    BlockedIncomplete,
    /// Complete evidence produced these candidates.
    Candidates(alloc::vec::Vec<crate::SnapshotIdentity>),
}

/// Plan snapshot retention over complete bounded inventories.
///
/// # Errors
/// Returns [`RetentionError::InventoryTooLarge`] when an inventory exceeds its bound.
pub fn plan_retention(input: RetentionInput) -> Result<RetentionPlan, RetentionError> {
    admit_lengths(&input)?;
    debug_assert!(u32::try_from(input.snapshots.len()).is_ok());
    debug_assert!(u32::try_from(input.current_references.len()).is_ok());
    if !input.snapshots_complete {
        return Ok(RetentionPlan::BlockedIncomplete);
    }
    if !input.references_complete {
        return Ok(RetentionPlan::BlockedIncomplete);
    }
    let mut references = input.current_references;
    references.sort_unstable();
    references.dedup();
    let mut candidates = alloc::vec::Vec::with_capacity(input.snapshots.len());
    for snapshot in input.snapshots {
        if is_candidate(snapshot, input.current_time, input.policy, &references) {
            candidates.push(snapshot.identity);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    Ok(RetentionPlan::Candidates(candidates))
}

fn admit_lengths(input: &RetentionInput) -> Result<(), RetentionError> {
    let snapshot_count =
        u32::try_from(input.snapshots.len()).map_err(|_| RetentionError::InventoryTooLarge)?;
    let reference_count = u32::try_from(input.current_references.len())
        .map_err(|_| RetentionError::InventoryTooLarge)?;
    if snapshot_count > input.policy.inventory_limit.get() {
        return Err(RetentionError::InventoryTooLarge);
    }
    if reference_count > input.policy.inventory_limit.get() {
        return Err(RetentionError::InventoryTooLarge);
    }
    Ok(())
}

fn is_candidate(
    snapshot: RetentionSnapshot,
    current_time: crate::UnixTime,
    policy: RetentionPolicy,
    references: &[crate::SnapshotIdentity],
) -> bool {
    if snapshot.generation >= policy.minimum_retained_generation {
        return false;
    }
    if references.binary_search(&snapshot.identity).is_ok() {
        return false;
    }
    let Some(expired_age_seconds) = current_time
        .as_seconds()
        .checked_sub(snapshot.expires_at.as_seconds())
    else {
        return false;
    };
    expired_age_seconds >= policy.minimum_expired_age_seconds
}
