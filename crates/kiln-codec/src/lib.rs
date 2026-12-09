#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]

use preserves::PackedWriter;
use serde::Serialize;
use std::fmt::{Display, Formatter};

use kiln_types::ContentId;

pub const PACKED_PRESERVES_PROFILE: &str = "kiln.packed-preserves.v1";
pub const DEFAULT_MAX_CANONICAL_BYTES: usize = 4 * 1024 * 1024;

const VERSION_MARKERS: &[&str] = &[":v", ".v", "-v"];
const SECRET_DOMAIN_MARKERS: &[&str] = &[
    "credential",
    "kdf",
    "password",
    "secret",
    "signature",
    "vault",
];
const PAYLOAD_TAG: &[u8] = b"payload";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodecError {
    BoundExceeded,
    Encode(String),
    InvalidIdentity,
}

impl Display for CodecError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BoundExceeded => formatter
                .write_str("canonical packed Preserves output exceeds its named byte bound"),
            Self::Encode(message) => {
                write!(formatter, "packed Preserves encoding failed: {message}")
            }
            Self::InvalidIdentity => formatter.write_str("BLAKE3 identity construction failed"),
        }
    }
}

impl std::error::Error for CodecError {}

pub fn encode_packed<T: Serialize>(value: &T, max_bytes: usize) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Vec::new();
    {
        let mut writer = PackedWriter::new(&mut bytes);
        value
            .serialize(&mut preserves::serde::ser::Serializer::new(&mut writer))
            .map_err(|error| CodecError::Encode(error.to_string()))?;
    }
    if bytes.len() > max_bytes {
        return Err(CodecError::BoundExceeded);
    }
    Ok(bytes)
}

pub fn identity_from_bytes(bytes: &[u8]) -> Result<ContentId, CodecError> {
    ContentId::from_blake3_hex(blake3::hash(bytes).to_hex().to_string())
        .map_err(|_| CodecError::InvalidIdentity)
}

pub fn encode_and_identify<T: Serialize>(
    value: &T,
    max_bytes: usize,
) -> Result<(Vec<u8>, ContentId), CodecError> {
    let bytes = encode_packed(value, max_bytes)?;
    let identity = identity_from_bytes(&bytes)?;
    Ok((bytes, identity))
}

/// Validate a versioned, non-secret content-identity domain and derive a
/// domain-separated BLAKE3 identity using the `lattice-tagged-le.v1` framing
/// (`domain || "payload" || u64_le(bytes.len()) || bytes`).
// r[impl kiln.eco.core.schema_identity.blake3]
pub fn identify_tagged_bytes(domain: &str, bytes: &[u8]) -> Result<ContentId, CodecError> {
    let domain = validate_identity_domain(domain)?;
    let byte_len = u64::try_from(bytes.len()).map_err(|_| CodecError::InvalidIdentity)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(PAYLOAD_TAG);
    hasher.update(&byte_len.to_le_bytes());
    hasher.update(bytes);
    ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
        .map_err(|_| CodecError::InvalidIdentity)
}

/// Encode `value` into bounded packed Preserves bytes and derive a
/// domain-separated BLAKE3 identity.
// r[impl kiln.eco.core.schema_identity.blake3]
pub fn encode_and_identify_tagged<T: Serialize>(
    domain: &str,
    value: &T,
    max_bytes: usize,
) -> Result<(Vec<u8>, ContentId), CodecError> {
    let bytes = encode_packed(value, max_bytes)?;
    let identity = identify_tagged_bytes(domain, &bytes)?;
    Ok((bytes, identity))
}

fn validate_identity_domain(raw: &str) -> Result<&str, CodecError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !has_version_suffix(trimmed) {
        return Err(CodecError::InvalidIdentity);
    }
    let lowered = trimmed.to_ascii_lowercase();
    if SECRET_DOMAIN_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
    {
        return Err(CodecError::InvalidIdentity);
    }
    Ok(trimmed)
}

fn has_version_suffix(value: &str) -> bool {
    VERSION_MARKERS.iter().any(|marker| {
        value.rsplit_once(marker).is_some_and(|(_, suffix)| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
    })
}

#[cfg(test)]
mod tests {
    use serde::Serialize;

    use super::*;

    const TEST_BOUND: usize = 1024;
    const TOO_SMALL_BOUND: usize = 1;

    // Pinned golden digests for raw and domain-tagged BLAKE3 framing (verified with `b3sum`).
    const GOLDEN_EMPTY_BYTES_DIGEST: &str =
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    const GOLDEN_RAW_PAYLOAD_DIGEST: &str =
        "5c3e7ebef902e10b4918804d07c4ee7a5c6a40de57a2a84a6f6c3f0f10925e0c";
    const GOLDEN_TAGGED_PAYLOAD_DIGEST: &str =
        "c912d0d9dcded65bf651eaf6f02dab637b0cbebb7c521182f695cceb8775665e";

    #[derive(Serialize)]
    struct Fixture<'a> {
        kind: &'a str,
        value: u64,
    }

    #[test]
    fn equal_values_have_equal_packed_identity() {
        let fixture = Fixture {
            kind: "run",
            value: 1,
        };
        let first = encode_and_identify(&fixture, TEST_BOUND);
        let second = encode_and_identify(&fixture, TEST_BOUND);
        assert_eq!(first, second);
    }

    #[test]
    fn rejects_output_above_bound() {
        let fixture = Fixture {
            kind: "run",
            value: 1,
        };
        assert_eq!(
            encode_packed(&fixture, TOO_SMALL_BOUND),
            Err(CodecError::BoundExceeded)
        );
    }

    #[test]
    fn raw_identity_matches_golden_blake3_vectors() {
        let empty = identity_from_bytes(b"");
        assert_eq!(
            empty.as_ref().map(ContentId::as_str),
            Ok(GOLDEN_EMPTY_BYTES_DIGEST)
        );
        let payload = identity_from_bytes(b"kiln-golden-payload");
        assert_eq!(
            payload.as_ref().map(ContentId::as_str),
            Ok(GOLDEN_RAW_PAYLOAD_DIGEST)
        );

        let fixture = Fixture {
            kind: "run",
            value: 1,
        };
        let encoded = encode_and_identify(&fixture, TEST_BOUND);
        assert!(encoded.is_ok());
        if let Ok((bytes, identity)) = encoded {
            let expected = blake3::hash(&bytes).to_hex().to_string();
            assert_eq!(identity.as_str(), expected.as_str());
        }
    }

    #[test]
    fn tagged_identity_matches_lattice_tagged_le_v1_and_separates_domains() {
        let payload = b"kiln-golden-payload";
        let tagged = identify_tagged_bytes(PACKED_PRESERVES_PROFILE, payload);
        let trimmed = identify_tagged_bytes("  kiln.packed-preserves.v1  ", payload);
        assert_eq!(tagged, trimmed);
        assert_eq!(
            tagged.as_ref().map(ContentId::as_str),
            Ok(GOLDEN_TAGGED_PAYLOAD_DIGEST)
        );

        let other_domain = identify_tagged_bytes("kiln.packed-preserves.v2", payload);
        assert!(other_domain.is_ok());
        assert_ne!(tagged, other_domain);
        assert_ne!(
            tagged.as_ref().map(ContentId::as_str),
            Ok(GOLDEN_RAW_PAYLOAD_DIGEST)
        );

        let fixture = Fixture {
            kind: "run",
            value: 1,
        };
        let raw = encode_and_identify(&fixture, TEST_BOUND);
        let framed = encode_and_identify_tagged(PACKED_PRESERVES_PROFILE, &fixture, TEST_BOUND);
        assert!(raw.is_ok());
        assert!(framed.is_ok());
        if let (Ok((raw_bytes, raw_id)), Ok((framed_bytes, framed_id))) = (raw, framed) {
            assert_eq!(raw_bytes, framed_bytes);
            assert_ne!(raw_id, framed_id);
        }
    }

    #[test]
    fn tagged_identity_rejects_empty_unversioned_and_secret_domains() {
        for invalid in [
            "",
            "   ",
            "kiln.packed-preserves",
            "kiln.packed-preserves.v",
            "kiln.packed-preserves.v1a",
            "kiln.secret.v1",
            "kiln.PASSWORD-v2",
            "kiln.vault:v1",
            "kiln.credential.v1",
            "kiln.signature.v1",
            "kiln.kdf.v1",
        ] {
            assert_eq!(
                identify_tagged_bytes(invalid, b"data"),
                Err(CodecError::InvalidIdentity),
                "domain {invalid:?} must fail closed"
            );
        }
    }
}
