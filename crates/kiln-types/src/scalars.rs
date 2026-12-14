use alloc::string::ToString;

mod sealed {
    pub trait Sealed {
        fn within_len(self, len: usize) -> bool;
        fn equals_u16(self, value: u16) -> bool;
        fn index_slice<T>(self, slice: &[T]) -> Option<&T>;
        fn index_slice_mut<T>(self, slice: &mut [T]) -> Option<&mut T>;
        fn char_cutoff(self, value: &str) -> Option<usize>;
    }
}

/// Cross-platform length bound accepted by Kiln validation helpers.
pub trait ByteBound: sealed::Sealed + Copy {}

impl sealed::Sealed for usize {
    fn within_len(self, len: usize) -> bool {
        len <= self
    }

    fn equals_u16(self, value: u16) -> bool {
        self == usize::from(value)
    }

    fn index_slice<T>(self, slice: &[T]) -> Option<&T> {
        slice.get(self)
    }

    fn index_slice_mut<T>(self, slice: &mut [T]) -> Option<&mut T> {
        slice.get_mut(self)
    }

    fn char_cutoff(self, value: &str) -> Option<usize> {
        value.char_indices().nth(self).map(|(idx, _)| idx)
    }
}

impl ByteBound for usize {}

/// Return `true` when `bound` is at least `1`.
#[must_use]
pub fn is_nonzero_bound(bound: impl ByteBound) -> bool {
    bound.within_len(1)
}

/// Return `true` when `bound` equals `value`.
#[must_use]
pub fn bound_equals_u16(bound: impl ByteBound, value: u16) -> bool {
    bound.equals_u16(value)
}

/// Borrow the element of `slice` at `index` if in bounds.
#[must_use]
pub fn slice_get<T>(slice: &[T], index: impl ByteBound) -> Option<&T> {
    index.index_slice(slice)
}

/// Mutably borrow the element of `slice` at `index` if in bounds.
#[must_use]
pub fn slice_get_mut<T>(slice: &mut [T], index: impl ByteBound) -> Option<&mut T> {
    index.index_slice_mut(slice)
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct BoundedText(alloc::string::String);

impl BoundedText {
    pub fn new(
        value: impl Into<alloc::string::String>,
        max_bytes: impl ByteBound,
        field: &'static str,
    ) -> crate::CoreResult<Self> {
        let value = value.into();
        if value.is_empty() {
            return Err(crate::Diagnostic::new(
                "empty",
                field,
                "value must not be empty",
            ));
        }
        if !max_bytes.within_len(value.len()) {
            return Err(crate::Diagnostic::new(
                "bound_exceeded",
                field,
                "value exceeds its named byte bound",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return `true` when the text is non-empty, within `max_bytes`, and free of control characters.
    #[must_use]
    pub fn is_valid(&self, max_bytes: impl ByteBound) -> bool {
        self.bounded(max_bytes)
    }

    pub(crate) fn bounded(&self, max_bytes: impl ByteBound) -> bool {
        bounded_text(&self.0, max_bytes)
    }
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and free of control characters.
#[must_use]
pub fn bounded_text(value: &str, max_bytes: impl ByteBound) -> bool {
    !value.is_empty() && max_bytes.within_len(value.len()) && !value.chars().any(char::is_control)
}

/// Return `true` when `value` contains non-whitespace text, fits within `max_bytes`,
/// and is free of control characters.
#[must_use]
pub fn bounded_nonblank_text(value: &str, max_bytes: impl ByteBound) -> bool {
    !value.trim().is_empty() && bounded_text(value, max_bytes)
}

/// Return `true` when `value` is non-empty, within `max_bytes`, trimmed of leading
/// and trailing whitespace, and free of control characters.
#[must_use]
pub fn bounded_line(value: &str, max_bytes: impl ByteBound) -> bool {
    bounded_text(value, max_bytes) && value.trim() == value
}

fn validate_bounded_with(
    value: &str,
    max_bytes: impl ByteBound,
    field: &'static str,
    valid: bool,
    invalid_code: &'static str,
    invalid_message: &'static str,
) -> crate::CoreResult<()> {
    if value.is_empty() {
        return Err(crate::Diagnostic::new(
            "empty",
            field,
            "value must not be empty",
        ));
    }
    if !max_bytes.within_len(value.len()) {
        return Err(crate::Diagnostic::new(
            "bound_exceeded",
            field,
            "value exceeds its named byte bound",
        ));
    }
    if !valid {
        return Err(crate::Diagnostic::new(invalid_code, field, invalid_message));
    }
    Ok(())
}

/// Validate that `value` satisfies [`bounded_line`], returning a structured [`crate::Diagnostic`] on failure.
pub fn validate_bounded_line(
    value: &str,
    max_bytes: impl ByteBound,
    field: &'static str,
) -> crate::CoreResult<()> {
    validate_bounded_with(
        value,
        max_bytes,
        field,
        value.trim() == value && !value.chars().any(char::is_control),
        "invalid_line",
        "value must not contain control characters or surrounding whitespace",
    )
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and composed solely
/// of ASCII graphic characters (no whitespace, control characters, or non-ASCII bytes).
#[must_use]
pub fn bounded_ascii_token(value: &str, max_bytes: impl ByteBound) -> bool {
    !value.is_empty()
        && max_bytes.within_len(value.len())
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and composed solely
/// of printable ASCII bytes (`0x20..=0x7E`, i.e. space through `~`).
#[must_use]
pub fn bounded_printable_ascii(value: &str, max_bytes: impl ByteBound) -> bool {
    !value.is_empty()
        && max_bytes.within_len(value.len())
        && value.bytes().all(|byte| (32..=126).contains(&byte))
}

/// Validate that `value` satisfies [`bounded_ascii_token`], returning a structured [`crate::Diagnostic`] on failure.
pub fn validate_bounded_ascii_token(
    value: &str,
    max_bytes: impl ByteBound,
    field: &'static str,
) -> crate::CoreResult<()> {
    validate_bounded_with(
        value,
        max_bytes,
        field,
        value.bytes().all(|byte| byte.is_ascii_graphic()),
        "invalid_ascii_token",
        "value must contain only printable non-whitespace ASCII characters",
    )
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and every byte is
/// ASCII alphanumeric or present in `extra_bytes`.
#[must_use]
pub fn is_valid_ascii_identifier_with_extra(
    value: &str,
    max_bytes: impl ByteBound,
    extra_bytes: &[u8],
) -> bool {
    !value.is_empty()
        && max_bytes.within_len(value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || extra_bytes.contains(&byte))
}

/// Return `true` when `value` is non-empty, within `max_bytes`, starts with an
/// ASCII lowercase letter (or ASCII digit when `allow_leading_digit` is `true`),
/// and consists solely of lowercase ASCII letters, ASCII digits, and bytes in `extra_bytes`.
#[must_use]
pub fn is_valid_lowercase_token(
    value: &str,
    max_bytes: impl ByteBound,
    allow_leading_digit: bool,
    extra_bytes: &[u8],
) -> bool {
    !value.is_empty()
        && max_bytes.within_len(value.len())
        && value.bytes().next().is_some_and(|byte| {
            byte.is_ascii_lowercase() || (allow_leading_digit && byte.is_ascii_digit())
        })
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || extra_bytes.contains(&byte)
        })
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and composed solely
/// of ASCII alphanumerics plus `-`, `_`, and `.`.
#[must_use]
pub fn is_valid_safe_id(value: &str, max_bytes: impl ByteBound) -> bool {
    is_valid_ascii_identifier_with_extra(value, max_bytes, b"-_.")
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and composed solely
/// of ASCII alphanumerics plus `-` and `_` (no `.`).
#[must_use]
pub fn is_valid_slug_id(value: &str, max_bytes: impl ByteBound) -> bool {
    is_valid_ascii_identifier_with_extra(value, max_bytes, b"-_")
}

/// Return `true` when `value` satisfies [`is_valid_safe_id`] and is neither `.` nor `..`.
#[must_use]
pub fn is_valid_segment(value: &str, max_bytes: impl ByteBound) -> bool {
    value != "." && value != ".." && is_valid_safe_id(value, max_bytes)
}

/// Return `true` when `value` is a bounded `owner/repo` slug free of path traversal.
#[must_use]
pub fn is_valid_repository_slug(value: &str, max_bytes: impl ByteBound) -> bool {
    !value.is_empty()
        && max_bytes.within_len(value.len())
        && value.split_once('/').is_some_and(|(owner, repo)| {
            is_valid_segment(owner, usize::MAX)
                && is_valid_segment(repo, usize::MAX)
                && !repo.contains('/')
        })
}

/// Validate that `value` satisfies [`is_valid_repository_slug`].
pub fn validate_repository_slug(
    value: &str,
    max_bytes: impl ByteBound,
    field: &'static str,
) -> crate::CoreResult<()> {
    validate_bounded_with(
        value,
        max_bytes,
        field,
        is_valid_repository_slug(value, max_bytes),
        "invalid_repository_slug",
        "repository must be a valid `owner/repo` ASCII slug",
    )
}

fn is_bytes_in_range(
    value: &str,
    min_len: usize,
    max_len: usize,
    predicate: impl Fn(u8) -> bool,
) -> bool {
    (min_len..=max_len).contains(&value.len()) && value.bytes().all(predicate)
}

/// Return `true` when `value` has byte length within `min_len..=max_len` and
/// consists solely of lowercase ASCII hexadecimal characters (`0`..=`9`, `a`..=`f`).
#[must_use]
pub fn is_lowercase_hex_in_range(value: &str, min_len: usize, max_len: usize) -> bool {
    is_bytes_in_range(value, min_len, max_len, |byte| {
        decode_lowercase_hex_nibble(byte).is_some()
    })
}

/// Return `true` when `value` has exact byte length `len` and consists solely
/// of lowercase ASCII hexadecimal characters (`0`..=`9`, `a`..=`f`).
#[must_use]
pub fn is_lowercase_hex_len(value: &str, len: usize) -> bool {
    is_lowercase_hex_in_range(value, len, len)
}

/// Return `true` when `value` has byte length within `min_len..=max_len` and
/// consists solely of ASCII hexadecimal characters (`0`..=`9`, `a`..=`f`, `A`..=`F`).
#[must_use]
pub fn is_ascii_hex_in_range(value: &str, min_len: usize, max_len: usize) -> bool {
    is_bytes_in_range(value, min_len, max_len, |byte| {
        decode_hex_nibble(byte).is_some()
    })
}

/// Return `true` when `value` has exact byte length `len` and consists solely
/// of ASCII hexadecimal characters (`0`..=`9`, `a`..=`f`, `A`..=`F`).
#[must_use]
pub fn is_ascii_hex_len(value: &str, len: usize) -> bool {
    is_ascii_hex_in_range(value, len, len)
}

/// Return `true` when `value` is a 64-character lowercase hexadecimal digest string.
#[must_use]
pub fn is_hex64(value: &str) -> bool {
    is_lowercase_hex_len(value, crate::BLAKE3_HEX_BYTES)
}

/// Return `true` when `value` is a 40-character lowercase hexadecimal Git OID string.
#[must_use]
pub fn is_hex40(value: &str) -> bool {
    is_lowercase_hex_len(value, 40)
}

/// Return `true` when `value` is a 40- or 64-character lowercase hexadecimal commit OID string.
#[must_use]
pub fn is_lowercase_commit_hex(value: &str) -> bool {
    is_hex40(value) || is_hex64(value)
}

/// Return `true` when `value` is a 64-character hexadecimal BLAKE3 digest string.
#[must_use]
pub fn is_valid_blake3_hex(value: &str) -> bool {
    is_ascii_hex_len(value, crate::BLAKE3_HEX_BYTES)
}

/// Return `true` when `value` is a 64-character lowercase hexadecimal BLAKE3 digest string.
#[must_use]
pub fn is_valid_lowercase_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

/// Decode a single ASCII hexadecimal byte (upper or lower case) into its 4-bit value.
#[must_use]
pub const fn decode_hex_nibble(byte: u8) -> Option<u8> {
    content_identity_core::hex_nibble(byte)
}

/// Decode a single lowercase ASCII hexadecimal byte into its 4-bit value.
#[must_use]
pub const fn decode_lowercase_hex_nibble(byte: u8) -> Option<u8> {
    content_identity_core::lower_hex_nibble(byte)
}

/// Decode a 64-character ASCII hexadecimal string into a 32-byte array.
#[must_use]
pub fn decode_hex_32(value: &str) -> Option<[u8; 32]> {
    let bytes = value.as_bytes();
    if bytes.len() != crate::BLAKE3_HEX_BYTES {
        return None;
    }
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut output = [0_u8; 32];
    for (slot, &[hi, lo]) in output.iter_mut().zip(pairs) {
        let high = decode_hex_nibble(hi)?;
        let low = decode_hex_nibble(lo)?;
        *slot = (high << 4) | low;
    }
    Some(output)
}

/// Return the longest UTF-8 prefix of `value` whose byte length is at most `max_bytes`.
#[must_use]
pub fn truncate_utf8_str(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    value.get(..end).unwrap_or("")
}

/// Return an owned copy of the longest UTF-8 prefix of `value` whose byte length is at most `max_bytes`.
#[must_use]
pub fn truncate_utf8(value: &str, max_bytes: usize) -> alloc::string::String {
    alloc::string::String::from(truncate_utf8_str(value, max_bytes))
}

/// Return at most the first `max_chars` Unicode scalar values of `value` without panicking.
#[must_use]
pub fn short_id(value: &str, max_chars: impl ByteBound) -> &str {
    match max_chars.char_cutoff(value) {
        Some(byte_idx) => value.get(..byte_idx).unwrap_or(value),
        None => value,
    }
}

/// Escape characters in `value` according to `replace`, preserving all other Unicode scalar values.
#[must_use]
pub fn escape_chars(
    value: &str,
    mut replace: impl FnMut(char) -> Option<&'static str>,
) -> alloc::string::String {
    let mut escaped = alloc::string::String::with_capacity(value.len());
    for ch in value.chars() {
        match replace(ch) {
            Some(replacement) => escaped.push_str(replacement),
            None => escaped.push(ch),
        }
    }
    escaped
}

/// Percent-encode every byte outside RFC 3986 unreserved characters (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`).
#[must_use]
pub fn percent_encode_unreserved(value: &str) -> alloc::string::String {
    const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = alloc::string::String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            let hi = usize::from(byte >> 4);
            let lo = usize::from(byte & 0x0F);
            if let (Some(&hi_byte), Some(&lo_byte)) = (HEX_UPPER.get(hi), HEX_UPPER.get(lo)) {
                encoded.push(char::from(hi_byte));
                encoded.push(char::from(lo_byte));
            }
        }
    }
    encoded
}

pub(crate) fn into_owned_string(value: &str) -> alloc::string::String {
    value.to_string()
}
