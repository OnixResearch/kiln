//! Canonical lowercase hex encoding/decoding and BLAKE3-256 digest helpers.

use alloc::string::String;

/// Canonical lowercase hex length of a 32-byte BLAKE3 / Ed25519 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Returns `true` iff `value` is a canonical lowercase 64-character hex BLAKE3 digest.
#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Decode a single lowercase ASCII hex nibble (`0-9`, `a-f`).
#[must_use]
pub const fn hex_nibble_lower(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn decode_hex_fixed_lower<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let expected_len = N.checked_mul(2)?;
    if hex.len() != expected_len {
        return None;
    }
    let mut out = [0u8; N];
    let bytes = hex.as_bytes();
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi_idx = idx.checked_mul(2)?;
        let lo_idx = hi_idx.checked_add(1)?;
        let hi = hex_nibble_lower(*bytes.get(hi_idx)?)?;
        let lo = hex_nibble_lower(*bytes.get(lo_idx)?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

/// Decode a canonical 64-character lowercase hex string into 32 raw bytes.
#[must_use]
pub fn decode_hex_32_lower(hex: &str) -> Option<[u8; 32]> {
    decode_hex_fixed_lower::<32>(hex)
}

/// Decode a canonical 128-character lowercase hex string into 64 raw bytes
/// (e.g., an Ed25519 signature).
#[must_use]
pub fn decode_hex_64_lower(hex: &str) -> Option<[u8; 64]> {
    decode_hex_fixed_lower::<64>(hex)
}

/// Encode raw bytes as canonical lowercase hex.
#[must_use]
pub fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let cap = bytes.len().saturating_mul(2);
    let mut out = String::with_capacity(cap);
    for &byte in bytes {
        let hi = usize::from(byte >> 4);
        let lo = usize::from(byte & 0x0f);
        if let Some(&c) = HEX.get(hi)
            && out.len() < cap
        {
            out.push(char::from(c));
        }
        if let Some(&c) = HEX.get(lo)
            && out.len() < cap
        {
            out.push(char::from(c));
        }
    }
    out
}

/// Compute the canonical lowercase 64-hex BLAKE3-256 digest of `input`.
#[must_use]
pub fn blake3_hash_hex(input: &[u8]) -> String {
    encode_hex_lower(blake3::hash(input).as_bytes())
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn canonical_blake3_hex_accepts_only_lowercase_64_hex() {
        let valid = "0123456789abcdef".repeat(4);
        assert!(is_canonical_blake3_hex(&valid));
        assert!(!is_canonical_blake3_hex(&valid.to_uppercase()));
        assert!(!is_canonical_blake3_hex("short"));
        assert!(!is_canonical_blake3_hex(&format!("{valid}0")));
        assert!(!is_canonical_blake3_hex(&"g".repeat(BLAKE3_HEX_LEN)));
    }

    #[test]
    fn hex_nibble_lower_rejects_uppercase_and_non_hex() {
        assert_eq!(hex_nibble_lower(b'0'), Some(0));
        assert_eq!(hex_nibble_lower(b'9'), Some(9));
        assert_eq!(hex_nibble_lower(b'a'), Some(10));
        assert_eq!(hex_nibble_lower(b'f'), Some(15));
        assert_eq!(hex_nibble_lower(b'A'), None);
        assert_eq!(hex_nibble_lower(b'F'), None);
        assert_eq!(hex_nibble_lower(b'g'), None);
        assert_eq!(hex_nibble_lower(b'/'), None);
    }

    #[test]
    fn encode_and_decode_32_and_64_roundtrip() {
        let mut raw32 = [0u8; 32];
        for (i, slot) in raw32.iter_mut().enumerate() {
            if let Ok(b) = u8::try_from(i.saturating_mul(7)) {
                *slot = b;
            }
        }
        let hex32 = encode_hex_lower(&raw32);
        assert_eq!(hex32.len(), BLAKE3_HEX_LEN);
        assert!(is_canonical_blake3_hex(&hex32));
        assert_eq!(decode_hex_32_lower(&hex32), Some(raw32));
        assert_eq!(decode_hex_32_lower(&hex32.to_uppercase()), None);
        assert_eq!(decode_hex_32_lower("abcd"), None);

        let raw64 = [0xab_u8; 64];
        let hex64 = encode_hex_lower(&raw64);
        assert_eq!(hex64.len(), 128);
        assert_eq!(decode_hex_64_lower(&hex64), Some(raw64));
        assert_eq!(decode_hex_64_lower(&hex64.to_uppercase()), None);
    }

    #[test]
    fn blake3_hash_hex_matches_official_test_vectors() {
        assert_eq!(
            blake3_hash_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            blake3_hash_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        let seq = |n: usize| -> Vec<u8> {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                let rem = i.checked_rem(251).unwrap_or(0);
                if let Ok(b) = u8::try_from(rem)
                    && out.len() < n
                {
                    out.push(b);
                }
            }
            out
        };
        assert_eq!(
            blake3_hash_hex(&seq(1024)),
            "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7"
        );
        assert_eq!(
            blake3_hash_hex(&seq(1025)),
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"
        );
        assert_eq!(
            blake3_hash_hex(&seq(2048)),
            "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a"
        );
        assert_eq!(
            blake3_hash_hex(&seq(2049)),
            "5f4d72f40d7a5f82b15ca2b2e44b1de3c2ef86c426c95c1af0b6879522563030"
        );
    }
}
