//! Explicit shard-planning math for bounded caches.
//!
//! The shell uses this core-planned sizing to allocate one arena per shard.
//! Sizing is a pure function of explicit inputs; nothing is read at runtime.

use crate::bounds::InvalidBounds;

/// Default minimum entries per shard, which absorbs hash-clustering variance.
pub const DEFAULT_MIN_ITEMS_PER_SHARD: u32 = 64;

/// The smallest allowed shard count.
pub const MIN_SHARD_COUNT: u32 = 1;

/// The largest allowed shard count, which bounds routing masks.
pub const MAX_SHARD_COUNT: u32 = 4096;

/// The shard-planning result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardSizing {
    /// The planned shard count, which is a power of two at or above one.
    pub shard_count: u32,
    /// The per-shard capacity, which is the ceiling of the total divided
    /// across shards.
    pub per_shard_capacity: u32,
}

/// Computes the explicit shard plan for a total capacity.
///
/// The plan clamps the target shard count to what the capacity supports and
/// rounds the count down to a power of two. A zero total capacity yields one
/// zero-capacity shard.
///
/// # Errors
///
/// Returns `InvalidBounds::ZeroShardMinimum` when `min_items_per_shard` is
/// zero, and `InvalidBounds::ZeroShardCount` when `target_shard_count` is
/// zero.
pub fn plan_shards(
    total_capacity: u32,
    min_items_per_shard: u32,
    target_shard_count: u32,
) -> Result<ShardSizing, InvalidBounds> {
    if min_items_per_shard == 0 {
        return Err(InvalidBounds::ZeroShardMinimum);
    }
    if target_shard_count == 0 {
        return Err(InvalidBounds::ZeroShardCount);
    }
    if total_capacity == 0 {
        return Ok(ShardSizing {
            shard_count: MIN_SHARD_COUNT,
            per_shard_capacity: 0,
        });
    }
    let capacity_supported = (total_capacity / min_items_per_shard).max(MIN_SHARD_COUNT);
    let bounded = target_shard_count
        .min(capacity_supported)
        .min(MAX_SHARD_COUNT);
    let shard_count = floor_power_of_two(bounded).max(MIN_SHARD_COUNT);
    let per_shard_capacity = ceil_div(total_capacity, shard_count);
    Ok(ShardSizing {
        shard_count,
        per_shard_capacity,
    })
}

/// Returns the largest power of two that is at or below the input.
#[must_use]
pub const fn floor_power_of_two(value: u32) -> u32 {
    if value == 0 {
        return 0;
    }
    let mut power = 1u32;
    loop {
        let doubled = power.checked_shl(1);
        match doubled {
            Some(next) if next <= value => power = next,
            _ => return power,
        }
    }
}

/// Divides and rounds up without overflow.
#[must_use]
#[allow(clippy::cast_lossless, clippy::cast_possible_truncation)] // `u64::from` is not const on the pinned toolchain; the quotient fits in u32.
pub const fn ceil_div(dividend: u32, divisor: u32) -> u32 {
    if divisor == 0 {
        return 0;
    }
    let widened = (dividend as u64) + (divisor as u64) - 1;
    (widened / (divisor as u64)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_capacity_plans_one_empty_shard() {
        assert_eq!(
            plan_shards(0, DEFAULT_MIN_ITEMS_PER_SHARD, 32),
            Ok(ShardSizing {
                shard_count: 1,
                per_shard_capacity: 0
            })
        );
    }

    #[test]
    fn tiny_capacity_clamps_to_one_shard() {
        assert_eq!(
            plan_shards(100, DEFAULT_MIN_ITEMS_PER_SHARD, 32),
            Ok(ShardSizing {
                shard_count: 1,
                per_shard_capacity: 100
            })
        );
    }

    #[test]
    fn large_capacity_rounds_down_to_power_of_two() {
        // Capacity 2200 with min 64 supports at most 34 shards; target 32 is
        // already a power of two but capacity clamps to 34 -> 32.
        assert_eq!(
            plan_shards(2200, DEFAULT_MIN_ITEMS_PER_SHARD, 32),
            Ok(ShardSizing {
                shard_count: 32,
                per_shard_capacity: 69
            })
        );
    }

    #[test]
    fn target_above_capacity_support_is_clamped() {
        // Capacity 200 with min 64 supports at most 3 shards -> power of two 2.
        assert_eq!(
            plan_shards(200, DEFAULT_MIN_ITEMS_PER_SHARD, 32),
            Ok(ShardSizing {
                shard_count: 2,
                per_shard_capacity: 100
            })
        );
    }

    #[test]
    fn zero_min_items_per_shard_negative() {
        assert_eq!(
            plan_shards(1000, 0, 4),
            Err(InvalidBounds::ZeroShardMinimum)
        );
    }

    #[test]
    fn zero_target_shard_count_negative() {
        assert_eq!(plan_shards(1000, 64, 0), Err(InvalidBounds::ZeroShardCount));
    }

    #[test]
    fn floor_power_of_two_values() {
        assert_eq!(floor_power_of_two(1), 1);
        assert_eq!(floor_power_of_two(2), 2);
        assert_eq!(floor_power_of_two(3), 2);
        assert_eq!(floor_power_of_two(7), 4);
        assert_eq!(floor_power_of_two(8), 8);
    }

    #[test]
    fn ceil_div_rounds_up() {
        assert_eq!(ceil_div(10, 3), 4);
        assert_eq!(ceil_div(10, 2), 5);
        assert_eq!(ceil_div(0, 4), 0);
        assert_eq!(ceil_div(5, 0), 0);
    }

    #[test]
    fn per_shard_capacity_covers_total() {
        let sizing = plan_shards(1001, 64, 32).expect("valid plan");
        let covered = u64::from(sizing.per_shard_capacity) * u64::from(sizing.shard_count);
        assert!(covered >= 1001);
    }
}
