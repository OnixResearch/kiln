// r[verify kiln.schedules.dst]
// r[verify kiln.schedules.dst.scenario.new_york]
#[test]
fn new_york_transitions_fire_once_per_intended_occurrence() {
    // 2026-03-08: 02:00 EST jumps to 03:00 EDT; 02:30 does not exist.
    let spring = super::cron("30 2 * * *", "America/New_York", &[]);
    assert_eq!(
        super::take(&spring, "2026-03-06T12:00:00Z", 4),
        [
            "2026-03-07T07:30:00Z", // 02:30 EST
            "2026-03-08T07:30:00Z", // nonexistent 02:30 fires once at 03:30 EDT
            "2026-03-09T06:30:00Z", // 02:30 EDT
            "2026-03-10T06:30:00Z",
        ]
    );
    // Two civil times collapsing onto one instant fire once; a gap time
    // never hides a later real time on the same day.
    let collapse = super::cron("30 2,3 * * *", "America/New_York", &[]);
    assert_eq!(
        super::take(&collapse, "2026-03-08T05:00:00Z", 2),
        ["2026-03-08T07:30:00Z", "2026-03-09T06:30:00Z"]
    );
    // Lord Howe's 30-minute gap: the shifted 02:15 (02:45) must not hide
    // the real 02:30 that follows it in civil order.
    let lord_howe = super::cron("15,30 2 4 10 *", "Australia/Lord_Howe", &[]);
    assert_eq!(
        super::take(&lord_howe, "2026-10-01T00:00:00Z", 3),
        [
            "2026-10-03T15:30:00Z",
            "2026-10-03T15:45:00Z",
            "2027-10-03T15:15:00Z"
        ]
    );
    // 2026-11-01: 02:00 EDT falls back to 01:00 EST; 01:30 occurs twice.
    let fall = super::cron("30 1 * * *", "America/New_York", &[]);
    assert_eq!(
        super::take(&fall, "2026-10-30T12:00:00Z", 4),
        [
            "2026-10-31T05:30:00Z", // 01:30 EDT
            "2026-11-01T05:30:00Z", // first 01:30 (EDT) only
            "2026-11-02T06:30:00Z", // 01:30 EST
            "2026-11-03T06:30:00Z",
        ]
    );
    // Starting inside the repeated hour does not fire the second 01:30.
    assert_eq!(
        fall.next_after(super::ms("2026-11-01T06:10:00Z"))
            .map(super::rfc)
            .as_deref(),
        Some("2026-11-02T06:30:00Z")
    );
    // Hourly entries keep strictly increasing instants across both days.
    let hourly = super::cron("0 * * * *", "America/New_York", &[]);
    let spring_day: Vec<u64> = hourly
        .occurrences(super::ms("2026-03-08T04:30:00Z"))
        .take(4)
        .collect();
    assert!(
        spring_day
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if b - a == 3_600_000))
    );
    let fall_day: Vec<u64> = hourly
        .occurrences(super::ms("2026-11-01T03:30:00Z"))
        .take(4)
        .collect();
    assert!(
        fall_day
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if b > a))
    );
}

// r[verify kiln.schedules.min_interval]
// r[verify kiln.schedules.min_interval.scenario.reject]
#[test]
fn minimum_interval_is_checked_across_the_horizon() {
    let start = super::ms("2026-10-30T00:00:00Z");
    let five = super::cron("*/5 * * * *", "UTC", &[]);
    assert!(five.check_min_interval(start, 300_000).is_ok());
    assert_eq!(
        five.check_min_interval(start, 600_000)
            .err()
            .map(|e| e.code),
        Some("schedule_min_interval")
    );
    // A list that is mostly spaced still fails on its closest pair.
    let close = super::cron("0,3,30 * * * *", "UTC", &[]);
    assert!(close.check_min_interval(start, 300_000).is_err());
    assert!(
        five.check_min_interval(start, 1_000).is_err(),
        "below the floor"
    );
    let never = super::cron("0 0 31 2 *", "UTC", &[]);
    assert_eq!(
        never
            .check_min_interval(start, 300_000)
            .err()
            .map(|e| e.code),
        Some("schedule_never_fires")
    );
    // DST does not create a spurious violation for a daily entry.
    let daily = super::cron("30 2 * * *", "America/New_York", &[]);
    assert!(daily.check_min_interval(start, 82_800_000).is_ok());
}

// r[verify kiln.schedules.no_catch_up]
// r[verify kiln.schedules.no_catch_up.scenario.restart]
#[test]
fn reservation_fires_skips_missed_windows_and_rejects_close_runs() {
    let nightly = super::cron("0 2 * * *", "UTC", &[]);
    let due = super::ms("2026-10-30T02:00:00Z");
    let next = super::ms("2026-10-31T02:00:00Z");
    assert_eq!(
        nightly.decide(due, None, due - 1, 300_000),
        Ok(super::super::Reservation::NotDue)
    );
    assert_eq!(
        nightly.decide(due, None, due + 1_000, 300_000),
        Ok(super::super::Reservation::Fire {
            occurrence_ms: due,
            next_due_ms: next
        })
    );
    // A restart three days later neither fires the stale due occurrence
    // nor the ones missed in between; the next due is after the restart.
    let restart = super::ms("2026-11-02T08:00:00Z");
    assert_eq!(
        nightly.decide(due, None, restart, 300_000),
        Ok(super::super::Reservation::Missed {
            occurrence_ms: due,
            next_due_ms: super::ms("2026-11-03T02:00:00Z")
        })
    );
    // Runtime minimum interval: a previous run closer than the minimum.
    assert_eq!(
        nightly.decide(due, Some(due - 60_000), due, 300_000),
        Ok(super::super::Reservation::TooClose {
            occurrence_ms: due,
            previous_ms: due - 60_000,
            next_due_ms: next
        })
    );
}
