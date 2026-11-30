//! Explicit bounds for bounded cache retention.
//!
//! Every bound is a typed value supplied by the caller. The core never invents
//! a default capacity, promotion threshold, or watermark.

use core::error::Error;
use core::fmt;

/// Upper bound of the promotion-threshold and watermark percentage ranges.
pub const MAX_PERCENT: u32 = 100;

/// Minimum number of entries a shard can plan for before it becomes invalid.
pub const MIN_ITEMS_PER_SHARD: u32 = 1;

/// The largest fraction used in watermark computations, as a percentage.
const PERCENT_BASE: u64 = 100;

/// A non-negative item capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Capacity(u32);

impl Capacity {
    /// A capacity that holds nothing.
    pub const ZERO: Self = Self(0);

    /// Creates a capacity from a raw count.
    ///
    /// The value 0 is valid and means the cache stores nothing.
    #[must_use]
    pub const fn new(count: u32) -> Self {
        Self(count)
    }

    /// Returns the raw count.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns true when the capacity is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

/// A promotion threshold in the inclusive range 0 to 100.
///
/// A threshold of 0 selects strict LRU retention. A threshold of 100 selects
/// FIFO retention. Values in between enable lazy promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PromotionThreshold(u32);

impl PromotionThreshold {
    /// Strict LRU: promote on every qualifying access.
    pub const STRICT_LRU: Self = Self(0);

    /// FIFO: never promote on read.
    pub const FIFO: Self = Self(MAX_PERCENT);

    /// Creates a threshold from a raw percentage.
    ///
    /// # Errors
    ///
    /// Returns `InvalidBounds::ThresholdOutOfRange` when the value exceeds 100.
    pub const fn new(value: u32) -> Result<Self, InvalidBounds> {
        if value <= MAX_PERCENT {
            Ok(Self(value))
        } else {
            Err(InvalidBounds::ThresholdOutOfRange(value))
        }
    }

    /// Returns the raw percentage.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// One percentage in the inclusive range 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Proportion(u32);

impl Proportion {
    /// Creates a proportion from a raw percentage.
    ///
    /// # Errors
    ///
    /// Returns `InvalidBounds::ProportionOutOfRange` when the value exceeds
    /// 100.
    pub const fn new(value: u32) -> Result<Self, InvalidBounds> {
        if value <= MAX_PERCENT {
            Ok(Self(value))
        } else {
            Err(InvalidBounds::ProportionOutOfRange(value))
        }
    }

    /// Returns the raw percentage.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// An explicit high and low watermark pair.
///
/// The high watermark must be greater than or equal to the low watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Watermarks {
    high: Proportion,
    low: Proportion,
}

impl Watermarks {
    /// Creates a watermark pair from explicit proportions.
    ///
    /// # Errors
    ///
    /// Returns `InvalidBounds::ReversedWatermarks` when the high watermark is
    /// below the low watermark.
    pub const fn new(high: Proportion, low: Proportion) -> Result<Self, InvalidBounds> {
        if high.get() < low.get() {
            return Err(InvalidBounds::ReversedWatermarks {
                high: high.get(),
                low: low.get(),
            });
        }
        Ok(Self { high, low })
    }

    /// Returns the high watermark.
    #[must_use]
    pub const fn high(self) -> Proportion {
        self.high
    }

    /// Returns the low watermark.
    #[must_use]
    pub const fn low(self) -> Proportion {
        self.low
    }
}

/// The complete set of explicit retention bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetentionBounds {
    capacity: Capacity,
    promotion: PromotionThreshold,
    watermarks: Watermarks,
}

impl RetentionBounds {
    /// Creates retention bounds from explicit values.
    ///
    /// Threshold and watermark ranges are enforced by their typed
    /// constructors. This constructor keeps the explicit set together.
    #[must_use]
    pub const fn new(
        capacity: Capacity,
        promotion: PromotionThreshold,
        watermarks: Watermarks,
    ) -> Self {
        Self {
            capacity,
            promotion,
            watermarks,
        }
    }

    /// Returns the capacity.
    #[must_use]
    pub const fn capacity(self) -> Capacity {
        self.capacity
    }

    /// Returns the promotion threshold.
    #[must_use]
    pub const fn promotion(self) -> PromotionThreshold {
        self.promotion
    }

    /// Returns the watermark pair.
    #[must_use]
    pub const fn watermarks(self) -> Watermarks {
        self.watermarks
    }
}

/// A bound supplied by the caller is invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidBounds {
    /// The promotion threshold percentage exceeds 100.
    ThresholdOutOfRange(u32),
    /// A watermark percentage exceeds 100.
    ProportionOutOfRange(u32),
    /// The high watermark is strictly below the low watermark.
    ReversedWatermarks {
        /// The supplied high watermark percentage.
        high: u32,
        /// The supplied low watermark percentage.
        low: u32,
    },
    /// The minimum items per shard is zero.
    ZeroShardMinimum,
    /// A requested target shard count of zero.
    ZeroShardCount,
}

impl fmt::Display for InvalidBounds {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ThresholdOutOfRange(value) => {
                write!(
                    formatter,
                    "promotion threshold {value} exceeds {MAX_PERCENT}"
                )
            }
            Self::ProportionOutOfRange(value) => {
                write!(
                    formatter,
                    "watermark percentage {value} exceeds {MAX_PERCENT}"
                )
            }
            Self::ReversedWatermarks { high, low } => {
                write!(
                    formatter,
                    "high watermark {high} is below low watermark {low}"
                )
            }
            Self::ZeroShardMinimum => write!(formatter, "minimum items per shard is zero"),
            Self::ZeroShardCount => write!(formatter, "target shard count is zero"),
        }
    }
}

impl Error for InvalidBounds {}

/// Computes the entry count for a percentage of a capacity.
///
/// This is the single deterministic rounding rule for watermark entry counts.
#[must_use]
#[allow(clippy::cast_lossless, clippy::cast_possible_truncation)] // `u64::from` is not const on the pinned toolchain; the quotient fits in u32.
pub const fn proportion_entries(capacity: u32, proportion: Proportion) -> u32 {
    let scaled = ((capacity as u64) * (proportion.get() as u64)) / PERCENT_BASE;
    // The product of two u32 values fits in u64, so the quotient fits in u32.
    scaled as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_zero_is_valid() {
        assert_eq!(Capacity::new(0).get(), 0);
        assert!(Capacity::new(0).is_zero());
    }

    #[test]
    fn threshold_range_enforced_negative() {
        assert!(PromotionThreshold::new(101).is_err());
        assert!(PromotionThreshold::new(u32::MAX).is_err());
    }

    #[test]
    fn threshold_extremes_positive() {
        assert_eq!(
            PromotionThreshold::new(0).unwrap(),
            PromotionThreshold::STRICT_LRU
        );
        assert_eq!(
            PromotionThreshold::new(100).unwrap(),
            PromotionThreshold::FIFO
        );
    }

    #[test]
    fn watermarks_reversed_negative() {
        let high = Proportion::new(40).unwrap();
        let low = Proportion::new(60).unwrap();
        assert_eq!(
            Watermarks::new(high, low),
            Err(InvalidBounds::ReversedWatermarks { high: 40, low: 60 })
        );
    }

    #[test]
    fn watermarks_equal_positive() {
        let both = Proportion::new(90).unwrap();
        assert!(Watermarks::new(both, both).is_ok());
    }

    #[test]
    fn proportion_entries_rounds_down_deterministically() {
        let half = Proportion::new(50).unwrap();
        assert_eq!(proportion_entries(10, half), 5);
        assert_eq!(proportion_entries(3, half), 1);
    }

    #[test]
    fn proportion_out_of_range_negative() {
        assert!(Proportion::new(101).is_err());
    }
}
