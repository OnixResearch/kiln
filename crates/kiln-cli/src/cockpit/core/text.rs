//! Pure ANSI sanitization, display-width measurement, truncation, and gauges.

pub(crate) const CLAIM_RENEW_MINUTES: u64 = 30;
pub(crate) const GAUGE_WIDTH: usize = 10;
pub(crate) const COMPACT_GAUGE_WIDTH: usize = 6;
pub(crate) const MAX_CONDITIONS_SUMMARY: usize = 8;
pub(crate) const MAX_WATCH_EVENTS_PER_BATCH: usize = 512;
pub(crate) const SHORT_REV_CHARS: usize = 8;
pub(crate) const MAX_FILTER_CHARS: usize = 64;
pub(crate) const DEFAULT_TERMINAL_COLS: u16 = 110;
pub(crate) const DEFAULT_TERMINAL_ROWS: u16 = 32;
pub(crate) const WIDE_HEADER_MIN_COLS: usize = 120;
pub(crate) const MEDIUM_HEADER_MIN_COLS: usize = 96;
pub(crate) const STANDARD_HEADER_MIN_COLS: usize = 76;
pub(crate) const WIDE_TABS_MIN_COLS: usize = 148;
pub(crate) const MEDIUM_TABS_MIN_COLS: usize = 104;
pub(crate) const STANDARD_TABS_MIN_COLS: usize = 80;
pub(crate) const WIDE_MACHINES_MIN_COLS: usize = 118;
pub(crate) const MEDIUM_MACHINES_MIN_COLS: usize = 96;
pub(crate) const STANDARD_BODY_MIN_COLS: usize = 74;
pub(crate) const WIDE_FOOTER_MIN_COLS: usize = 118;
pub(crate) const STANDARD_FOOTER_MIN_COLS: usize = 72;
pub(crate) const WIDE_HELP_MIN_COLS: usize = 152;
pub(crate) const STANDARD_HELP_MIN_COLS: usize = 78;
pub(crate) const MAX_PANE_LIST_ROWS_WITH_PREVIEW: usize = 8;
pub(crate) const MAX_PANE_PREVIEW_LINES: usize = 8;
pub(crate) const PANE_CAPTURE_LINES: u32 = 20;
pub(crate) const MAX_ERROR_DETAIL_CHARS: usize = 120;
pub(crate) const PAGE_SCROLL_STEP: isize = 10;
const PERCENT_MAX: u64 = 100;

#[must_use]
pub(crate) fn contains_ci(haystack: &str, needle: &str) -> bool {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&trimmed.to_lowercase())
}

#[must_use]
pub(crate) fn bar_gauge(pct: u64) -> String {
    compact_bar_gauge(pct, GAUGE_WIDTH)
}

#[must_use]
pub(crate) fn compact_bar_gauge(pct: u64, gauge_width: usize) -> String {
    const PERCENT_MAX_USIZE: usize = 100;
    const PERCENT_HALF_ROUND_USIZE: usize = 50;
    let clamped = match usize::try_from(pct.min(PERCENT_MAX)) {
        Ok(value) => value,
        Err(_) => return format!("[{}]", "-".repeat(gauge_width)),
    };
    let scaled = clamped
        .saturating_mul(gauge_width)
        .saturating_add(PERCENT_HALF_ROUND_USIZE);
    let filled = scaled
        .checked_div(PERCENT_MAX_USIZE)
        .map_or(0, |val| val.min(gauge_width));
    let empty = gauge_width.saturating_sub(filled);
    format!("[{}{}]", "#".repeat(filled), "-".repeat(empty))
}

fn skip_csi_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for next in chars.by_ref() {
        if ('@'..='~').contains(&next) {
            break;
        }
    }
}

fn skip_string_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, has_c1_st: bool) {
    let mut was_prev_esc = false;
    for next in chars.by_ref() {
        let is_c1_end = has_c1_st && next == '\u{009C}';
        if next == '\x07' || is_c1_end || (was_prev_esc && next == '\\') {
            break;
        }
        was_prev_esc = next == '\x1b';
    }
}

fn skip_esc_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.peek().copied() {
        Some('[') => {
            let _consumed = chars.next();
            skip_csi_sequence(chars);
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let _consumed = chars.next();
            skip_string_sequence(chars, false);
        }
        Some(next) if (' '..='~').contains(&next) => {
            let _consumed = chars.next();
            if matches!(next, '(' | ')' | '*' | '+') {
                let _charset = chars.next();
            }
        }
        Some(_) | None => {}
    }
}

/// Pure ANSI/OSC/CSI/DCS escape sequence stripper so captured pane output and
/// remote status strings never leak raw escape fragments or control characters.
#[must_use]
pub(crate) fn strip_ansi_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    for _ in 0..raw.len() {
        let Some(ch) = chars.next() else {
            break;
        };
        match ch {
            '\x1b' => skip_esc_sequence(&mut chars),
            '\u{009B}' => skip_csi_sequence(&mut chars),
            '\u{009D}' | '\u{0090}' | '\u{0098}' | '\u{009E}' | '\u{009F}' => {
                skip_string_sequence(&mut chars, true);
            }
            other if !other.is_control() => out.push(other),
            _ => {}
        }
    }
    out
}

#[must_use]
pub(crate) fn clean_inline(raw: &str) -> String {
    strip_ansi_escapes(raw).trim().to_owned()
}

#[must_use]
pub(crate) fn short_rev(rev: &str) -> String {
    rev.chars()
        .filter(|ch| !ch.is_control())
        .take(SHORT_REV_CHARS)
        .collect()
}

/// Conservative terminal cell width for a single non-control Unicode scalar value.
#[must_use]
pub(crate) fn char_display_width(ch: char) -> usize {
    if ch.is_control() {
        return 0;
    }
    let cp = u32::from(ch);
    if is_zero_width_codepoint(cp) {
        return 0;
    }
    if is_wide_codepoint(cp) {
        return 2;
    }
    1
}

const fn is_zero_width_codepoint(cp: u32) -> bool {
    matches!(
        cp,
        0x00AD
            | 0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061C
            | 0x064B..=0x065F
            | 0x0670
            | 0x1160..=0x11FF
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    )
}

const fn is_wide_codepoint(cp: u32) -> bool {
    matches!(
        cp,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x25FD..=0x25FE
            | 0x2600..=0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F170..=0x1F251
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

#[must_use]
pub(crate) fn display_width(input: &str) -> usize {
    input.chars().map(char_display_width).sum()
}

/// Sanitize ANSI/control characters and truncate `input` so its terminal display
/// width never exceeds `max_cols`.
#[must_use]
pub(crate) fn truncate_to_width(input: &str, max_cols: usize) -> String {
    let clean = strip_ansi_escapes(input);
    let mut out = String::with_capacity(clean.len().min(max_cols.saturating_mul(4)));
    let mut used = 0usize;
    for ch in clean.chars() {
        let width = char_display_width(ch);
        if used.saturating_add(width) > max_cols {
            break;
        }
        out.push(ch);
        used = used.saturating_add(width);
    }
    out
}

/// Sanitize ANSI/control characters and keep the rightmost suffix of `input` that
/// fits within `max_cols`.
#[must_use]
pub(crate) fn tail_to_width(input: &str, max_cols: usize) -> String {
    let clean = strip_ansi_escapes(input);
    let mut chars: Vec<char> = Vec::with_capacity(clean.len().min(max_cols.saturating_mul(2)));
    let mut used = 0usize;
    for ch in clean.chars().rev() {
        let width = char_display_width(ch);
        if used.saturating_add(width) > max_cols {
            break;
        }
        chars.push(ch);
        used = used.saturating_add(width);
    }
    chars.into_iter().rev().collect()
}

/// Truncate or right-pad `input` with ASCII spaces to exact terminal width `target_cols`.
#[must_use]
pub(crate) fn pad_right_to_width(input: &str, target_cols: usize) -> String {
    let mut out = truncate_to_width(input, target_cols);
    let used = display_width(&out);
    if used < target_cols {
        out.push_str(&" ".repeat(target_cols.saturating_sub(used)));
    }
    out
}
