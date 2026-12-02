//! Pure secret-token scrubbing, UTF-8 safe truncation, and topic/content bounding.

/// Replacement placeholder written by [`scrub_secrets`] when secret-shaped text is encountered.
pub const REDACTED_TOKEN: &str = "[REDACTED]";
/// Minimum length of an unstructured token run treated as a potential credential.
pub const MIN_SECRET_TOKEN_RUN: usize = 32;

const SECRET_PREFIX_MARKERS: [&str; 14] = [
    "SECRETSPEC_",
    "/run/secrets",
    "ghp_",
    "github_pat_",
    "gho_",
    "ghs_",
    "ghu_",
    "sk-",
    "xoxb-",
    "xoxp-",
    "kiln_tok_",
    "kiln_",
    "rad_",
    "zulip_key_",
];

const SECRET_ASSIGNMENT_KEYS: [&str; 6] = [
    "api_key=",
    "apikey=",
    "token=",
    "password=",
    "secret=",
    "authorization:",
];

/// Scrub known secret markers, `Bearer`/`Basic` auth values, `key=value`
/// credentials, and high-entropy token-shaped runs from free text.
///
/// Preserves normal prose and structured 40-char git SHA / 64-char BLAKE3 hex
/// digests only when they do not carry a secret prefix.
#[must_use]
pub fn scrub_secrets(input: &str) -> String {
    let line_count = input.lines().count();
    let mut out_lines = Vec::with_capacity(line_count);
    for line in input.lines() {
        out_lines.push(scrub_line(line));
    }
    let mut joined = out_lines.join("\n");
    if input.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn scrub_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    let mut should_redact_next = false;

    for _ in 0..line.len() {
        let Some((start, ch)) = chars.peek().copied() else {
            break;
        };
        if ch.is_whitespace() {
            out.push(ch);
            chars.next();
            continue;
        }
        let end = consume_token(&mut chars, start, line.len());
        let token = line.get(start..end).unwrap_or("");
        if should_redact_next {
            out.push_str(REDACTED_TOKEN);
            should_redact_next = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" {
            out.push_str(token);
            should_redact_next = true;
            continue;
        }
        if let Some(redacted) = scrub_assignment_token(token, &lower) {
            out.push_str(&redacted);
        } else if is_secret_shaped_token(token) {
            out.push_str(REDACTED_TOKEN);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn consume_token(
    chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
    start: usize,
    max_steps: usize,
) -> usize {
    let mut end = start;
    for _ in 0..max_steps {
        let Some((idx, c)) = chars.peek().copied() else {
            break;
        };
        if c.is_whitespace() {
            break;
        }
        end = idx + c.len_utf8();
        chars.next();
    }
    end
}

fn scrub_assignment_token(token: &str, lower: &str) -> Option<String> {
    for key in SECRET_ASSIGNMENT_KEYS {
        if let Some(pos) = lower.find(key) {
            let prefix_end = pos + key.len();
            let prefix = token.get(..prefix_end)?;
            return Some(format!("{prefix}{REDACTED_TOKEN}"));
        }
    }
    None
}

fn is_secret_shaped_token(token: &str) -> bool {
    let stripped = token
        .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | ',' | ';' | ')' | '(' | '[' | ']'));
    if stripped.is_empty() {
        return false;
    }
    for marker in SECRET_PREFIX_MARKERS {
        if stripped.contains(marker) {
            return true;
        }
    }
    if stripped.len() >= MIN_SECRET_TOKEN_RUN
        && stripped.split('.').count() == 3
        && stripped.starts_with("eyJ")
    {
        return true;
    }
    if stripped.len() >= MIN_SECRET_TOKEN_RUN
        && stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'='))
    {
        let is_exact_hex_digest = (stripped.len() == 40 || stripped.len() == 64)
            && stripped
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if is_exact_hex_digest {
            return false;
        }
        if stripped.contains('/') {
            let has_b64_markers = stripped.contains('+') || stripped.contains('=');
            let has_secret_segment = stripped
                .split('/')
                .any(|seg| seg.len() >= MIN_SECRET_TOKEN_RUN && looks_high_entropy(seg));
            return has_b64_markers || has_secret_segment;
        }
        return looks_high_entropy(stripped);
    }
    false
}

fn looks_high_entropy(segment: &str) -> bool {
    let has_upper = segment.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = segment.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = segment.bytes().any(|b| b.is_ascii_digit());
    let has_b64_punct = segment.bytes().any(|b| matches!(b, b'+' | b'='));
    let classes =
        u8::from(has_upper) + u8::from(has_lower) + u8::from(has_digit) + u8::from(has_b64_punct);
    classes >= 2
}

/// Return `true` if `text` still contains any forbidden secret prefix marker.
#[must_use]
pub fn contains_secret_marker(text: &str) -> bool {
    SECRET_PREFIX_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
        || text.contains("Bearer ")
        || text.contains("Basic ")
}

const TOPIC_SUFFIX: &str = "...";
const TOPIC_SUFFIX_BYTES: u32 = 3;
const TRUNCATION_SUFFIX: &str = "\n... (truncated)";
const TRUNCATION_SUFFIX_BYTES: u32 = 16;

/// Truncate a string to at most `max_bytes` UTF-8 bytes without splitting a
/// multi-byte scalar value.
#[must_use]
pub fn truncate_utf8_bytes(input: &str, max_bytes: u32) -> String {
    let mut used_bytes: u32 = 0;
    let mut end: usize = 0;
    let mut is_truncated = false;
    for (idx, ch) in input.char_indices() {
        let ch_bytes: u32 = match ch.len_utf8() {
            1 => 1,
            2 => 2,
            3 => 3,
            _ => 4,
        };
        let next_used = used_bytes.saturating_add(ch_bytes);
        if next_used > max_bytes {
            is_truncated = true;
            break;
        }
        used_bytes = next_used;
        end = idx + ch.len_utf8();
    }
    if !is_truncated {
        return input.to_owned();
    }
    input.get(..end).unwrap_or("").to_owned()
}

/// Format a deterministic, sanitized single-line Zulip topic bounded to `max_topic_bytes`.
#[must_use]
pub fn format_topic(raw: &str, max_topic_bytes: u32) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = if collapsed.is_empty() {
        "general".to_owned()
    } else {
        collapsed
    };
    let scrubbed = scrub_secrets(&base);
    if truncate_utf8_bytes(&scrubbed, max_topic_bytes).len() == scrubbed.len() {
        return scrubbed;
    }
    if max_topic_bytes <= TOPIC_SUFFIX_BYTES {
        return truncate_utf8_bytes(&scrubbed, max_topic_bytes);
    }
    let mut truncated = truncate_utf8_bytes(&scrubbed, max_topic_bytes - TOPIC_SUFFIX_BYTES);
    truncated.push_str(TOPIC_SUFFIX);
    truncated
}

/// Format a message body bounded to `max_message_bytes` with secret scrubbing.
#[must_use]
pub fn bound_and_scrub_content(raw: &str, max_message_bytes: u32) -> String {
    let scrubbed = scrub_secrets(raw);
    if truncate_utf8_bytes(&scrubbed, max_message_bytes).len() == scrubbed.len() {
        return scrubbed;
    }
    if max_message_bytes <= TRUNCATION_SUFFIX_BYTES {
        return truncate_utf8_bytes(&scrubbed, max_message_bytes);
    }
    let mut truncated = truncate_utf8_bytes(&scrubbed, max_message_bytes - TRUNCATION_SUFFIX_BYTES);
    truncated.push_str(TRUNCATION_SUFFIX);
    truncated
}
