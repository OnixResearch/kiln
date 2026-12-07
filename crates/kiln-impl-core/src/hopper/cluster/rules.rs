//! Overlap evaluation, sender address parsing, and RFC 2822 timestamps.

// r[impl kiln.implementation.swarm.overlap]
/// Decide whether a prospective claim overlaps an open claim by another author.
///
/// A claim is open until a `RELEASE` article lists its message id in
/// `References`. Claims older than [`super::model::STALE_CLAIM_MS`] do not defer. Scopes
/// overlap under fleet scope containment (`overlaps`); a scope
/// that does not parse as a fleet scope falls back to exact equality. Only the
/// subject scope and references are inspected; bodies are ignored.
#[must_use]
pub fn evaluate_overlap(
    articles: &[super::model::ArticleView],
    author_from: &str,
    scope: &super::model::ClaimScope,
    now_ms: u64,
) -> super::model::OverlapDecision {
    let prospective = crate::fleet_scope::parse_scope(&scope.repository, &scope.scope).ok();
    let author = from_address(author_from);
    let mut released: alloc::collections::BTreeSet<&str> = alloc::collections::BTreeSet::new();
    for article in articles {
        if matches!(
            super::codec::parse_subject(&article.subject),
            super::model::ClaimArticle::Release(_)
        ) {
            for reference in &article.references {
                released.insert(reference.as_str());
            }
        }
    }
    let mut deferred: Option<(&super::model::ArticleView, u64)> = None;
    for article in articles {
        let super::model::ClaimArticle::Claim(observed) =
            super::codec::parse_subject(&article.subject)
        else {
            continue;
        };
        if !scopes_overlap(&observed, scope, prospective.as_ref())
            || from_address(&article.from) == author
            || released.contains(article.message_id.as_str())
        {
            continue;
        }
        let age = now_ms.saturating_sub(article.date_unix_ms);
        if age > super::model::STALE_CLAIM_MS {
            continue;
        }
        if deferred.is_none_or(|(current, _)| article.date_unix_ms > current.date_unix_ms) {
            deferred = Some((article, age));
        }
    }
    match deferred {
        Some((article, age)) => super::model::OverlapDecision::Deferred {
            message_id: article.message_id.clone(),
            author: article.from.clone(),
            age_ms: age,
        },
        None => super::model::OverlapDecision::Allowed,
    }
}

/// Observed and prospective scopes overlap under fleet containment when both
/// parse as fleet scopes, and by exact equality otherwise.
fn scopes_overlap(
    observed: &super::model::ClaimScope,
    scope: &super::model::ClaimScope,
    prospective: Option<&crate::fleet_scope::FleetScope>,
) -> bool {
    match (
        prospective,
        crate::fleet_scope::parse_scope(&observed.repository, &observed.scope).ok(),
    ) {
        (Some(prospective), Some(observed)) => crate::fleet_scope::overlaps(prospective, &observed),
        _ => observed == scope,
    }
}

/// Extract the address inside angle brackets, or the trimmed value.
#[must_use]
pub fn from_address(from: &str) -> &str {
    match (from.find('<'), from.rfind('>')) {
        (Some(start), Some(end)) if end > start => from
            .get(start.saturating_add(1)..end)
            .unwrap_or_else(|| from.trim()),
        _ => from.trim(),
    }
}

/// Parse an RFC 2822 date to Unix milliseconds.
///
/// Supports the form emitted by renews: an optional weekday, `DD Mon YYYY
/// HH:MM:SS` and a numeric or symbolic zone.
#[must_use]
pub fn parse_rfc2822_ms(value: &str) -> Option<u64> {
    let mut tokens = value.split_whitespace();
    let mut first = tokens.next()?;
    if first.ends_with(',') {
        first = tokens.next()?;
    }
    let day: u64 = first.parse().ok()?;
    let month = month(tokens.next()?)?;
    let year: u64 = tokens.next()?.parse().ok()?;
    let time = tokens.next()?;
    let zone = tokens.next()?;
    if !(1970..=9999).contains(&year) || !(1..=31).contains(&day) {
        return None;
    }
    let mut parts = time.split(':');
    let hour: u64 = parts.next()?.parse().ok()?;
    let minute: u64 = parts.next()?.parse().ok()?;
    let second: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_since_epoch(year, month, day)?;
    let time_of_day = hour
        .checked_mul(3_600)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?;
    let seconds = days.checked_mul(86_400)?.checked_add(time_of_day)?;
    let adjusted = i64::try_from(seconds)
        .ok()?
        .checked_sub(zone_offset_seconds(zone)?)?;
    u64::try_from(adjusted).ok()?.checked_mul(1_000)
}

fn zone_offset_seconds(zone: &str) -> Option<i64> {
    match zone {
        "GMT" | "UTC" | "UT" | "Z" => Some(0),
        _ => {
            let (sign, digits) = if let Some(digits) = zone.strip_prefix('+') {
                (1_i64, digits)
            } else {
                let digits = zone.strip_prefix('-')?;
                (-1_i64, digits)
            };
            if digits.len() != 4 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let (hours, minutes) = digits.split_at_checked(2)?;
            let hours: i64 = hours.parse().ok()?;
            let minutes: i64 = minutes.parse().ok()?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours
                .checked_mul(3_600)?
                .checked_add(minutes.checked_mul(60)?)?;
            sign.checked_mul(offset)
        }
    }
}

fn month(value: &str) -> Option<u64> {
    Some(match value {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

fn days_since_epoch(year: u64, month: u64, day: u64) -> Option<u64> {
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => return None,
    };
    if day > month_days {
        return None;
    }
    let mut days = 0_u64;
    for year_index in 1970..year {
        days = days.checked_add(if is_leap_year(year_index) { 366 } else { 365 })?;
    }
    for month_index in 1..month {
        let month_len = match month_index {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ if is_leap_year(year) => 29,
            _ => 28,
        };
        days = days.checked_add(month_len)?;
    }
    days.checked_add(day.checked_sub(1)?)
}

const fn is_leap_year(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}
