/// Pure log redaction for common credential shapes as defense-in-depth.
#[must_use]
pub fn redact_log_text(input: &str) -> (String, bool) {
    let mut out = String::with_capacity(input.len());
    let mut is_redacted = false;
    let lines: Vec<&str> = input.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let (clean_line, is_line_redacted) = redact_line(line);
        is_redacted |= is_line_redacted;
        out.push_str(&clean_line);
    }
    (out, is_redacted)
}

fn redact_line(line: &str) -> (String, bool) {
    let mut is_redacted = false;
    let lower = line.to_ascii_lowercase();
    if let Some(pos) = lower.find("authorization:") {
        let prefix = line.get(..pos + "authorization:".len()).unwrap_or("");
        return (format!("{prefix} [REDACTED]"), true);
    }
    let raw_words: Vec<&str> = line.split(' ').collect();
    let mut words = Vec::with_capacity(raw_words.len());
    let mut should_redact_next = false;
    for word in raw_words {
        if should_redact_next {
            words.push("[REDACTED]".to_owned());
            should_redact_next = false;
            is_redacted = true;
            continue;
        }
        let word_lower = word.to_ascii_lowercase();
        if word_lower == "bearer" {
            words.push(word.to_owned());
            should_redact_next = true;
            continue;
        }
        if let Some(clean) = redact_kv_or_prefix(word) {
            words.push(clean);
            is_redacted = true;
        } else {
            words.push(word.to_owned());
        }
    }
    (words.join(" "), is_redacted)
}

fn redact_kv_or_prefix(token: &str) -> Option<String> {
    if token.starts_with("ghp_") || token.starts_with("github_pat_") || token.starts_with("sk-") {
        return Some("[REDACTED]".to_owned());
    }
    if let Some((key, val)) = token.split_once('=') {
        let key_lower = key.to_ascii_lowercase();
        if matches!(
            key_lower.as_str(),
            "token" | "password" | "secret" | "api_key" | "access_token"
        ) && !val.is_empty()
            && val != "[REDACTED]"
        {
            return Some(format!("{key}=[REDACTED]"));
        }
    }
    None
}

pub(super) fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
