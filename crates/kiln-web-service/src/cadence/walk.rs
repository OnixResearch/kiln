//! Ascending DST-safe occurrence iterator over a compiled cron schedule.

const MAX_PENDING_INSTANTS: usize = 4_096;

fn set_bits(bits: u64) -> impl Iterator<Item = i8> {
    (0_i8..64).filter(move |value| bits & (1_u64 << value) != 0)
}

#[derive(Clone, Copy, Debug)]
enum Watermark {
    Unset,
    At(i64),
    Flushed,
}

/// Ascending occurrences. Civil candidates are walked in local order; a
/// candidate inside a DST gap fires at the wall time shifted by the gap and is
/// held until every earlier instant was emitted. Fold candidates fire at the
/// earlier instant. Equal instants are emitted once.
#[derive(Debug)]
pub struct Occurrences<'a> {
    cron: &'a super::Cron,
    after: Option<i64>,
    date: Option<jiff::civil::Date>,
    days: u32,
    pending: std::collections::BTreeSet<i64>,
    /// Instant of the latest unshifted candidate: later candidates never map
    /// below it, so pending instants up to it are final.
    watermark: Watermark,
    last: Option<i64>,
}

impl<'a> Occurrences<'a> {
    pub(super) fn new(cron: &'a super::Cron, after_ms: u64) -> Self {
        let after = i64::try_from(after_ms).ok();
        let start = after
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
            .map(|ts| ts.to_zoned(cron.zone.clone()).date());
        Self {
            cron,
            after,
            date: start,
            days: 0,
            pending: std::collections::BTreeSet::new(),
            watermark: Watermark::Unset,
            last: after,
        }
    }

    fn emit(&mut self) -> Option<u64> {
        for _ in 0..MAX_PENDING_INSTANTS {
            let first = self.pending.first().copied()?;
            match self.watermark {
                Watermark::Unset => return None,
                Watermark::At(limit) if first > limit => return None,
                Watermark::At(_) | Watermark::Flushed => {}
            }
            self.pending.remove(&first);
            if self.last.is_none_or(|last| first > last) {
                self.last = Some(first);
                return u64::try_from(first).ok();
            }
        }
        None
    }

    fn scan_day(&mut self, date: jiff::civil::Date) -> Option<()> {
        let after = self.after?;
        for hour in set_bits(self.cron.hours) {
            for minute in set_bits(self.cron.minutes) {
                let civil = jiff::civil::DateTime::new(
                    date.year(),
                    date.month(),
                    date.day(),
                    hour,
                    minute,
                    0,
                    0,
                )
                .ok()?;
                let ambiguous = self.cron.zone.to_ambiguous_timestamp(civil);
                let is_shifted =
                    matches!(ambiguous.offset(), jiff::tz::AmbiguousOffset::Gap { .. });
                let instant = ambiguous.compatible().ok()?.as_millisecond();
                if instant > after {
                    if self.pending.len() >= MAX_PENDING_INSTANTS {
                        return None;
                    }
                    self.pending.insert(instant);
                }
                if !is_shifted {
                    self.watermark = match self.watermark {
                        Watermark::Unset => Watermark::At(instant),
                        Watermark::At(current) => Watermark::At(current.max(instant)),
                        Watermark::Flushed => Watermark::Flushed,
                    };
                }
            }
        }
        Some(())
    }
}

impl Iterator for Occurrences<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        for _ in 0..=super::MAX_SEARCH_DAYS {
            if let Some(found) = self.emit() {
                return Some(found);
            }
            let Some(date) = self.date.filter(|_| self.days < super::MAX_SEARCH_DAYS) else {
                // Search bound reached: flush held gap instants in order.
                self.watermark = Watermark::Flushed;
                return self.emit();
            };
            self.days = self.days.saturating_add(1);
            self.date = date.tomorrow().ok();
            if self.cron.day_matches(date) && self.scan_day(date).is_none() {
                self.date = None;
            }
        }
        self.watermark = Watermark::Flushed;
        self.emit()
    }
}
