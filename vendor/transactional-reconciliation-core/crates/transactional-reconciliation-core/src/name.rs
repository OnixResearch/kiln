//! Nominal identities and canonical BLAKE3 framing.

const DIGEST_BYTES: usize = 32;
const LENGTH_FRAME_BYTES: usize = 8;

/// A pure BLAKE3 identity function supplied by a consumer or test adapter.
pub trait Blake3IdentityDeriver {
    /// Hash canonical framed bytes and return the nonzero BLAKE3 identity.
    fn derive_identity(&self, framed_bytes: &[u8]) -> Result<Identity, crate::issue::CoreError>;
}

/// A nonzero BLAKE3-sized identity.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Identity([u8; DIGEST_BYTES]);

impl Identity {
    /// Admit a nonzero digest value supplied by a shell or another core.
    pub fn new(bytes: [u8; DIGEST_BYTES]) -> Result<Self, crate::issue::CoreError> {
        if bytes.iter().all(|byte| *byte == 0) {
            return Err(crate::issue::CoreError::ZeroIdentity);
        }
        Ok(Self(bytes))
    }

    /// Borrow the exact digest bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; DIGEST_BYTES] {
        &self.0
    }

    pub(crate) fn derive(
        deriver: &impl Blake3IdentityDeriver,
        domain: &[u8],
        parts: &[&[u8]],
    ) -> Result<Self, crate::issue::CoreError> {
        let mut capacity_bytes = framed_length(domain)?;
        for part in parts {
            capacity_bytes = capacity_bytes
                .checked_add(framed_length(part)?)
                .ok_or(crate::issue::CoreError::FramingOverflow)?;
        }
        let mut framed = alloc::vec::Vec::with_capacity(capacity_bytes);
        let domain_length_bytes = u64::try_from(domain.len())
            .map_err(|_| crate::issue::CoreError::FramingOverflow)?
            .to_le_bytes();
        framed.extend_from_slice(&domain_length_bytes);
        framed.extend_from_slice(domain);
        for part in parts {
            let part_length_bytes = u64::try_from(part.len())
                .map_err(|_| crate::issue::CoreError::FramingOverflow)?
                .to_le_bytes();
            framed.extend_from_slice(&part_length_bytes);
            framed.extend_from_slice(part);
        }
        debug_assert_eq!(framed.len(), capacity_bytes);
        deriver.derive_identity(&framed)
    }
}

/// A monotonic control-state revision.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Revision(u64);

impl Revision {
    /// Create a revision from an explicit shell observation.
    #[must_use]
    pub const fn observed(value: u64) -> Self {
        Self(value)
    }

    /// Compute the exact next revision.
    pub const fn successor(self) -> Result<Self, crate::issue::CoreError> {
        match self.0.checked_add(1) {
            Some(value) => Ok(Self(value)),
            None => Err(crate::issue::CoreError::RevisionOverflow),
        }
    }

    pub(crate) const fn bytes(self) -> [u8; LENGTH_FRAME_BYTES] {
        self.0.to_le_bytes()
    }
}

/// A product-owned logical operation generation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Generation(u64);

impl Generation {
    /// Create a generation from an explicit product fact.
    #[must_use]
    pub const fn observed(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn bytes(self) -> [u8; LENGTH_FRAME_BYTES] {
        self.0.to_le_bytes()
    }
}

fn framed_length(bytes: &[u8]) -> Result<usize, crate::issue::CoreError> {
    LENGTH_FRAME_BYTES
        .checked_add(bytes.len())
        .ok_or(crate::issue::CoreError::FramingOverflow)
}
