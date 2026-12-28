#[allow(
    non_trait_imports,
    reason = "bounded digest text output; owner: bounded-http"
)]
use alloc::string::String;

const DIGEST_LENGTH_BYTES: usize = 32;
const HEX_RADIX_DIGITS: usize = 16;
const HEX_DIGITS: &[u8; HEX_RADIX_DIGITS] = b"0123456789abcdef";
const LENGTH_BYTES: usize = 16;
const HEX_OUTPUT_MULTIPLIER: usize = 2;
const NIBBLE_BITS: u32 = 4;
const NIBBLE_MASK: u8 = 0x0f;

macro_rules! identity_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name([u8; DIGEST_LENGTH_BYTES]);

        impl $name {
            pub(crate) const fn from_bytes(bytes: [u8; DIGEST_LENGTH_BYTES]) -> Self {
                Self(bytes)
            }

            /// Returns the raw BLAKE3 digest bytes.
            #[must_use]
            pub const fn as_bytes(&self) -> &[u8; DIGEST_LENGTH_BYTES] {
                &self.0
            }

            /// Returns the lowercase hexadecimal digest.
            #[must_use]
            pub fn to_hex(&self) -> String {
                digest_hex(&self.0)
            }
        }
    };
}

identity_type!(BodyIdentity, "The BLAKE3 identity of admitted body bytes.");
identity_type!(
    RequestIdentity,
    "The BLAKE3 identity of one complete canonical request and profile."
);
identity_type!(
    ReceiptIdentity,
    "The BLAKE3 identity of one metadata-only transport receipt."
);

pub(crate) struct IdentityHasher(blake3::Hasher);

impl IdentityHasher {
    #[allow(
        concrete_construction_in_core,
        reason = "BLAKE3 is the repository-owned deterministic identity mechanism; owner: bounded-http"
    )]
    pub(crate) fn new(domain: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new();
        frame(&mut hasher, b"domain", domain);
        Self(hasher)
    }

    #[allow(
        mutating_input_in_pure,
        reason = "local hasher mutation cannot escape deterministic identity projection; owner: bounded-http"
    )]
    pub(crate) fn text(&mut self, tag: &[u8], value: &str) {
        frame(&mut self.0, tag, value.as_bytes());
    }

    #[allow(
        mutating_input_in_pure,
        reason = "local hasher mutation cannot escape deterministic identity projection; owner: bounded-http"
    )]
    pub(crate) fn bytes(&mut self, tag: &[u8], value: &[u8]) {
        frame(&mut self.0, tag, value);
    }

    #[allow(
        mutating_input_in_pure,
        reason = "local hasher mutation cannot escape deterministic identity projection; owner: bounded-http"
    )]
    pub(crate) fn number(&mut self, tag: &[u8], value: u64) {
        frame(&mut self.0, tag, &value.to_le_bytes());
    }

    #[allow(
        mutating_input_in_pure,
        reason = "local hasher mutation cannot escape deterministic identity projection; owner: bounded-http"
    )]
    pub(crate) fn boolean(&mut self, tag: &[u8], value: bool) {
        let encoded = if value { [1_u8] } else { [0_u8] };
        frame(&mut self.0, tag, &encoded);
    }

    pub(crate) fn finish(self) -> [u8; DIGEST_LENGTH_BYTES] {
        *self.0.finalize().as_bytes()
    }
}

pub(crate) fn body_identity(bytes: &[u8]) -> BodyIdentity {
    let mut hasher = IdentityHasher::new(b"onix.bounded-http.body.v1");
    hasher.bytes(b"body", bytes);
    BodyIdentity::from_bytes(hasher.finish())
}

#[allow(
    mutating_input_in_pure,
    reason = "local hasher mutation cannot escape deterministic framing; owner: bounded-http"
)]
fn frame(hasher: &mut blake3::Hasher, tag: &[u8], value: &[u8]) {
    let tag_length_bytes = tag.len() as u128;
    let value_length_bytes = value.len() as u128;
    hasher.update(&tag_length_bytes.to_le_bytes());
    hasher.update(tag);
    hasher.update(&value_length_bytes.to_le_bytes());
    hasher.update(value);
    debug_assert_eq!(tag_length_bytes.to_le_bytes().len(), LENGTH_BYTES);
}

fn digest_hex(digest: &[u8; DIGEST_LENGTH_BYTES]) -> String {
    let mut output =
        String::with_capacity(DIGEST_LENGTH_BYTES.saturating_mul(HEX_OUTPUT_MULTIPLIER));
    for byte in digest {
        let high = usize::from(byte >> NIBBLE_BITS);
        let low = usize::from(byte & NIBBLE_MASK);
        output.push(char::from(HEX_DIGITS[high]));
        output.push(char::from(HEX_DIGITS[low]));
    }
    output
}
