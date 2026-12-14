//! Rust comment/literal stripper, attribute lexer, and cargo dead-code warning counter.

use std::fs;
use std::path::Path;

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn try_consume_raw_string(chars: &[char], idx: usize) -> Option<usize> {
    let n = chars.len();
    if idx > 0
        && let Some(&prev) = chars.get(idx.saturating_sub(1))
        && is_ident_char(prev)
    {
        return None;
    }
    let ch = *chars.get(idx)?;
    let mut pos = idx;
    if (ch == 'b' || ch == 'c') && chars.get(idx.saturating_add(1)) == Some(&'r') {
        pos = pos.saturating_add(2);
    } else if ch == 'r' {
        pos = pos.saturating_add(1);
    } else {
        return None;
    }

    let mut hashes = 0usize;
    while chars.get(pos) == Some(&'#') {
        hashes = hashes.saturating_add(1);
        pos = pos.saturating_add(1);
    }
    if chars.get(pos) != Some(&'"') {
        return None;
    }
    pos = pos.saturating_add(1);

    while pos < n {
        if chars.get(pos) == Some(&'"') {
            let mut matched = 0usize;
            while matched < hashes
                && chars.get(pos.saturating_add(1).saturating_add(matched)) == Some(&'#')
            {
                matched = matched.saturating_add(1);
            }
            if matched == hashes {
                return Some(pos.saturating_add(1).saturating_add(hashes));
            }
        }
        pos = pos.saturating_add(1);
    }
    Some(n)
}

fn try_consume_char_literal(chars: &[char], idx: usize) -> Option<usize> {
    let n = chars.len();
    let ch = *chars.get(idx)?;
    let mut pos = idx;
    if ch == 'b' {
        if idx > 0
            && let Some(&prev) = chars.get(idx.saturating_sub(1))
            && is_ident_char(prev)
        {
            return None;
        }
        if chars.get(pos.saturating_add(1)) != Some(&'\'') {
            return None;
        }
        pos = pos.saturating_add(2);
    } else if ch == '\'' {
        pos = pos.saturating_add(1);
    } else {
        return None;
    }

    let first = *chars.get(pos)?;
    if first == '\\' {
        pos = pos.saturating_add(1);
        let esc = *chars.get(pos)?;
        if matches!(esc, 'n' | 'r' | 't' | '\\' | '\'' | '"' | '0') {
            pos = pos.saturating_add(1);
        } else if esc == 'x' {
            pos = pos.saturating_add(3);
        } else if esc == 'u' && chars.get(pos.saturating_add(1)) == Some(&'{') {
            let mut scan = pos.saturating_add(2);
            while scan < n && chars.get(scan) != Some(&'}') {
                scan = scan.saturating_add(1);
            }
            if scan >= n {
                return None;
            }
            pos = scan.saturating_add(1);
        } else {
            pos = pos.saturating_add(1);
        }
        if chars.get(pos) == Some(&'\'') {
            return Some(pos.saturating_add(1));
        }
        return None;
    }

    if !matches!(first, '\'' | '\n' | '\r') && chars.get(pos.saturating_add(1)) == Some(&'\'') {
        return Some(pos.saturating_add(2));
    }
    None
}

/// Strip Rust `//` comments, nested `/* */` comments, and string/raw-string/char literals.
pub fn strip_rust_comments_and_literals(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(source.len());
    let mut i = 0usize;

    while let Some(&ch) = chars.get(i) {
        if ch == '/' && chars.get(i.saturating_add(1)) == Some(&'/') {
            i = i.saturating_add(2);
            while let Some(&c) = chars.get(i) {
                if c == '\n' {
                    break;
                }
                i = i.saturating_add(1);
            }
            out.push(' ');
            continue;
        }

        if ch == '/' && chars.get(i.saturating_add(1)) == Some(&'*') {
            let mut depth = 1usize;
            i = i.saturating_add(2);
            while i < n && depth > 0 {
                if chars.get(i) == Some(&'/') && chars.get(i.saturating_add(1)) == Some(&'*') {
                    depth = depth.saturating_add(1);
                    i = i.saturating_add(2);
                } else if chars.get(i) == Some(&'*') && chars.get(i.saturating_add(1)) == Some(&'/')
                {
                    depth = depth.saturating_sub(1);
                    i = i.saturating_add(2);
                } else {
                    i = i.saturating_add(1);
                }
            }
            out.push(' ');
            continue;
        }

        if matches!(ch, 'r' | 'b' | 'c')
            && let Some(raw_end) = try_consume_raw_string(&chars, i)
        {
            out.push_str("\"\"");
            i = raw_end;
            continue;
        }

        if matches!(ch, 'b' | 'c') && chars.get(i.saturating_add(1)) == Some(&'"') {
            let prev_is_ident = i > 0
                && chars
                    .get(i.saturating_sub(1))
                    .copied()
                    .is_some_and(is_ident_char);
            if !prev_is_ident {
                i = i.saturating_add(2);
                while let Some(&c) = chars.get(i) {
                    if c == '\\' {
                        i = i.saturating_add(2);
                    } else if c == '"' {
                        i = i.saturating_add(1);
                        break;
                    } else {
                        i = i.saturating_add(1);
                    }
                }
                out.push_str("\"\"");
                continue;
            }
        }

        if ch == '"' {
            i = i.saturating_add(1);
            while let Some(&c) = chars.get(i) {
                if c == '\\' {
                    i = i.saturating_add(2);
                } else if c == '"' {
                    i = i.saturating_add(1);
                    break;
                } else {
                    i = i.saturating_add(1);
                }
            }
            out.push_str("\"\"");
            continue;
        }

        if matches!(ch, '\'' | 'b')
            && let Some(char_end) = try_consume_char_literal(&chars, i)
        {
            out.push_str("''");
            i = char_end;
            continue;
        }

        out.push(ch);
        i = i.saturating_add(1);
    }

    out
}

/// Count `#\s*!?\s*\[\s*(?:allow|expect)\s*\(` attributes in comment/literal-stripped Rust source.
pub fn count_rust_allow_expect_attributes(source: &str) -> usize {
    let stripped = strip_rust_comments_and_literals(source);
    let chars: Vec<char> = stripped.chars().collect();
    let n = chars.len();
    let mut count = 0usize;
    let mut i = 0usize;

    while i < n {
        if chars.get(i) != Some(&'#') {
            i = i.saturating_add(1);
            continue;
        }
        let mut p = i.saturating_add(1);
        while chars.get(p).copied().is_some_and(char::is_whitespace) {
            p = p.saturating_add(1);
        }
        if chars.get(p) == Some(&'!') {
            p = p.saturating_add(1);
            while chars.get(p).copied().is_some_and(char::is_whitespace) {
                p = p.saturating_add(1);
            }
        }
        if chars.get(p) != Some(&'[') {
            i = i.saturating_add(1);
            continue;
        }
        p = p.saturating_add(1);
        while chars.get(p).copied().is_some_and(char::is_whitespace) {
            p = p.saturating_add(1);
        }
        let kw_len = if match_word_at(&chars, p, "allow") {
            Some(5usize)
        } else if match_word_at(&chars, p, "expect") {
            Some(6usize)
        } else {
            None
        };
        let Some(len) = kw_len else {
            i = i.saturating_add(1);
            continue;
        };
        p = p.saturating_add(len);
        while chars.get(p).copied().is_some_and(char::is_whitespace) {
            p = p.saturating_add(1);
        }
        if chars.get(p) == Some(&'(') {
            count = count.saturating_add(1);
            i = p.saturating_add(1);
        } else {
            i = i.saturating_add(1);
        }
    }

    count
}

fn match_word_at(chars: &[char], idx: usize, word: &str) -> bool {
    let mut p = idx;
    for expected in word.chars() {
        if chars.get(p) != Some(&expected) {
            return false;
        }
        p = p.saturating_add(1);
    }
    true
}

fn strip_ansi_escapes(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == 0x1b && bytes.get(i.saturating_add(1)) == Some(&b'[') {
            let mut j = i.saturating_add(2);
            while let Some(&c) = bytes.get(j) {
                if c.is_ascii_digit() || c == b';' {
                    j = j.saturating_add(1);
                } else {
                    break;
                }
            }
            if bytes
                .get(j)
                .copied()
                .is_some_and(|c| c.is_ascii_alphabetic())
            {
                i = j.saturating_add(1);
                continue;
            }
        }
        out.push(b);
        i = i.saturating_add(1);
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_cargo_warning_start(stripped: &str) -> bool {
    if let Some(rest) = stripped.strip_prefix("warning") {
        if rest.starts_with(':') {
            return true;
        }
        if let Some(after_open) = rest.strip_prefix('[')
            && let Some((_, after_close)) = after_open.split_once(']')
            && after_close.starts_with(':')
        {
            return true;
        }
    }
    // `path:line:col: warning:`
    let Some((prefix, _)) = stripped.split_once("warning:") else {
        return false;
    };
    let prefix = prefix.trim_end();
    let Some(before_colon) = prefix.strip_suffix(':') else {
        return false;
    };
    let mut parts = before_colon.rsplitn(3, ':');
    let (Some(col), Some(line_no), Some(file_part)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !file_part.is_empty()
        && !file_part.chars().next().is_some_and(char::is_whitespace)
        && !line_no.is_empty()
        && line_no.bytes().all(|b| b.is_ascii_digit())
        && !col.is_empty()
        && col.bytes().all(|b| b.is_ascii_digit())
}

fn is_cargo_summary_warning(stripped: &str) -> bool {
    let Some(rest) = stripped.strip_prefix("warning:") else {
        return false;
    };
    let rest = rest.trim_start();
    if let Some(after_tick) = rest.strip_prefix('`')
        && let Some((_, after_name)) = after_tick.split_once('`')
        && let Some(pos) = after_name.find("generated")
    {
        let after_gen = after_name
            .get(pos.saturating_add("generated".len())..)
            .unwrap_or("")
            .trim_start();
        let mut words = after_gen.split_whitespace();
        if let (Some(num), Some(w)) = (words.next(), words.next())
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && (w == "warning" || w == "warnings")
        {
            return true;
        }
    }
    let mut words = rest.split_whitespace();
    if let (Some(num), Some(w1), Some(w2)) = (words.next(), words.next(), words.next())
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
        && (w1 == "warning" || w1 == "warnings")
        && w2 == "emitted"
    {
        return true;
    }
    false
}

fn is_cargo_block_end(line: &str) -> bool {
    if let Some(rest) = line.strip_prefix("error") {
        if rest.starts_with(':') {
            return true;
        }
        if let Some(after_open) = rest.strip_prefix('[')
            && let Some((_, after_close)) = after_open.split_once(']')
            && after_close.starts_with(':')
        {
            return true;
        }
    }
    let trimmed = line.trim_start();
    for kw in [
        "Compiling",
        "Checking",
        "Finished",
        "Running",
        "Blocking",
        "Updating",
        "Locking",
    ] {
        if let Some(rest) = trimmed.strip_prefix(kw)
            && (rest.is_empty() || !rest.chars().next().is_some_and(is_ident_char))
        {
            return true;
        }
    }
    false
}

fn contains_word_ci(lower: &str, needle: &str) -> bool {
    let mut offset = 0usize;
    while let Some(pos) = lower.get(offset..).and_then(|s| s.find(needle)) {
        let abs = offset.saturating_add(pos);
        let before_ok = abs == 0
            || lower
                .get(..abs)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !is_ident_char(c));
        let end = abs.saturating_add(needle.len());
        let after_ok = lower
            .get(end..)
            .and_then(|s| s.chars().next())
            .is_none_or(|c| !is_ident_char(c));
        if before_ok && after_ok {
            return true;
        }
        offset = abs.saturating_add(1);
    }
    false
}

fn matches_dead_code_or_unused(block: &str) -> bool {
    let lower = block.to_ascii_lowercase();
    if contains_word_ci(&lower, "dead_code") {
        return true;
    }

    // Check `\bunused_[a-z0-9_]+\b`
    let mut offset = 0usize;
    while let Some(pos) = lower.get(offset..).and_then(|s| s.find("unused_")) {
        let abs = offset.saturating_add(pos);
        let before_ok = abs == 0
            || lower
                .get(..abs)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !is_ident_char(c));
        let after_prefix = abs.saturating_add("unused_".len());
        let has_tail = lower
            .get(after_prefix..)
            .and_then(|s| s.chars().next())
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if before_ok && has_tail {
            return true;
        }
        offset = abs.saturating_add(1);
    }

    // Tokenize words separated by whitespace/punctuation to check multi-word phrases cleanly.
    let mut words: Vec<&str> = Vec::new();
    let mut cur_start: Option<usize> = None;
    for (idx, ch) in lower.char_indices() {
        if is_ident_char(ch) {
            if cur_start.is_none() {
                cur_start = Some(idx);
            }
        } else if let Some(s) = cur_start.take()
            && let Some(w) = lower.get(s..idx)
        {
            words.push(w);
        }
    }
    if let Some(s) = cur_start
        && let Some(w) = lower.get(s..)
    {
        words.push(w);
    }

    const UNUSED_NOUNS: &[&str] = &[
        "import",
        "imports",
        "variable",
        "variables",
        "mut",
        "assignment",
        "assignments",
        "parens",
        "braces",
        "must_use",
        "macro",
        "macros",
        "doc_comments",
        "qualifications",
        "results",
        "extern_crates",
        "comparisons",
        "attributes",
        "label",
        "labels",
        "allocation",
        "crate",
    ];
    for pair in words.windows(2) {
        if let (Some(&w0), Some(&w1)) = (pair.first(), pair.get(1)) {
            if w0 == "unused" && UNUSED_NOUNS.contains(&w1) {
                return true;
            }
            if w0 == "never" && matches!(w1, "used" | "read" | "constructed") {
                return true;
            }
        }
    }
    false
}

pub fn count_cargo_dead_code_warnings(log_path: &Path) -> (Option<u64>, usize) {
    let raw_bytes = match fs::read(log_path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!(
                "kiln-gc-score: failed to read --cargo-log {}: {err}",
                log_path.display()
            );
            return (None, 1);
        }
    };
    let raw = String::from_utf8_lossy(&raw_bytes);

    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut current: Option<Vec<String>> = None;

    for raw_line in raw.lines() {
        let line = strip_ansi_escapes(raw_line);
        let stripped = line.trim();
        if is_cargo_warning_start(stripped) {
            if let Some(prev) = current.take() {
                blocks.push(prev);
            }
            if !is_cargo_summary_warning(stripped) {
                current = Some(vec![stripped.to_owned()]);
            }
            continue;
        }
        if let Some(ref mut cur) = current {
            if stripped.is_empty() || is_cargo_block_end(&line) {
                if let Some(prev) = current.take() {
                    blocks.push(prev);
                }
            } else {
                cur.push(stripped.to_owned());
            }
        }
    }
    if let Some(prev) = current {
        blocks.push(prev);
    }

    let mut count = 0u64;
    for block in &blocks {
        let joined = block.join("\n");
        if matches_dead_code_or_unused(&joined) {
            count = count.saturating_add(1);
        }
    }
    (Some(count), 0)
}
