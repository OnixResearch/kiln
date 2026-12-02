//! Pure RFC 3339 / ISO-8601 UTC timestamp parsing and formatting.

const MIN_YEAR: i64 = 1970;
const MAX_YEAR: i64 = 9999;

/// Parse strict RFC 3339 / ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SS(.f+)?Z`) into Unix milliseconds.
#[must_use]
pub fn parse_iso8601_millis(value: &str) -> Option<u64> {
    let stripped = value.strip_suffix('Z')?;
    let (main, frac) = match stripped.split_once('.') {
        Some((main, frac)) => (main, Some(frac)),
        None => (stripped, None),
    };
    let (year, month, day, hour, minute, second) = parse_datetime_parts(main.as_bytes())?;
    let subsec_ms = parse_subsec_millis(frac)?;
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let base_ms = u64::try_from(seconds).ok()?.checked_mul(1_000)?;
    base_ms.checked_add(subsec_ms)
}

fn parse_datetime_parts(bytes: &[u8]) -> Option<(i64, i64, i64, i64, i64, i64)> {
    if bytes.len() != 19
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year = parse_digits(bytes, 0, 4)?;
    let month = parse_digits(bytes, 5, 2)?;
    let day = parse_digits(bytes, 8, 2)?;
    let hour = parse_digits(bytes, 11, 2)?;
    let minute = parse_digits(bytes, 14, 2)?;
    let second = parse_digits(bytes, 17, 2)?;
    let max_day = days_in_month(year, month)?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year)
        || !(1..=max_day).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    Some((year, month, day, hour, minute, second))
}

fn parse_digits(bytes: &[u8], start: usize, len: usize) -> Option<i64> {
    let slice = bytes.get(start..start + len)?;
    if !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    core::str::from_utf8(slice).ok()?.parse::<i64>().ok()
}

fn parse_subsec_millis(frac: Option<&str>) -> Option<u64> {
    let Some(digits) = frac else {
        return Some(0);
    };
    if digits.is_empty() || digits.len() > 9 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let raw = digits.as_bytes();
    let d0 = u64::from(raw.first().copied().unwrap_or(b'0') - b'0');
    let d1 = u64::from(raw.get(1).copied().unwrap_or(b'0') - b'0');
    let d2 = u64::from(raw.get(2).copied().unwrap_or(b'0') - b'0');
    Some(d0 * 100 + d1 * 10 + d2)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: i64, month: i64) -> Option<i64> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => {
            let is_leap_year = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            Some(if is_leap_year { 29 } else { 28 })
        }
        _ => None,
    }
}

/// Format Unix milliseconds as strict RFC 3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_rfc3339_utc(ms: u64) -> kiln_provider_api::PortResult<String> {
    let seconds = i64::try_from(ms / 1_000).map_err(|_| {
        crate::domain(
            "linear_timestamp",
            "timestamp",
            "timestamp exceeds supported range",
        )
    })?;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return Err(crate::domain(
            "linear_timestamp",
            "timestamp",
            "timestamp is outside supported 1970..=9999 range",
        ));
    }
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso8601_millis_and_rfc3339_roundtrip_and_reject_invalid() {
        let ms = super::parse_iso8601_millis("2026-12-02T14:30:05.123Z")
            .unwrap_or_else(|| unreachable!("valid ISO-8601 timestamp"));
        assert_eq!(ms % 1_000, 123);
        assert_eq!(
            super::format_rfc3339_utc(ms).unwrap_or_else(|_| unreachable!()),
            "2026-12-02T14:30:05Z"
        );
        let no_frac = super::parse_iso8601_millis("2026-12-02T14:30:05Z")
            .unwrap_or_else(|| unreachable!("valid ISO-8601 timestamp"));
        assert_eq!(ms - no_frac, 123);
        assert!(super::parse_iso8601_millis("2026-02-29T00:00:00Z").is_none());
        assert!(super::parse_iso8601_millis("2024-02-29T00:00:00Z").is_some());
        assert!(super::parse_iso8601_millis("not-a-timestamp").is_none());
    }
}
