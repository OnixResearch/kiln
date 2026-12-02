//! Pure parsers and formatters for Slurm GRES, durations, and memory strings.

/// Parse a Slurm GRES specification (e.g. `gpu:4`, `gpu:a100:8(S:0-1)`, `gres/gpu:2`)
/// into total GPU count per node/job.
#[must_use]
pub fn parse_gres_gpu_count(raw: &str) -> u32 {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "(null)" || trimmed.eq_ignore_ascii_case("n/a") {
        return 0;
    }
    let mut total: u32 = 0;
    for entry in trimmed.split(',') {
        let token = entry.trim();
        let before_paren = token.split('(').next().unwrap_or(token).trim();
        let normalized = before_paren.strip_prefix("gres/").unwrap_or(before_paren);
        let parts: Vec<&str> = normalized.split(':').collect();
        if let Some(first) = parts.first()
            && first.eq_ignore_ascii_case("gpu")
            && let Some(last) = parts.last()
            && parts.len() >= 2
            && let Ok(count) = last.parse::<u32>()
        {
            total = total.saturating_add(count);
        }
    }
    total
}

/// Parse Slurm time limit (`infinite`, `D-HH:MM:SS`, `HH:MM:SS`, `MM:SS`, `MM`)
/// into minutes. Returns `None` for `infinite` / `UNLIMITED` / `NOT_SET`.
#[must_use]
pub fn parse_slurm_time_minutes(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("infinite")
        || trimmed.eq_ignore_ascii_case("unlimited")
        || trimmed.eq_ignore_ascii_case("not_set")
        || trimmed == "N/A"
    {
        return None;
    }
    let (days, rest) = match trimmed.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, trimmed),
    };
    let nums: Vec<u64> = rest
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let minutes: u64 = match nums.as_slice() {
        [mm] => days.saturating_mul(1_440).saturating_add(*mm),
        [mm, ss] => {
            if days > 0 {
                days.saturating_mul(1_440)
                    .saturating_add(mm.saturating_mul(60))
                    .saturating_add(*ss)
            } else {
                mm.saturating_add(u64::from(*ss > 0 && *mm == 0))
            }
        }
        [hh, mm, ss] => days
            .saturating_mul(1_440)
            .saturating_add(hh.saturating_mul(60))
            .saturating_add(*mm)
            .saturating_add(u64::from(*ss > 0 && days == 0 && *hh == 0 && *mm == 0)),
        _ => return None,
    };
    u32::try_from(minutes).ok()
}

/// Parse Slurm elapsed duration (`D-HH:MM:SS`, `HH:MM:SS`, `MM:SS`) into seconds.
#[must_use]
pub fn parse_slurm_duration_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "N/A" || trimmed == "INVALID" {
        return None;
    }
    let (days, rest) = match trimmed.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, trimmed),
    };
    let nums: Vec<u64> = rest
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    match nums.as_slice() {
        [mm, ss] => Some(
            days.saturating_mul(86_400)
                .saturating_add(mm.saturating_mul(60))
                .saturating_add(*ss),
        ),
        [hh, mm, ss] => Some(
            days.saturating_mul(86_400)
                .saturating_add(hh.saturating_mul(3_600))
                .saturating_add(mm.saturating_mul(60))
                .saturating_add(*ss),
        ),
        _ => None,
    }
}

/// Parse Slurm memory string (`32768M`, `32G`, `4000Mc`, `1T`, `4096`) into MiB.
#[must_use]
pub fn parse_slurm_memory_mb(raw: &str) -> u64 {
    let trimmed = raw.trim().trim_end_matches(['c', 'n', 'C', 'N']);
    if trimmed.is_empty() || trimmed == "N/A" || trimmed == "(null)" {
        return 0;
    }
    let (digits, multiplier_kb, should_divide_by_1024) = match trimmed.as_bytes().last() {
        Some(b'K' | b'k') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_u64,
            true,
        ),
        Some(b'M' | b'm') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_u64,
            false,
        ),
        Some(b'G' | b'g') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_024_u64,
            false,
        ),
        Some(b'T' | b't') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_024 * 1_024,
            false,
        ),
        _ => (trimmed, 1_u64, false),
    };
    let Ok(value) = digits.parse::<u64>() else {
        return 0;
    };
    if should_divide_by_1024 {
        value / 1_024
    } else {
        value.saturating_mul(multiplier_kb)
    }
}

pub(super) fn format_slurm_minutes(minutes: u32) -> String {
    let days = minutes / 1_440;
    let rem = minutes % 1_440;
    let hours = rem / 60;
    let mins = rem % 60;
    if days > 0 {
        format!("{days}-{hours:02}:{mins:02}:00")
    } else {
        format!("{hours:02}:{mins:02}:00")
    }
}
