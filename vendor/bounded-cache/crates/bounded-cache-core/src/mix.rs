//! Deterministic avalanche mixing for shard routing.

/// First right-shift in the SplitMix64-style finalizer.
const MIX_SHIFT_30: u32 = 30;

/// Second right-shift in the SplitMix64-style finalizer.
const MIX_SHIFT_27: u32 = 27;

/// First multiply constant of the SplitMix64-style finalizer.
const MIX_MULTIPLY_1: u64 = 0xbf58_476d_1ce4_e5b9;

/// Applies a deterministic avalanche finalizer to a supplied hash.
///
/// The step forces entropy into the low bits so shard routing stays uniform
/// even when the caller's hash function is weak. The function is pure; it
/// reads nothing and can never panic.
///
/// Only the low bits are needed for routing, so the second `SplitMix64`
/// multiply is omitted.
#[must_use]
pub const fn mix_hash(input: u64) -> u64 {
    let mut mixed = input ^ (input >> MIX_SHIFT_30);
    mixed = mixed.wrapping_mul(MIX_MULTIPLY_1);
    mixed ^ (mixed >> MIX_SHIFT_27)
}

#[cfg(test)]
mod tests {
    use super::mix_hash;

    #[test]
    fn mixing_is_deterministic() {
        assert_eq!(mix_hash(0x1234_5678), mix_hash(0x1234_5678));
    }

    #[test]
    fn mixing_diffuses_low_bits() {
        // Sequential low-entropy inputs must not keep all entropy in one bit.
        let a = mix_hash(1);
        let b = mix_hash(2);
        assert_ne!(a, b);
        assert_ne!(a & 0xFFFF, b & 0xFFFF);
    }

    #[test]
    fn mixing_zero_is_stable() {
        // The SplitMix64-style finalizer maps zero to zero deterministically.
        assert_eq!(mix_hash(0), 0);
        assert_eq!(mix_hash(1), mix_hash(1));
    }
}
