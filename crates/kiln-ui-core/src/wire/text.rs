//! Sanitization, field validation, and RFC 4648 Base64 codec for terminal wire protocols.

use alloc::string::ToString;

/// Sanitize arbitrary text into a valid single-line UTF-8 string without control
/// characters (`U+0000..=U+001F`, `U+007F`, `U+0080..=U+009F`), bounded to at
/// most `max_bytes` UTF-8 bytes.
#[must_use]
pub fn sanitize_single_line(text: &str, max_bytes: u32) -> alloc::string::String {
    let limit = u64::from(max_bytes);
    let mut out = alloc::string::String::new();
    let mut is_last_space = false;
    for ch in text.chars() {
        let mapped = if is_control_char(ch) { ' ' } else { ch };
        if mapped == ' ' {
            if out.is_empty() || is_last_space {
                continue;
            }
            is_last_space = true;
        } else {
            is_last_space = false;
        }
        let next_len = (out.len() as u64).saturating_add(mapped.len_utf8() as u64);
        if next_len > limit {
            break;
        }
        out.push(mapped);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize an arbitrary identifier (e.g. machine label) into a valid OSC 7501
/// segment (`[A-Za-z0-9_.+-]{1,32}`).
#[must_use]
pub fn sanitize_osc7501_segment(raw: &str) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    for ch in raw.chars() {
        if out.len() >= super::OSC_7501_MAX_SEGMENT_BYTES {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '+' | '-') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "unknown".to_string()
    } else {
        out
    }
}

/// Check whether a token satisfies OSC 7577's length & character rules
/// (`22..=64` characters of `[A-Za-z0-9_-]`).
#[must_use]
pub fn is_valid_osc7577_token(token: &str) -> bool {
    (super::OSC_7577_MIN_TOKEN_LEN..=super::OSC_7577_MAX_TOKEN_LEN).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Check whether `segment` matches `[A-Za-z0-9_.+-]{1,32}`.
#[must_use]
pub fn is_valid_osc7501_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= super::OSC_7501_MAX_SEGMENT_BYTES
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

/// Check whether `id` matches `segment ("/" segment)*` within OSC 7501 limits.
#[must_use]
pub fn is_valid_osc7501_id(id: &str) -> bool {
    if id.is_empty() || id.len() > super::OSC_7501_MAX_ID_BYTES {
        return false;
    }
    let mut count = 0usize;
    for seg in id.split('/') {
        count += 1;
        if count > super::OSC_7501_MAX_ID_DEPTH || !is_valid_osc7501_segment(seg) {
            return false;
        }
    }
    true
}

pub(super) fn is_valid_osc7577_program(program: &str) -> bool {
    if program.is_empty() || contains_control_char(program) {
        return false;
    }
    if program.starts_with('/') {
        program.len() > 1
    } else {
        !program.contains('/') && !program.starts_with('-')
    }
}

const fn is_control_char(ch: char) -> bool {
    matches!(ch as u32, 0x00..=0x1F | 0x7F | 0x80..=0x9F)
}

pub(super) fn contains_control_char(text: &str) -> bool {
    text.chars().any(is_control_char)
}

fn b64_char(index: u32) -> char {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    usize::try_from(index & 0x3F)
        .ok()
        .and_then(|idx| TABLE.get(idx))
        .copied()
        .unwrap_or(b'A') as char
}

/// Standard RFC 4648 Base64 encoder (with `=` padding) — pure `no_std`.
#[must_use]
pub fn base64_encode(input: &[u8]) -> alloc::string::String {
    let mut out = alloc::string::String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let b0 = *chunk.first().unwrap_or(&0);
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(b64_char(n >> 18));
        out.push(b64_char(n >> 12));
        out.push(b64_char(n >> 6));
        out.push(b64_char(n));
    }
    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let b0 = *rem.first().unwrap_or(&0);
            let n = u32::from(b0) << 16;
            out.push(b64_char(n >> 18));
            out.push(b64_char(n >> 12));
            out.push('=');
            out.push('=');
        }
        2 => {
            let b0 = *rem.first().unwrap_or(&0);
            let b1 = *rem.get(1).unwrap_or(&0);
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.push(b64_char(n >> 18));
            out.push(b64_char(n >> 12));
            out.push(b64_char(n >> 6));
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Standard RFC 4648 Base64 decoder (padding optional, per OSC 7501).
#[must_use]
pub fn base64_decode(input: &str) -> Option<alloc::vec::Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(alloc::vec::Vec::new());
    }
    let mut pad_count = 0usize;
    let mut clean_len = bytes.len();
    while clean_len > 0 && bytes.get(clean_len - 1) == Some(&b'=') {
        pad_count += 1;
        clean_len -= 1;
    }
    if pad_count > 2 || (pad_count > 0 && !bytes.len().is_multiple_of(4)) {
        return None;
    }
    let rem = clean_len % 4;
    if rem == 1 {
        return None;
    }
    let mut out = alloc::vec::Vec::with_capacity((clean_len * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= clean_len {
        let v0 = b64_val(*bytes.get(i)?)?;
        let v1 = b64_val(*bytes.get(i + 1)?)?;
        let v2 = b64_val(*bytes.get(i + 2)?)?;
        let v3 = b64_val(*bytes.get(i + 3)?)?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
        i += 4;
    }
    match rem {
        2 => {
            let v0 = b64_val(*bytes.get(i)?)?;
            let v1 = b64_val(*bytes.get(i + 1)?)?;
            out.push((v0 << 2) | (v1 >> 4));
        }
        3 => {
            let v0 = b64_val(*bytes.get(i)?)?;
            let v1 = b64_val(*bytes.get(i + 1)?)?;
            let v2 = b64_val(*bytes.get(i + 2)?)?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => {}
    }
    Some(out)
}

const fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode an OSC 7 working-directory URI (`file://hostname/abs/path`) or plain
/// absolute path (as returned by Rex `com.superlogical.terminal.pwd`).
///
/// Rejects control characters, malformed percent-escapes, and relative paths.
#[must_use]
pub fn parse_osc7_pwd(raw: &str) -> Option<alloc::string::String> {
    const MAX_PWD_BYTES: usize = 1_024;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PWD_BYTES || contains_control_char(trimmed) {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix("file://") {
        let slash = rest.find('/')?;
        rest.get(slash..)?
    } else if trimmed.starts_with('/') {
        trimmed
    } else {
        return None;
    };
    let bytes = path_part.as_bytes();
    let mut out = alloc::vec::Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    let decoded = alloc::string::String::from_utf8(out).ok()?;
    if !decoded.starts_with('/') || contains_control_char(&decoded) {
        return None;
    }
    Some(decoded)
}
