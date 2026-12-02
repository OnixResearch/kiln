/// Append one length-prefixed (`u32` big-endian) byte slice for collision-free hashing.
pub fn push_framed_bytes(
    buffer: &mut impl core::iter::Extend<u8>,
    value: &[u8],
    field: &'static str,
) -> crate::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        crate::Diagnostic::new(
            "encoding_bound_exceeded",
            field,
            "framed input exceeds u32 byte length bound",
        )
    })?;
    buffer.extend(length.to_be_bytes());
    buffer.extend(value.iter().copied());
    Ok(())
}

/// Encode a domain-separated, length-prefixed byte buffer ready for deterministic BLAKE3 hashing.
///
/// Rejects an empty `domain` so callers cannot accidentally produce unseparated digests.
pub fn encode_framed_parts(
    domain: &[u8],
    parts: &[&[u8]],
) -> crate::CoreResult<alloc::vec::Vec<u8>> {
    if domain.is_empty() {
        return Err(crate::Diagnostic::new(
            "empty_domain",
            "domain",
            "framing domain tag must not be empty",
        ));
    }
    let total_capacity =
        domain
            .len()
            .saturating_add(4)
            .saturating_add(parts.iter().fold(0_usize, |acc, part| {
                acc.saturating_add(part.len().saturating_add(4))
            }));
    let mut buffer = alloc::vec::Vec::with_capacity(total_capacity);
    push_framed_bytes(&mut buffer, domain, "domain")?;
    for part in parts {
        push_framed_bytes(&mut buffer, part, "part")?;
    }
    Ok(buffer)
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ContentId(crate::BoundedText);

impl ContentId {
    pub fn from_blake3_hex(value: impl Into<alloc::string::String>) -> crate::CoreResult<Self> {
        let text = crate::BoundedText::new(value, crate::BLAKE3_HEX_BYTES, "content_id")?;
        if text.as_str().len() != crate::BLAKE3_HEX_BYTES {
            return Err(crate::Diagnostic::new(
                "invalid_blake3_length",
                "content_id",
                "BLAKE3 identity must have 64 hexadecimal characters",
            ));
        }
        if !text.as_str().bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(crate::Diagnostic::new(
                "invalid_blake3_hex",
                "content_id",
                "BLAKE3 identity must be hexadecimal",
            ));
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Revalidate an identity that may have arrived through serde.
    pub fn validate(&self) -> crate::CoreResult<()> {
        if self.0.as_str().len() != crate::BLAKE3_HEX_BYTES
            || !self.0.as_str().bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(crate::Diagnostic::new(
                "invalid_blake3_identity",
                "content_id",
                "BLAKE3 identity must be 64 hexadecimal characters",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct Alias(crate::BoundedText);

impl Alias {
    pub fn new(value: impl Into<alloc::string::String>) -> crate::CoreResult<Self> {
        crate::BoundedText::new(value, crate::DEFAULT_MAX_ALIAS_BYTES, "alias").map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct ExternalRef {
    pub contract_version: u16,
    pub provider_namespace: crate::BoundedText,
    pub native_kind: crate::BoundedText,
    pub native_id: crate::BoundedText,
}

impl ExternalRef {
    pub fn new(namespace: &str, native_kind: &str, native_id: &str) -> crate::CoreResult<Self> {
        Ok(Self {
            contract_version: crate::CONTRACT_VERSION_V1,
            provider_namespace: crate::BoundedText::new(
                crate::scalars::into_owned_string(namespace),
                crate::DEFAULT_MAX_ID_BYTES,
                "provider_namespace",
            )?,
            native_kind: crate::BoundedText::new(
                crate::scalars::into_owned_string(native_kind),
                crate::DEFAULT_MAX_ID_BYTES,
                "native_kind",
            )?,
            native_id: crate::BoundedText::new(
                crate::scalars::into_owned_string(native_id),
                crate::DEFAULT_MAX_ID_BYTES,
                "native_id",
            )?,
        })
    }

    pub fn validate(&self) -> crate::CoreResult<()> {
        if self.contract_version != crate::CONTRACT_VERSION_V1 {
            return Err(crate::Diagnostic::new(
                "unsupported_version",
                "external_ref.contract_version",
                "external reference version is unsupported",
            ));
        }
        if !self.provider_namespace.bounded(crate::DEFAULT_MAX_ID_BYTES)
            || !self.native_kind.bounded(crate::DEFAULT_MAX_ID_BYTES)
            || !self.native_id.bounded(crate::DEFAULT_MAX_ID_BYTES)
        {
            return Err(crate::Diagnostic::new(
                "invalid_external_ref",
                "external_ref",
                "external reference fields are empty, oversized or contain control characters",
            ));
        }
        Ok(())
    }
}
