use alloc::string::ToString;

pub(crate) const fn none<T>() -> Option<T> {
    None
}

pub(crate) const fn vec<T>() -> alloc::vec::Vec<T> {
    alloc::vec::Vec::new()
}

pub(crate) const fn set<T>() -> alloc::collections::BTreeSet<T> {
    alloc::collections::BTreeSet::new()
}

pub(crate) const fn map<K, V>() -> alloc::collections::BTreeMap<K, V> {
    alloc::collections::BTreeMap::new()
}

pub(crate) const fn false_flag() -> bool {
    false
}

pub(crate) const fn true_flag() -> bool {
    true
}

pub(crate) const fn zero_u8() -> u8 {
    0
}

pub(crate) const fn zero_u16() -> u16 {
    0
}

pub(crate) const fn zero_u32() -> u32 {
    0
}

pub(crate) const fn zero_u64() -> u64 {
    0
}

pub(crate) const fn empty_string() -> alloc::string::String {
    alloc::string::String::new()
}

/// Append one length-prefixed field, as the implementation identities do.
pub(crate) fn push_field(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
    field: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        crate::types::Diagnostic::new(
            "fleet_encoding",
            field,
            "fleet identity input exceeds the encoding bound",
        )
    })?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

pub(crate) fn content_identity(bytes: &[u8]) -> crate::types::CoreResult<crate::types::ContentId> {
    crate::types::ContentId::from_blake3_hex(blake3::hash(bytes).to_hex().to_string())
}

/// Bounded single-line text: non-empty, within `maximum` bytes, no control
/// characters and no surrounding whitespace.
pub(crate) fn bounded_line(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

/// Bounded token: ASCII, no whitespace or control characters.
pub(crate) fn bounded_token(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

/// First `count` characters of an identity, for human-facing labels.
pub(crate) fn short(identity: &crate::types::ContentId, count: usize) -> &str {
    identity.as_str().get(..count).unwrap_or(identity.as_str())
}
