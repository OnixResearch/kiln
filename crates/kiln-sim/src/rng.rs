//! Deterministic pseudo-random number generator and `REPRO_SEED` replay helpers
//! for chaos simulation.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Non-zero fallback seed used when a caller supplies seed `0` (which is a
/// fixed point for XorShift64).
pub const DEFAULT_FALLBACK_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// Canonical environment variable name carrying a deterministic replay seed
/// (e.g. `REPRO_SEED=0x00005eedcafe0001`).
pub const REPRO_SEED_ENV: &str = "REPRO_SEED";

/// Error returned when parsing a [`ReproSeed`] token fails.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReproSeedParseError {
    Empty,
    InvalidFormat { raw: String },
}

impl fmt::Display for ReproSeedParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("REPRO_SEED value must not be empty"),
            Self::InvalidFormat { raw } => write!(
                f,
                "invalid REPRO_SEED `{raw}` (expected 64-bit unsigned hex `0x...` or decimal)"
            ),
        }
    }
}

impl std::error::Error for ReproSeedParseError {}

/// Canonical 64-bit deterministic simulation replay seed with fixed-width
/// `0x...` hex serialization and one-line `REPRO_SEED=0x...` replay formatting.
#[derive(
    Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct ReproSeed(u64);

impl ReproSeed {
    /// Construct a [`ReproSeed`] from a raw `u64`.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Return the underlying `u64` seed value.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Construct a deterministic [`SimRng`] seeded with this [`ReproSeed`].
    #[must_use]
    pub const fn into_rng(self) -> SimRng {
        SimRng::new(self.0)
    }

    /// Parse a canonical `0x...` / `0X...` hexadecimal or decimal `u64` seed
    /// string, ignoring surrounding ASCII whitespace.
    ///
    /// # Errors
    /// Returns [`ReproSeedParseError`] if `raw` is empty, contains invalid
    /// digits, or overflows `u64`.
    pub fn parse_str(raw: &str) -> Result<Self, ReproSeedParseError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ReproSeedParseError::Empty);
        }
        let parsed = if let Some(hex_digits) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            if hex_digits.is_empty() {
                return Err(ReproSeedParseError::InvalidFormat {
                    raw: raw.to_owned(),
                });
            }
            u64::from_str_radix(hex_digits, 16)
        } else {
            trimmed.parse::<u64>()
        };
        parsed
            .map(Self)
            .map_err(|_| ReproSeedParseError::InvalidFormat {
                raw: raw.to_owned(),
            })
    }

    /// Read and parse [`REPRO_SEED_ENV`] if set and non-empty.
    ///
    /// # Errors
    /// Returns [`ReproSeedParseError`] if `REPRO_SEED` is set to a non-empty
    /// malformed value.
    pub fn try_from_env() -> Result<Option<Self>, ReproSeedParseError> {
        match std::env::var(REPRO_SEED_ENV) {
            Ok(raw) if raw.trim().is_empty() => Ok(None),
            Ok(raw) => Self::parse_str(&raw).map(Some),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(ReproSeedParseError::InvalidFormat {
                raw: String::from("<non-utf8>"),
            }),
        }
    }

    /// Resolve the replay seed from [`REPRO_SEED_ENV`] when set to a valid
    /// `0x...` hex or decimal `u64`, otherwise returning `default`.
    #[must_use]
    pub fn from_env_or(default: u64) -> Self {
        Self::try_from_env().ok().flatten().unwrap_or(Self(default))
    }

    /// Format as canonical fixed-width lowercase `0x`-prefixed 16-hex-digit token.
    #[must_use]
    pub fn to_hex_token(self) -> String {
        format!("0x{:016x}", self.0)
    }

    /// Format as canonical `REPRO_SEED=0x...` token for inclusion in DST
    /// failure messages.
    #[must_use]
    pub fn format_replay_token(self) -> String {
        format!("{REPRO_SEED_ENV}=0x{:016x}", self.0)
    }

    /// Format a canonical 1-line `REPRO_SEED=0x... cargo test ...` replay
    /// command for reproducing a DST failure.
    #[must_use]
    pub fn format_replay_command(self, package: &str, test_name: &str) -> String {
        format!(
            "{REPRO_SEED_ENV}=0x{:016x} cargo test -p {package} {test_name} -- --exact --nocapture",
            self.0
        )
    }
}

impl fmt::Display for ReproSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:016x}", self.0)
    }
}

impl FromStr for ReproSeed {
    type Err = ReproSeedParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s)
    }
}

impl From<u64> for ReproSeed {
    fn from(seed: u64) -> Self {
        Self(seed)
    }
}

impl From<ReproSeed> for u64 {
    fn from(seed: ReproSeed) -> Self {
        seed.0
    }
}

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

    /// Construct a deterministic PRNG from a [`ReproSeed`].
    #[must_use]
    pub const fn from_repro_seed(seed: ReproSeed) -> Self {
        Self::new(seed.as_u64())
    }

    /// Original seed supplied when constructing this PRNG.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Original seed as a canonical [`ReproSeed`].
    #[must_use]
    pub const fn repro_seed(&self) -> ReproSeed {
        ReproSeed::new(self.seed)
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

    /// Deterministically permute `slice` in place using Fisher-Yates shuffle.
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        let mut idx = slice.len();
        while idx > 1 {
            let pick = self.next_usize(idx);
            idx = idx.saturating_sub(1);
            slice.swap(idx, pick);
        }
    }
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repro_seed_round_trips_hex_and_decimal_tokens() {
        let seed = ReproSeed::new(0x0000_5EED_CAFE_0001);
        assert_eq!(seed.to_hex_token(), "0x00005eedcafe0001");
        assert_eq!(seed.to_string(), "0x00005eedcafe0001");
        assert_eq!(seed.format_replay_token(), "REPRO_SEED=0x00005eedcafe0001");
        assert_eq!(
            seed.format_replay_command("kiln-sim", "repro_seed_replay_smoke"),
            "REPRO_SEED=0x00005eedcafe0001 cargo test -p kiln-sim repro_seed_replay_smoke -- --exact --nocapture"
        );

        assert_eq!(ReproSeed::parse_str("0x00005eedcafe0001"), Ok(seed));
        assert_eq!(ReproSeed::parse_str("  0X5EEDCAFE0001 \n"), Ok(seed));
        assert_eq!(ReproSeed::parse_str("104375405903873"), Ok(seed));
        assert_eq!("0x00005eedcafe0001".parse::<ReproSeed>(), Ok(seed));
        assert_eq!(ReproSeed::parse_str("0x0"), Ok(ReproSeed::new(0)));
        assert_eq!(
            ReproSeed::parse_str("0xffffffffffffffff"),
            Ok(ReproSeed::new(u64::MAX))
        );
    }

    #[test]
    fn repro_seed_rejects_malformed_inputs() {
        assert_eq!(ReproSeed::parse_str(""), Err(ReproSeedParseError::Empty));
        assert_eq!(
            ReproSeed::parse_str("   \t\n"),
            Err(ReproSeedParseError::Empty)
        );
        assert!(matches!(
            ReproSeed::parse_str("0x"),
            Err(ReproSeedParseError::InvalidFormat { .. })
        ));
        assert!(matches!(
            ReproSeed::parse_str("0xzzzz"),
            Err(ReproSeedParseError::InvalidFormat { .. })
        ));
        assert!(matches!(
            ReproSeed::parse_str("-42"),
            Err(ReproSeedParseError::InvalidFormat { .. })
        ));
        assert!(matches!(
            ReproSeed::parse_str("0x10000000000000000"),
            Err(ReproSeedParseError::InvalidFormat { .. })
        ));
    }

    #[test]
    fn sim_rng_shuffle_is_deterministic_per_repro_seed() {
        let seed = ReproSeed::new(0xA11C_E000_0000_0042);
        let mut a: Vec<usize> = (0..16).collect();
        let mut b: Vec<usize> = (0..16).collect();
        let mut rng_a = seed.into_rng();
        let mut rng_b = SimRng::from_repro_seed(seed);
        assert_eq!(rng_a.repro_seed(), seed);
        rng_a.shuffle(&mut a);
        rng_b.shuffle(&mut b);
        assert_eq!(a, b);
        assert_ne!(a, (0..16).collect::<Vec<usize>>());
    }
}
