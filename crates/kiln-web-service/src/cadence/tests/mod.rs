mod dst;

pub(super) fn spec(expression: &str, timezone: &str) -> super::CronSchedule {
    super::CronSchedule {
        expression: expression.into(),
        timezone: timezone.into(),
    }
}

pub(super) fn cron(expression: &str, timezone: &str, identity: &[&str]) -> super::Cron {
    super::compile(&spec(expression, timezone), identity)
        .unwrap_or_else(|e| unreachable!("fixture compiles: {e}"))
}

pub(super) fn ms(text: &str) -> u64 {
    let parsed: jiff::Timestamp = text
        .parse()
        .unwrap_or_else(|e| unreachable!("fixture timestamp: {e}"));
    u64::try_from(parsed.as_millisecond())
        .unwrap_or_else(|e| unreachable!("positive fixture timestamp: {e}"))
}

pub(super) fn rfc(instant: u64) -> String {
    let signed =
        i64::try_from(instant).unwrap_or_else(|e| unreachable!("in-range fixture timestamp: {e}"));
    jiff::Timestamp::from_millisecond(signed)
        .unwrap_or_else(|e| unreachable!("valid fixture timestamp: {e}"))
        .to_string()
}

pub(super) fn take(cron: &super::Cron, after: &str, count: usize) -> Vec<String> {
    cron.occurrences(ms(after)).take(count).map(rfc).collect()
}

#[test]
fn exact_expressions_and_names_compile_unchanged() {
    let weekdays = cron("0 9 * * MON-FRI", "UTC", &["p", "s"]);
    assert_eq!(weekdays.resolved(), "0 9 * * MON-FRI");
    assert_eq!(
        take(&weekdays, "2026-10-30T09:00:00Z", 3),
        [
            "2026-11-02T09:00:00Z",
            "2026-11-03T09:00:00Z",
            "2026-11-04T09:00:00Z"
        ]
    );
    let stepped = cron("*/20 1-2 * JAN,feb *", "UTC", &[]);
    assert_eq!(
        take(&stepped, "2026-01-01T00:00:00Z", 4),
        [
            "2026-01-01T01:00:00Z",
            "2026-01-01T01:20:00Z",
            "2026-01-01T01:40:00Z",
            "2026-01-01T02:00:00Z"
        ]
    );
    // Vixie rule: restricted day of month and day of week combine with OR;
    // 7 is Sunday.
    let either = cron("0 0 13 * 7", "UTC", &[]);
    assert_eq!(
        take(&either, "2026-11-01T12:00:00Z", 3),
        [
            "2026-11-08T00:00:00Z",
            "2026-11-13T00:00:00Z",
            "2026-11-15T00:00:00Z"
        ]
    );
    // A leap-day entry is found beyond one year.
    let leap = cron("0 12 29 2 *", "UTC", &[]);
    assert_eq!(
        leap.next_after(ms("2026-03-01T00:00:00Z"))
            .map(rfc)
            .as_deref(),
        Some("2028-02-29T12:00:00Z")
    );
}

// r[verify kiln.schedules.cron]
#[test]
fn malformed_expressions_and_time_zones_are_rejected() {
    for bad in [
        "",
        "* * * *",
        "* * * * * *",
        "60 * * * *",
        "* 24 * * *",
        "* * 0 * *",
        "* * * 13 *",
        "* * * * 8",
        "5-1 * * * *",
        "*/0 * * * *",
        "*/61 * * * *",
        "H(5) * * * *",
        "H(9-1) * * * *",
        "L * * * *",
        "? * * * *",
        "1,,2 * * * *",
    ] {
        assert!(super::compile(&spec(bad, "UTC"), &[]).is_err(), "{bad}");
    }
    assert!(super::compile(&spec("0 0 * * *", "Mars/Olympus"), &[]).is_err());
    assert!(super::compile(&spec("0 0 * * *", "america/new_york"), &[]).is_err());
    assert!(super::compile(&spec("0 0 * * *", ""), &[]).is_err());
    assert!(super::compile(&spec("0 0 * * *", "America/New_York"), &[]).is_ok());
    let long = format!("{} * * * *", vec!["1"; 65].join(","));
    assert!(super::compile(&spec(&long, "UTC"), &[]).is_err());
    // Deserialization defaults the time zone and refuses unknown keys.
    let parsed: Result<super::CronSchedule, _> =
        serde_json::from_str(r#"{"expression":"0 0 * * *"}"#);
    assert!(parsed.is_ok_and(|entry| entry.timezone == "UTC"));
    assert!(
        serde_json::from_str::<super::CronSchedule>(r#"{"expression":"0 0 * * *","tz":"UTC"}"#)
            .is_err()
    );
}

// r[verify kiln.schedules.hash]
// r[verify kiln.schedules.hash.scenario.restart]
// r[verify kiln.schedules.hash.scenario.identity]
#[test]
fn hash_spreading_is_stable_and_follows_only_identity() {
    let expression = "H H(2-5) * * H";
    let first = cron(expression, "UTC", &["project", "nightly"]);
    // A fresh compilation (restart) resolves identically.
    let again = cron(expression, "UTC", &["project", "nightly"]);
    assert_eq!(first.resolved(), again.resolved());
    assert_eq!(
        take(&first, "2026-10-30T00:00:00Z", 5),
        take(&again, "2026-10-30T00:00:00Z", 5)
    );
    // Pinned values: BLAKE3 identity hashing is part of the contract, so
    // an upgrade can never silently move hashed schedules.
    assert_eq!(first.resolved(), "44 3 * * 5");
    let resolved: Vec<&str> = first.resolved().split(' ').collect();
    let hour: u8 = resolved
        .get(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| unreachable!("resolved hour field"));
    assert!((2..=5).contains(&hour));
    // Changing the project or schedule identity recomputes the values.
    let identities = [
        ["project", "weekly"],
        ["other", "nightly"],
        ["projec", "tnightly"],
    ];
    let changed = identities
        .iter()
        .filter(|identity| {
            cron(expression, "UTC", identity.as_slice()).resolved() != first.resolved()
        })
        .count();
    assert!(changed >= 2, "distinct identities spread across values");
    // H/S keeps the step and hashes only the offset.
    let stepped = cron("H/15 * * * *", "UTC", &["project", "nightly"]);
    let minutes: Vec<u64> = stepped
        .occurrences(ms("2026-10-30T00:00:00Z"))
        .take(4)
        .collect();
    assert!(
        minutes
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if b - a == 15 * 60_000))
    );
    // H in day of month stays within 1-28.
    for name in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        let monthly = cron("0 0 H * *", "UTC", &[name]);
        let day: u8 = monthly
            .resolved()
            .split(' ')
            .nth(2)
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| unreachable!("resolved day field for {name}"));
        assert!((1..=28).contains(&day), "{name}");
    }
}
