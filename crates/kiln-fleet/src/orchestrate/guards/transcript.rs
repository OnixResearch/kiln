//! Pure ANSI escape stripping and bounded trailing-line transcript slicing.

/// Strip ANSI escape sequences and control characters, keeping at most the
/// trailing `max_lines` lines and at most `max_bytes` bytes (retaining the
/// trailing lines or trailing suffix on single-line overflow).
#[must_use]
pub fn sanitize_pane_output(
    raw: &str,
    max_lines: u32,
    max_bytes: impl TryInto<u64>,
) -> super::model::SanitizedPane {
    let cleaned = strip_ansi_and_controls(raw);
    let lines: Vec<String> = cleaned.lines().map(str::to_owned).collect();
    let max_bytes_usize = u64_bound_to_usize(max_bytes, joined_byte_len(&lines, "\n"));
    bound_trailing_lines(lines, max_lines, max_bytes_usize, "\n")
}

/// Bound a visible-screen ANSI snapshot without interpreting it: at most the
/// trailing `max_lines` rows and `max_bytes` bytes, rows joined by CR LF.
/// Both multi-line and single-line overflow keep the trailing rows or trailing
/// suffix (advancing single-line cuts past any partial escape sequence so
/// broken CSI/OSC tails never appear as literal text). Note that dropping
/// leading rows or bytes may drop earlier SGR attributes. Escapes stay for the
/// viewer, which treats them only as terminal state.
#[must_use]
pub fn bound_ansi_output(
    raw: &str,
    max_lines: u32,
    max_bytes: impl TryInto<u64>,
) -> super::model::SanitizedPane {
    let lines: Vec<String> = raw.lines().map(str::to_owned).collect();
    let max_bytes_usize = u64_bound_to_usize(max_bytes, joined_byte_len(&lines, "\r\n"));
    bound_trailing_lines(lines, max_lines, max_bytes_usize, "\r\n")
}

fn u64_bound_to_usize(value: impl TryInto<u64>, upper_bound: usize) -> usize {
    match value.try_into() {
        Ok(raw) => match usize::try_from(raw) {
            Ok(limit) => limit,
            Err(_) => upper_bound,
        },
        Err(_) => 0,
    }
}

fn joined_byte_len(slice: &[String], separator: &str) -> usize {
    if slice.is_empty() {
        0
    } else {
        slice.iter().map(String::len).sum::<usize>()
            + slice.len().saturating_sub(1) * separator.len()
    }
}

fn bound_trailing_lines(
    all_lines: Vec<String>,
    max_lines: u32,
    max_bytes: usize,
    separator: &str,
) -> super::model::SanitizedPane {
    let line_limit = match usize::try_from(max_lines) {
        Ok(limit) => limit.max(1),
        Err(_) => all_lines.len().max(1),
    };
    let mut is_truncated = all_lines.len() > line_limit;
    let start = all_lines.len().saturating_sub(line_limit);
    let mut lines: Vec<String> = all_lines.into_iter().skip(start).collect();

    while joined_byte_len(&lines, separator) > max_bytes && lines.len() > 1 {
        lines.remove(0);
        is_truncated = true;
    }
    if let [only] = lines.as_mut_slice()
        && only.len() > max_bytes
    {
        *only = trailing_safe_slice(only, max_bytes).to_owned();
        is_truncated = true;
    }
    let text = lines.join(separator);
    let line_count = lines.len();
    super::model::SanitizedPane {
        lines,
        text,
        line_count,
        truncated: is_truncated,
    }
}

fn advance_escape_sequence(line: &str, bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    match bytes.get(i).copied() {
        Some(b'[') => {
            i += 1;
            while let Some(&b) = bytes.get(i) {
                i += 1;
                if (0x40..=0x7e).contains(&b) {
                    break;
                }
            }
        }
        Some(b']') => {
            i += 1;
            while let Some(&b) = bytes.get(i) {
                if b == 0x07 {
                    i += 1;
                    break;
                }
                if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    break;
                }
                i += 1;
            }
        }
        Some(b'P' | b'_' | b'^' | b'X') => {
            i += 1;
            while let Some(&b) = bytes.get(i) {
                if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    break;
                }
                i += 1;
            }
        }
        Some(_) => {
            i += line
                .get(i..)
                .and_then(|rest| rest.chars().next())
                .map_or(1, char::len_utf8);
        }
        None => {}
    }
    i
}

/// Return the longest suffix of `line` fitting in `max_bytes` that starts on a
/// UTF-8 character boundary outside any ANSI escape sequence.
fn trailing_safe_slice(line: &str, max_bytes: usize) -> &str {
    let min_start = line.len().saturating_sub(max_bytes);
    if min_start == 0 {
        return line;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < min_start {
        let Some(&byte) = bytes.get(i) else {
            break;
        };
        if byte == 0x1b {
            i = advance_escape_sequence(line, bytes, i);
        } else {
            i += line
                .get(i..)
                .and_then(|rest| rest.chars().next())
                .map_or(1, char::len_utf8);
        }
    }
    line.get(i..).unwrap_or("")
}

fn strip_ansi_and_controls(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == 0x1b {
            i = skip_strip_escape(bytes, i);
            continue;
        }
        let Some(rest) = raw.get(i..) else {
            break;
        };
        let Some(ch) = rest.chars().next() else {
            break;
        };
        i += ch.len_utf8();
        match ch {
            '\r' => {
                if bytes.get(i) != Some(&b'\n') {
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn skip_strip_escape(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    match bytes.get(i).copied() {
        Some(b'[') => {
            i += 1;
            while let Some(&b) = bytes.get(i) {
                i += 1;
                if (0x40..=0x7e).contains(&b) {
                    break;
                }
            }
        }
        Some(b']') => {
            i += 1;
            while let Some(&b) = bytes.get(i) {
                if b == 0x07 {
                    i += 1;
                    break;
                }
                if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    i += 2;
                    break;
                }
                i += 1;
            }
        }
        Some(_) => {
            i += 1;
        }
        None => {}
    }
    i
}
