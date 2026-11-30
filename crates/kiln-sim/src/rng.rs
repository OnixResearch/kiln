//! Deterministic pseudo-random number generator for chaos simulation.

/// Non-zero fallback seed used when a caller supplies seed `0` (which is a
/// fixed point for XorShift64).
pub const DEFAULT_FALLBACK_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Deterministic 64-bit PRNG backed by SplitMix64 seeding + XorShift64 state.
///
/// Performs zero OS entropy reads and zero thread-local state access.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SimRng {
    seed: u64,
    state: u64,
}

impl SimRng {
    /// Construct a deterministic PRNG from `seed`.
    ///
    /// Seed `0` is remapped internally to [`DEFAULT_FALLBACK_SEED`] while
    /// preserving the caller's configured `seed` value for reporting.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        let mixed = splitmix64(if seed == 0 {
            DEFAULT_FALLBACK_SEED
        } else {
            seed
        });
        let initial_state = if mixed == 0 {
            DEFAULT_FALLBACK_SEED
        } else {
            mixed
        };
        Self {
            seed,
            state: initial_state,
        }
    }

    /// Original seed supplied when constructing this PRNG.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Advance the PRNG by one step and return the next `u64`.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = if self.state == 0 {
            DEFAULT_FALLBACK_SEED
        } else {
            self.state
        };
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// Return a deterministic index in `0..upper_exclusive`, or `0` if `upper_exclusive == 0`.
    pub fn next_usize(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            let _ = self.next_u64();
            return 0;
        }
        let bound = u64::try_from(upper_exclusive).unwrap_or(u64::MAX);
        let value = self.next_u64() % bound;
        usize::try_from(value).unwrap_or(0)
    }

    /// Return a deterministic `u64` in `min_inclusive..=max_inclusive`.
    ///
    /// If `min_inclusive >= max_inclusive`, returns `min_inclusive`.
    pub fn next_range_u64(&mut self, min_inclusive: u64, max_inclusive: u64) -> u64 {
        if min_inclusive >= max_inclusive {
            let _ = self.next_u64();
            return min_inclusive;
        }
        let span = max_inclusive.saturating_sub(min_inclusive);
        if span == u64::MAX {
            return self.next_u64();
        }
        min_inclusive.saturating_add(self.next_u64() % span.saturating_add(1))
    }

    /// Return `true` with probability `numerator / denominator`.
    pub fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        if denominator == 0 || numerator == 0 {
            let _ = self.next_u64();
            return false;
        }
        if numerator >= denominator {
            let _ = self.next_u64();
            return true;
        }
        (self.next_u64() % denominator) < numerator
    }
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
