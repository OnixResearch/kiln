//! Canonical BLAKE3 identity framing.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

const IDENTITY_DOMAIN: &[u8] = b"bounded-observability.identity.v1";
const LENGTH_BYTES: usize = core::mem::size_of::<u64>();
const HEX_RADIX: usize = 16;
const HEX_DIGITS_PER_BYTE: usize = 2;
const HEX_DIGITS: &[u8; HEX_RADIX] = b"0123456789abcdef";

/// Identity construction failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityError {
    /// The identity domain was empty.
    EmptyDomain,
    /// Input length did not fit the canonical `u64` frame.
    LengthOverflow,
}

/// A canonical BLAKE3 identity.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Identity([u8; blake3::OUT_LEN]);

impl Identity {
    /// Derives an identity from a domain and length-framed parts.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError`] for an empty domain or an unrepresentable
    /// input length.
    pub fn derive(domain: &str, parts: &[&[u8]]) -> Result<Self, IdentityError> {
        if domain.is_empty() {
            return Err(IdentityError::EmptyDomain);
        }
        let mut hasher = blake3::Hasher::new();
        update_part(&mut hasher, IDENTITY_DOMAIN)?;
        update_part(&mut hasher, domain.as_bytes())?;
        for part in parts {
            update_part(&mut hasher, part)?;
        }
        Ok(Self(*hasher.finalize().as_bytes()))
    }

    /// Returns the raw identity bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; blake3::OUT_LEN] {
        &self.0
    }

    /// Returns lowercase hexadecimal text.
    #[must_use]
    pub fn to_hex(&self) -> alloc::string::String {
        let output_bytes = blake3::OUT_LEN.saturating_mul(HEX_DIGITS_PER_BYTE);
        let mut output = alloc::string::String::with_capacity(output_bytes);
        for byte in self.0 {
            let high = usize::from(byte) / HEX_RADIX;
            let low = usize::from(byte) % HEX_RADIX;
            output.push(char::from(HEX_DIGITS[high]));
            output.push(char::from(HEX_DIGITS[low]));
        }
        output
    }
}

impl core::fmt::Display for Identity {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.to_hex().as_str())
    }
}

fn update_part(hasher: &mut blake3::Hasher, part: &[u8]) -> Result<(), IdentityError> {
    let length_bytes = u64::try_from(part.len()).map_err(|_| IdentityError::LengthOverflow)?;
    hasher.update(&length_bytes.to_le_bytes()[..LENGTH_BYTES]);
    hasher.update(part);
    Ok(())
}
