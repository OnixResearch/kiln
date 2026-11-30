//! Domain-separated content identities.

const IDENTITY_BYTE_COUNT: usize = 32;
const HEX_CHARACTER_COUNT: usize = 64;
const HEX_CHARACTERS_PER_BYTE: usize = 2;
const HEX_RADIX: usize = 16;
const HEX_BITS_PER_NIBBLE: u32 = 4;
const HEX_LOW_NIBBLE_MASK: u8 = 0x0f;
const HEX_ALPHA_OFFSET: u8 = 10;
const LENGTH_BYTE_COUNT: usize = core::mem::size_of::<u64>();

/// One BLAKE3 content identity.
#[derive(
    Clone, Copy, Debug, serde::Deserialize, Eq, Ord, PartialEq, PartialOrd, serde::Serialize,
)]
#[serde(transparent)]
pub struct Identity([u8; IDENTITY_BYTE_COUNT]);

impl Identity {
    /// Creates an identity from exact BLAKE3 digest bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; IDENTITY_BYTE_COUNT]) -> Self {
        Self(bytes)
    }

    /// Derives an identity from one domain and ordered length-framed parts.
    pub fn derive(domain: &[u8], parts: &[&[u8]]) -> Result<Self, IdentityError> {
        let domain_length_bytes =
            u64::try_from(domain.len()).map_err(|_| IdentityError::InputTooLarge)?;
        let part_count = u64::try_from(parts.len()).map_err(|_| IdentityError::InputTooLarge)?;
        let mut total_framed_bytes = LENGTH_BYTE_COUNT
            .checked_add(domain.len())
            .and_then(|total| total.checked_add(LENGTH_BYTE_COUNT))
            .ok_or(IdentityError::InputTooLarge)?;
        for part in parts {
            total_framed_bytes = total_framed_bytes
                .checked_add(LENGTH_BYTE_COUNT)
                .and_then(|total| total.checked_add(part.len()))
                .ok_or(IdentityError::InputTooLarge)?;
        }
        let mut framed = alloc::vec::Vec::with_capacity(total_framed_bytes);
        framed.extend_from_slice(&domain_length_bytes.to_le_bytes());
        framed.extend_from_slice(domain);
        framed.extend_from_slice(&part_count.to_le_bytes());
        for part in parts {
            let part_length_bytes =
                u64::try_from(part.len()).map_err(|_| IdentityError::InputTooLarge)?;
            framed.extend_from_slice(&part_length_bytes.to_le_bytes());
            framed.extend_from_slice(part);
        }
        debug_assert_eq!(framed.len(), total_framed_bytes);
        Ok(Self(*blake3::hash(&framed).as_bytes()))
    }

    /// Parses one lowercase BLAKE3 hexadecimal identity.
    pub fn from_hex(value: &str) -> Result<Self, IdentityError> {
        if value.len() != HEX_CHARACTER_COUNT {
            return Err(IdentityError::InvalidHexLength);
        }
        let mut bytes = [0_u8; IDENTITY_BYTE_COUNT];
        let source = value.as_bytes();
        for (index, byte) in bytes.iter_mut().enumerate() {
            let source_index = index
                .checked_mul(HEX_CHARACTERS_PER_BYTE)
                .ok_or(IdentityError::InputTooLarge)?;
            let high = decode_nibble(source[source_index])?;
            let low_index = source_index
                .checked_add(1)
                .ok_or(IdentityError::InputTooLarge)?;
            let low = decode_nibble(source[low_index])?;
            *byte = (high << HEX_BITS_PER_NIBBLE) | low;
        }
        Ok(Self(bytes))
    }

    /// Returns the exact identity bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; IDENTITY_BYTE_COUNT] {
        &self.0
    }

    /// Returns lowercase hexadecimal text.
    #[must_use]
    pub fn to_hex(self) -> alloc::string::String {
        const HEX: &[u8; HEX_RADIX] = b"0123456789abcdef";
        let mut output = alloc::string::String::with_capacity(HEX_CHARACTER_COUNT);
        for byte in self.0 {
            output.push(char::from(HEX[usize::from(byte >> HEX_BITS_PER_NIBBLE)]));
            output.push(char::from(HEX[usize::from(byte & HEX_LOW_NIBBLE_MASK)]));
        }
        debug_assert_eq!(output.len(), HEX_CHARACTER_COUNT);
        output
    }
}

/// Identity construction or decoding failure.
#[doc = "differential_execution_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdentityError {
    /// A length cannot be represented by the canonical frame.
    InputTooLarge,
    /// Hexadecimal text has the wrong length.
    InvalidHexLength,
    /// Hexadecimal text contains an unsupported byte.
    InvalidHexCharacter,
}

const fn decode_nibble(value: u8) -> Result<u8, IdentityError> {
    match value {
        b'0'..=b'9' => match value.checked_sub(b'0') {
            Some(digit) => Ok(digit),
            None => Err(IdentityError::InvalidHexCharacter),
        },
        b'a'..=b'f' => match value.checked_sub(b'a') {
            Some(offset) => match offset.checked_add(HEX_ALPHA_OFFSET) {
                Some(digit) => Ok(digit),
                None => Err(IdentityError::InvalidHexCharacter),
            },
            None => Err(IdentityError::InvalidHexCharacter),
        },
        _ => Err(IdentityError::InvalidHexCharacter),
    }
}
