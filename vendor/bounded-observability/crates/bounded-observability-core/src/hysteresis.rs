//! Explicit retention bounds and deterministic hysteresis plans.

/// Inclusive upper bound for percentages.
pub const MAX_PERCENT: u32 = 100;
const PERCENT_DENOMINATOR: u64 = 100;

/// Untrusted retention bounds before admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionDraft {
    /// Explicit entry capacity.
    pub capacity_entries: Option<u32>,
    /// Explicit promotion threshold percentage.
    pub promotion_percent: Option<u32>,
    /// Explicit high watermark percentage.
    pub high_watermark_percent: Option<u32>,
    /// Explicit low watermark percentage.
    pub low_watermark_percent: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EntryCapacity(u32);

impl EntryCapacity {
    const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy)]
struct ProportionInput {
    capacity: EntryCapacity,
    percent: u32,
}

/// Checked retention bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetentionBounds {
    capacity: EntryCapacity,
    promotion_percent: u32,
    high_watermark_percent: u32,
    low_watermark_percent: u32,
}

impl RetentionBounds {
    /// Returns explicit entry capacity.
    #[must_use]
    pub const fn capacity_entries(self) -> u32 {
        self.capacity.get()
    }

    /// Returns explicit promotion percentage.
    #[must_use]
    pub const fn promotion_percent(self) -> u32 {
        self.promotion_percent
    }

    /// Returns explicit high watermark percentage.
    #[must_use]
    pub const fn high_watermark_percent(self) -> u32 {
        self.high_watermark_percent
    }

    /// Returns explicit low watermark percentage.
    #[must_use]
    pub const fn low_watermark_percent(self) -> u32 {
        self.low_watermark_percent
    }
}

/// Retention contract failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetentionError {
    /// One required bound is absent.
    MissingBound,
    /// A percentage exceeds the inclusive range.
    PercentOutOfRange,
    /// High watermark is below the low watermark.
    ReversedWatermarks,
    /// Count arithmetic overflowed.
    ArithmeticOverflow,
    /// Evidence claims behavioral parity with the bounded reference.
    ReferenceOverclaim,
}

/// Promotion behavior selected by an explicit threshold.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromotionMode {
    /// Every qualifying access promotes.
    StrictLru,
    /// Promotion uses a deterministic generation age.
    Lazy {
        /// Minimum generation age before promotion.
        minimum_generation_age: u64,
    },
    /// Reads do not promote.
    Fifo,
}

/// Deterministic trim plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrimPlan {
    /// Active entries supplied to the planner.
    pub active_entries: u32,
    /// Entries removed after synchronization release.
    pub drop_entries: u32,
    /// Target entries after execution.
    pub target_entries: u32,
}

/// Explicit reference claim for documentation and receipts.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReferenceClaim {
    /// The local policy cites the bounded reference contract.
    BoundedContract,
    /// Forbidden behavioral-parity claim.
    BehavioralParity,
}

/// Admits a complete explicit bounds draft.
///
/// Zero capacity is valid and means that the store retains no entries.
///
/// # Errors
///
/// Returns [`RetentionError`] for missing bounds, out-of-range percentages, or
/// reversed watermarks.
pub fn admit(draft: RetentionDraft) -> Result<RetentionBounds, RetentionError> {
    let entry_count = draft.capacity_entries.ok_or(RetentionError::MissingBound)?;
    let promotion_percent = draft
        .promotion_percent
        .ok_or(RetentionError::MissingBound)?;
    let high_watermark_percent = draft
        .high_watermark_percent
        .ok_or(RetentionError::MissingBound)?;
    let low_watermark_percent = draft
        .low_watermark_percent
        .ok_or(RetentionError::MissingBound)?;
    validate_percent(promotion_percent)?;
    validate_percent(high_watermark_percent)?;
    validate_percent(low_watermark_percent)?;
    if high_watermark_percent < low_watermark_percent {
        return Err(RetentionError::ReversedWatermarks);
    }
    debug_assert!(promotion_percent <= MAX_PERCENT);
    debug_assert!(high_watermark_percent >= low_watermark_percent);
    Ok(RetentionBounds {
        capacity: EntryCapacity(entry_count),
        promotion_percent,
        high_watermark_percent,
        low_watermark_percent,
    })
}

/// Selects the promotion mode from explicit admitted bounds.
///
/// # Errors
///
/// Returns [`RetentionError::ArithmeticOverflow`] when checked proportional
/// arithmetic cannot be represented.
pub fn promotion_mode(bounds: RetentionBounds) -> Result<PromotionMode, RetentionError> {
    if bounds.promotion_percent == 0 {
        return Ok(PromotionMode::StrictLru);
    }
    if bounds.promotion_percent == MAX_PERCENT {
        return Ok(PromotionMode::Fifo);
    }
    let entry_count = u64::from(bounds.capacity.get());
    let percentage = u64::from(bounds.promotion_percent);
    let scaled = entry_count
        .checked_mul(percentage)
        .ok_or(RetentionError::ArithmeticOverflow)?;
    let minimum_generation_age = scaled
        .checked_div(PERCENT_DENOMINATOR)
        .ok_or(RetentionError::ArithmeticOverflow)?;
    Ok(PromotionMode::Lazy {
        minimum_generation_age,
    })
}

/// Plans hysteresis trimming over a supplied active count.
///
/// Trimming starts only above the high watermark and targets the low
/// watermark. The function reads no clock, memory, or scheduler state.
///
/// # Errors
///
/// Returns [`RetentionError::ArithmeticOverflow`] when proportional or count
/// arithmetic cannot be represented.
pub fn plan_trim(bounds: RetentionBounds, active_entries: u32) -> Result<TrimPlan, RetentionError> {
    let high_entries = proportional_entries(ProportionInput {
        capacity: bounds.capacity,
        percent: bounds.high_watermark_percent,
    })?;
    let low_entries = proportional_entries(ProportionInput {
        capacity: bounds.capacity,
        percent: bounds.low_watermark_percent,
    })?;
    if active_entries <= high_entries {
        return Ok(TrimPlan {
            active_entries,
            drop_entries: 0,
            target_entries: active_entries,
        });
    }
    let drop_entries = active_entries
        .checked_sub(low_entries)
        .ok_or(RetentionError::ArithmeticOverflow)?;
    debug_assert!(active_entries > high_entries);
    debug_assert!(low_entries <= high_entries);
    Ok(TrimPlan {
        active_entries,
        drop_entries,
        target_entries: low_entries,
    })
}

/// Validates that local evidence does not claim reference parity.
///
/// # Errors
///
/// Returns [`RetentionError::ReferenceOverclaim`] for behavioral-parity claims.
pub const fn validate_reference_claim(claim: ReferenceClaim) -> Result<(), RetentionError> {
    match claim {
        ReferenceClaim::BoundedContract => Ok(()),
        ReferenceClaim::BehavioralParity => Err(RetentionError::ReferenceOverclaim),
    }
}

const fn validate_percent(value: u32) -> Result<(), RetentionError> {
    if value <= MAX_PERCENT {
        Ok(())
    } else {
        Err(RetentionError::PercentOutOfRange)
    }
}

fn proportional_entries(input: ProportionInput) -> Result<u32, RetentionError> {
    let scaled = u64::from(input.capacity.get())
        .checked_mul(u64::from(input.percent))
        .ok_or(RetentionError::ArithmeticOverflow)?;
    let entries = scaled
        .checked_div(PERCENT_DENOMINATOR)
        .ok_or(RetentionError::ArithmeticOverflow)?;
    u32::try_from(entries).map_err(|_| RetentionError::ArithmeticOverflow)
}
