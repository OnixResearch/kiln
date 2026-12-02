//! Calendar (cron) schedules in IANA time zones with deterministic `H`
//! spreading.
//!
//! Pure: callers supply every clock reading. Time zones come only from the
//! exactly pinned bundled database (`jiff` `tzdb-bundle-always`), never from
//! host zoneinfo or `TZ`, so every replica computes identical instants.
//!
//! Grammar: five fields (minute, hour, day of month, month, day of week). Items
//! are `*`, `N`, `N-M`, `*/S`, `N-M/S`, `N/S` and comma lists; month and day
//! names (`JAN`, `MON`) are accepted. `H`, `H(a-b)`, `H/S` and `H(a-b)/S` pick
//! values from a BLAKE3 hash of the schedule identity. Day of month and day of
//! week combine with the Vixie rule: when both are restricted, either matches.

mod eval;
mod spread;
mod syntax;
#[cfg(test)]
mod tests;
mod walk;

pub use self::eval::{Cron, Reservation};
pub use self::syntax::compile;
pub use self::walk::Occurrences;

/// Time zone used when an entry names none.
pub const DEFAULT_TIMEZONE: &str = "UTC";
/// Bytes per cron expression.
pub const MAX_CRON_BYTES: usize = 256;
/// Comma-separated items per cron field.
pub const MAX_CRON_ITEMS: usize = 64;
/// Bytes per IANA time-zone name.
pub const MAX_TIMEZONE_BYTES: usize = 64;
/// Lowest admitted minimum interval: cron resolution is one minute.
pub const CRON_MIN_INTERVAL_FLOOR_MS: u64 = 60_000;
/// Default minimum interval between occurrences (five minutes).
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 300_000;
/// Highest admitted minimum interval (one year).
pub const MAX_MIN_INTERVAL_MS: u64 = 31_536_000_000;
/// Local days searched for the next occurrence: four years and slack, so a
/// 29 February entry is always found.
pub const MAX_SEARCH_DAYS: u32 = 1_470;
/// Review horizon for the minimum-interval check.
pub const CHECK_HORIZON_DAYS: u64 = 400;
/// Occurrences examined by one minimum-interval check.
pub const CHECK_MAX_OCCURRENCES: usize = 200_000;
/// Largest admitted timestamp (the JSON-safe integer bound used by retained state).
pub const MAX_TIMESTAMP_MS: u64 = 9_007_199_254_740_991;

/// The pinned bundled IANA database; host zoneinfo is never consulted.
static BUNDLED: std::sync::LazyLock<jiff::tz::TimeZoneDatabase> =
    std::sync::LazyLock::new(jiff::tz::TimeZoneDatabase::bundled);

fn default_timezone() -> String {
    DEFAULT_TIMEZONE.into()
}

/// One reviewed calendar entry.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CronSchedule {
    pub expression: String,
    #[serde(default = "default_timezone")]
    pub timezone: String,
}

/// Admission or evaluation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduleError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

pub(super) fn fail<T>(code: &'static str, message: impl Into<String>) -> Result<T, ScheduleError> {
    Err(ScheduleError {
        code,
        message: message.into(),
    })
}

// r[impl kiln.schedules.cron]
/// Resolve an exact IANA name from the bundled database. Names must be spelled
/// canonically (case-sensitive), so one entry has one identity.
pub fn time_zone(name: &str) -> Result<jiff::tz::TimeZone, ScheduleError> {
    if name.is_empty() || name.len() > MAX_TIMEZONE_BYTES {
        return fail(
            "schedule_timezone",
            "time zone name length is outside 1..=64",
        );
    }
    let zone = BUNDLED.get(name).or_else(|_| {
        fail(
            "schedule_timezone",
            format!("unknown IANA time zone {name}"),
        )
    })?;
    if zone.iana_name() != Some(name) {
        return fail(
            "schedule_timezone",
            format!("time zone {name} must be spelled exactly as the IANA name"),
        );
    }
    Ok(zone)
}
