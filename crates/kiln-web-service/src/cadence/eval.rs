//! Compiled cron schedule evaluation and reservation decisions.

const MILLISECONDS_PER_DAY: u64 = 86_400_000;

pub(super) struct CronFields {
    pub minutes: u64,
    pub hours: u64,
    pub days: u64,
    pub months: u64,
    pub weekdays: u64,
    pub is_day_star: bool,
    pub is_weekday_star: bool,
}

/// A compiled schedule bound to its time zone and `H` identity.
#[derive(Clone, Debug)]
pub struct Cron {
    pub(super) minutes: u64,
    pub(super) hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    is_day_star: bool,
    is_weekday_star: bool,
    pub(super) zone: jiff::tz::TimeZone,
    resolved: String,
}

impl Cron {
    pub(super) fn new(fields: CronFields, zone: jiff::tz::TimeZone, resolved: String) -> Self {
        Self {
            minutes: fields.minutes,
            hours: fields.hours,
            days: fields.days,
            months: fields.months,
            weekdays: fields.weekdays,
            is_day_star: fields.is_day_star,
            is_weekday_star: fields.is_weekday_star,
            zone,
            resolved,
        }
    }

    /// The expression with every `H` resolved; exact expressions are unchanged.
    #[must_use]
    pub fn resolved(&self) -> &str {
        &self.resolved
    }

    pub(super) fn day_matches(&self, date: jiff::civil::Date) -> bool {
        let is_day = self.days & (1_u64 << date.day()) != 0;
        let is_weekday = self.weekdays & (1_u64 << date.weekday().to_sunday_zero_offset()) != 0;
        if self.months & (1_u64 << date.month()) == 0 {
            return false;
        }
        match (self.is_day_star, self.is_weekday_star) {
            (true, true) => true,
            (true, false) => is_weekday,
            (false, true) => is_day,
            (false, false) => is_day || is_weekday,
        }
    }

    /// Occurrences strictly after `after_ms`, ascending, within [`super::MAX_SEARCH_DAYS`].
    #[must_use]
    pub fn occurrences(&self, after_ms: u64) -> super::Occurrences<'_> {
        super::walk::Occurrences::new(self, after_ms)
    }

    // r[impl kiln.schedules.dst]
    /// The first occurrence strictly after `after_ms`.
    #[must_use]
    pub fn next_after(&self, after_ms: u64) -> Option<u64> {
        self.occurrences(after_ms).next()
    }

    // r[impl kiln.schedules.min_interval]
    /// Reject consecutive occurrences closer than `min_interval_ms` across
    /// [`super::CHECK_HORIZON_DAYS`] from `start_ms` (at most [`super::CHECK_MAX_OCCURRENCES`]),
    /// and entries that never fire within [`super::MAX_SEARCH_DAYS`].
    pub fn check_min_interval(
        &self,
        start_ms: u64,
        min_interval_ms: u64,
    ) -> Result<(), super::ScheduleError> {
        if !(super::CRON_MIN_INTERVAL_FLOOR_MS..=super::MAX_MIN_INTERVAL_MS)
            .contains(&min_interval_ms)
        {
            return super::fail(
                "schedule_min_interval",
                format!(
                    "minimum interval must be {}..={} ms",
                    super::CRON_MIN_INTERVAL_FLOOR_MS,
                    super::MAX_MIN_INTERVAL_MS
                ),
            );
        }
        let horizon =
            start_ms.saturating_add(super::CHECK_HORIZON_DAYS.saturating_mul(MILLISECONDS_PER_DAY));
        let mut occurrences = self.occurrences(start_ms);
        let Some(mut previous) = occurrences.next() else {
            return super::fail("schedule_never_fires", "expression has no occurrence");
        };
        for _ in 1..super::CHECK_MAX_OCCURRENCES {
            let Some(next) = occurrences.next() else {
                break;
            };
            if next.saturating_sub(previous) < min_interval_ms {
                return super::fail(
                    "schedule_min_interval",
                    format!(
                        "occurrences at {previous} and {next} ms are closer than {min_interval_ms} ms"
                    ),
                );
            }
            if next > horizon {
                break;
            }
            previous = next;
        }
        Ok(())
    }

    // r[impl kiln.schedules.no_catch_up]
    // r[impl kiln.schedules.min_interval]
    /// Decide a retained due occurrence at `now_ms`. Every outcome other than
    /// `NotDue` advances to the first occurrence strictly after `now_ms`, so
    /// occurrences missed while the service was down are never replayed.
    pub fn decide(
        &self,
        due_ms: u64,
        last_fired_ms: Option<u64>,
        now_ms: u64,
        min_interval_ms: u64,
    ) -> Result<Reservation, super::ScheduleError> {
        if now_ms < due_ms {
            return Ok(Reservation::NotDue);
        }
        let Some(next_due_ms) = self
            .next_after(now_ms)
            .filter(|next| *next <= super::MAX_TIMESTAMP_MS)
        else {
            return super::fail("schedule_never_fires", "no later occurrence");
        };
        // An occurrence older than one minimum interval was missed (downtime
        // or a slow poll); running it now would be catch-up.
        if now_ms.saturating_sub(due_ms) >= min_interval_ms {
            return Ok(Reservation::Missed {
                occurrence_ms: due_ms,
                next_due_ms,
            });
        }
        if let Some(previous_ms) =
            last_fired_ms.filter(|previous| due_ms.saturating_sub(*previous) < min_interval_ms)
        {
            return Ok(Reservation::TooClose {
                occurrence_ms: due_ms,
                previous_ms,
                next_due_ms,
            });
        }
        Ok(Reservation::Fire {
            occurrence_ms: due_ms,
            next_due_ms,
        })
    }
}

/// The reservation-time decision for one retained due occurrence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reservation {
    NotDue,
    Fire {
        occurrence_ms: u64,
        next_due_ms: u64,
    },
    Missed {
        occurrence_ms: u64,
        next_due_ms: u64,
    },
    TooClose {
        occurrence_ms: u64,
        previous_ms: u64,
        next_due_ms: u64,
    },
}
