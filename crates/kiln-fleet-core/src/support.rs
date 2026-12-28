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
    kiln_impl_core::push_length_prefixed_str(
        bytes,
        value,
        "fleet_encoding",
        field,
        "fleet identity input exceeds the encoding bound",
    )
}

pub(crate) use kiln_impl_core::content_identity;

pub(crate) fn encode_timestamped_identity(
    fields: &[&str],
    timestamp_ms: u64,
    field: &str,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    for value in fields {
        push_field(&mut bytes, value, field)?;
    }
    bytes.extend_from_slice(&timestamp_ms.to_be_bytes());
    content_identity(&bytes)
}

pub(crate) fn sanitize_control_bounded(trimmed: &str, max_bytes: usize) -> alloc::string::String {
    let mut clean = alloc::string::String::new();
    for ch in trimmed
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
    {
        if clean.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        clean.push(ch);
    }
    clean
}

pub(crate) use kiln_types::is_lowercase_commit_hex;

/// Bounded single-line text: non-empty, within `maximum` bytes, no control
/// characters and no surrounding whitespace.
pub(crate) fn bounded_line(value: &str, maximum: usize) -> bool {
    crate::types::bounded_line(value, maximum)
}

/// Bounded token: ASCII, no whitespace or control characters.
pub(crate) use kiln_types::bounded_ascii_token as bounded_token;

pub(crate) use kiln_impl_core::refusal;

/// Constant-time byte slice equality comparison.
#[must_use]
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff: u8 = zero_u8();
    for (&lhs, &rhs) in left.iter().zip(right.iter()) {
        diff |= lhs ^ rhs;
    }
    core::hint::black_box(diff) == 0
}

/// First `count` characters of an identity, for human-facing labels.
pub(crate) fn short(identity: &crate::types::ContentId, count: usize) -> &str {
    identity.as_str().get(..count).unwrap_or(identity.as_str())
}
