//! Deterministic retention decisions over explicit bounds.
//!
//! `RetentionCore` is the pure decision surface the shell calls under its
//! guard. It holds no locks, reads no clocks, and allocates nothing.

use crate::bounds::{PromotionThreshold, RetentionBounds, proportion_entries};

/// Generation age that lets any node promote (strict LRU).
const STRICT_LRU_AGE: u64 = 0;

/// Generation age that never lets a node promote (FIFO).
const FIFO_AGE: u64 = u64::MAX;

/// One hundred, as a scaling denominator for thresholds.
const PERCENT_BASE: u64 = 100;

/// One decision from the promotion evaluator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Promotion {
    /// The node qualifies as most recently used and must promote.
    Promote,
    /// The node is too recent to promote under the threshold.
    Skip,
}

/// Maps a promotion threshold and capacity to a generation threshold age.
///
/// A threshold of 0 maps to 0, so every qualifying access promotes. A
/// threshold of 100 maps to the maximum age, so no access promotes. Values in
/// between map to a distance measured in capacity units.
#[must_use]
#[allow(clippy::cast_lossless)] // `u64::from` is not const on the pinned toolchain.
pub const fn threshold_to_age(threshold: PromotionThreshold, capacity: u32) -> u64 {
    match threshold.get() {
        0 => STRICT_LRU_AGE,
        100 => FIFO_AGE,
        value => ((capacity as u64) * (value as u64)) / PERCENT_BASE,
    }
}

/// The pure retention decision core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionCore {
    capacity_entries: u32,
    threshold_age: u64,
    high_entries: u32,
    low_entries: u32,
}

impl RetentionCore {
    /// Builds the decision core from explicit, already-validated bounds.
    #[must_use]
    pub const fn new(bounds: RetentionBounds) -> Self {
        let capacity = bounds.capacity().get();
        let threshold_age = threshold_to_age(bounds.promotion(), capacity);
        let high_entries = proportion_entries(capacity, bounds.watermarks().high());
        let low_entries = proportion_entries(capacity, bounds.watermarks().low());
        Self {
            capacity_entries: capacity,
            threshold_age,
            high_entries,
            low_entries,
        }
    }

    /// Returns the configured per-core capacity.
    #[must_use]
    pub const fn capacity(self) -> u32 {
        self.capacity_entries
    }

    /// Returns the precomputed promotion age threshold.
    #[must_use]
    pub const fn threshold_age(self) -> u64 {
        self.threshold_age
    }

    /// Returns the entry count at the high watermark.
    #[must_use]
    pub const fn high_watermark_entries(self) -> u32 {
        self.high_entries
    }

    /// Returns the entry count at the low watermark.
    #[must_use]
    pub const fn low_watermark_entries(self) -> u32 {
        self.low_entries
    }

    /// Returns true when a new entry can be placed without an eviction.
    #[must_use]
    pub const fn can_place_without_eviction(self, active: u32) -> bool {
        active < self.capacity_entries
    }

    /// Returns true when an eviction is required before placement.
    #[must_use]
    pub const fn requires_eviction(self, active: u32) -> bool {
        active >= self.capacity_entries && self.capacity_entries > 0
    }

    /// Evaluates whether a node qualifies for promotion.
    ///
    /// The subtraction wraps deliberately so generation rollover stays
    /// deterministic.
    #[must_use]
    pub const fn promotion(self, generation: u64, last_promoted: u64) -> Promotion {
        if generation.wrapping_sub(last_promoted) >= self.threshold_age {
            Promotion::Promote
        } else {
            Promotion::Skip
        }
    }

    /// Returns true when proactive trimming should run for the observed
    /// active count.
    #[must_use]
    pub const fn should_trim(self, active: u32) -> bool {
        active > self.high_entries
    }

    /// Returns true when the active count has reached the low watermark.
    #[must_use]
    pub const fn reached_low_watermark(self, active: u32) -> bool {
        active <= self.low_entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bounds::{Capacity, PromotionThreshold, Proportion, Watermarks};

    fn bounds(capacity: u32, threshold: u32, high: u32, low: u32) -> RetentionBounds {
        RetentionBounds::new(
            Capacity::new(capacity),
            PromotionThreshold::new(threshold).expect("threshold in range"),
            Watermarks::new(
                Proportion::new(high).expect("high in range"),
                Proportion::new(low).expect("low in range"),
            )
            .expect("watermarks ordered"),
        )
    }

    #[test]
    fn strict_lru_promotes_always() {
        let core = RetentionCore::new(bounds(100, 0, 90, 85));
        assert_eq!(core.promotion(10, 1), Promotion::Promote);
        assert_eq!(core.promotion(10, 9), Promotion::Promote);
    }

    #[test]
    fn fifo_never_promotes() {
        let core = RetentionCore::new(bounds(100, 100, 90, 85));
        assert_eq!(core.promotion(10, 9), Promotion::Skip);
        assert_eq!(core.promotion(1, 0), Promotion::Skip);
    }

    #[test]
    fn lazy_threshold_promotes_only_aged_nodes() {
        // Threshold 50 with capacity 100 maps to age 50.
        let core = RetentionCore::new(bounds(100, 50, 90, 85));
        assert_eq!(core.threshold_age(), 50);
        assert_eq!(core.promotion(0, 0), Promotion::Skip);
        assert_eq!(core.promotion(10, 0), Promotion::Skip);
        assert_eq!(core.promotion(50, 0), Promotion::Promote);
        assert_eq!(core.promotion(200, 0), Promotion::Promote);
    }

    #[test]
    fn generation_rollover_stays_deterministic() {
        let core = RetentionCore::new(bounds(100, 0, 90, 85));
        // generation just wrapped to 2, last_promoted was u64::MAX.
        assert_eq!(core.promotion(2, u64::MAX), Promotion::Promote);
    }

    #[test]
    fn capacity_admission_boundaries() {
        let core = RetentionCore::new(bounds(3, 0, 90, 85));
        assert!(core.can_place_without_eviction(0));
        assert!(core.can_place_without_eviction(2));
        assert!(!core.can_place_without_eviction(3));
        assert!(!core.requires_eviction(0));
        assert!(!core.requires_eviction(2));
        assert!(core.requires_eviction(3));
        assert!(core.requires_eviction(4));
    }

    #[test]
    fn zero_capacity_never_places() {
        let core = RetentionCore::new(bounds(0, 0, 90, 85));
        assert!(!core.can_place_without_eviction(0));
        assert!(!core.requires_eviction(0));
    }

    #[test]
    fn watermark_trim_boundaries() {
        // Capacity 100: high 90, low 85.
        let core = RetentionCore::new(bounds(100, 0, 90, 85));
        assert!(!core.should_trim(89));
        assert!(!core.should_trim(90));
        assert!(core.should_trim(91));
        assert!(core.should_trim(100));
        assert!(core.reached_low_watermark(0));
        assert!(core.reached_low_watermark(85));
        assert!(!core.reached_low_watermark(86));
    }

    #[test]
    fn zero_capacity_watermark_boundaries() {
        let core = RetentionCore::new(bounds(0, 0, 90, 85));
        assert!(!core.should_trim(0));
        assert!(core.reached_low_watermark(0));
    }
}
