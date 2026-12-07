const MAX_ENGINE_POLL_BACKOFF_MS: u64 = 30_000;
const MAX_FEED_REFRESH_BACKOFF_MS: u64 = 300_000;
const MIN_BACKOFF_BASE_MS: u64 = 50;
const MAX_BACKOFF_EXPONENT: u32 = 10;

pub(crate) fn next_backoff_delay(
    base_ms: u64,
    consecutive_failures: u32,
    max_ms: u64,
) -> std::time::Duration {
    if consecutive_failures == 0 {
        return std::time::Duration::from_millis(base_ms);
    }
    let shift = consecutive_failures
        .saturating_sub(1)
        .min(MAX_BACKOFF_EXPONENT);
    let multiplier = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    let backoff_ms = base_ms
        .max(MIN_BACKOFF_BASE_MS)
        .saturating_mul(multiplier)
        .min(max_ms);
    std::time::Duration::from_millis(backoff_ms)
}

fn run_loop_with_backoff<F, P>(
    label: &str,
    base_ms: u64,
    max_backoff_ms: u64,
    stop: &std::sync::atomic::AtomicBool,
    events: Option<&crate::server::bus::fanout::EventHub>,
    mut step: F,
    mut park: P,
) where
    F: FnMut() -> Result<(), String>,
    P: FnMut(std::time::Duration),
{
    let mut consecutive_failures: u32 = 0;
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let delay = match step() {
            Ok(()) => {
                if consecutive_failures > 0 {
                    eprintln!(
                        "kiln-web-service: {label} loop recovered after {consecutive_failures} transient error(s)"
                    );
                    consecutive_failures = 0;
                }
                std::time::Duration::from_millis(base_ms)
            }
            Err(error) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                let backoff = next_backoff_delay(base_ms, consecutive_failures, max_backoff_ms);
                eprintln!(
                    "kiln-web-service: warning: {label} loop degraded (attempt={consecutive_failures}, backoff_ms={}): {error}",
                    backoff.as_millis()
                );
                if let Some(hub) = events {
                    hub.wake_watcher();
                }
                backoff
            }
        };
        if stop.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        park(delay);
    }
}

pub(crate) fn run_engine_poll_loop(
    context: &super::runtime::Context<'_>,
    _poll_failed: &std::sync::atomic::AtomicBool,
) {
    run_loop_with_backoff(
        "engine poll",
        context.profile.bounds.poll_interval_ms,
        MAX_ENGINE_POLL_BACKOFF_MS,
        context.stop,
        context.events,
        || poll_engine_once(context),
        std::thread::park_timeout,
    );
}

// r[impl kiln.storage.web_lock_free_io]
fn poll_engine_once(context: &super::runtime::Context<'_>) -> Result<(), String> {
    let now = crate::engine::host_time_ms()?;
    let now = i64::try_from(now).map_err(|_| "engine poll clock overflow".to_owned())?;
    let fleet_snapshot = context.fleet.map(|client| match client.live_claims() {
        Ok(claims) => crate::engine::FleetClaimsSnapshot::Available(claims),
        Err(()) => crate::engine::FleetClaimsSnapshot::Unavailable,
    });
    if let Some(snapshot) = fleet_snapshot {
        let mut engine = context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        engine.set_fleet_claims_snapshot(snapshot);
    }
    let notifications = crate::engine::poll_engine_lock_free(context.engine)?;
    let review_pending = {
        let mut engine = context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        engine.with_deferred_port_io(|engine| {
            context.code_review.advance_queue(engine, now)?;
            Ok::<_, String>(engine.take_pending_finishes())
        })?
    };
    if !review_pending.is_empty() {
        crate::engine::Engine::dispatch_queued_lock_free(context.engine)?;
        let mut engine = context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        engine.complete_pending_finishes(review_pending)?;
    }
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    context.code_review.deliver_notifications(now)?;
    // One bounded serial executor: no HTTPS runs under Engine's
    // mutex and no detached deliveries accumulate across polls.
    for notification in notifications {
        let observation = notification
            .deliver()
            .map_err(|_| "notification delivery failed".to_owned())?;
        context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?
            .record_notification(observation)?;
        if let Some(hub) = context.events {
            hub.wake_watcher();
        }
    }
    Ok(())
}

pub(crate) fn run_feed_refresh_loop(
    context: &super::runtime::Context<'_>,
    feeds: &crate::profile::FeedsProfile,
    _poll_failed: &std::sync::atomic::AtomicBool,
) {
    let base_ms = u64::try_from(super::runtime::FEED_REFRESH_TICK.as_millis())
        .unwrap_or(10_000);
    run_loop_with_backoff(
        "feed refresh",
        base_ms,
        MAX_FEED_REFRESH_BACKOFF_MS,
        context.stop,
        None,
        || refresh_due_feeds_once(context, feeds),
        std::thread::park_timeout,
    );
}

fn refresh_due_feeds_once(
    context: &super::runtime::Context<'_>,
    feeds: &crate::profile::FeedsProfile,
) -> Result<(), String> {
    let now = crate::engine::host_time_ms()?;
    let due = {
        let engine = context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        engine.due_feeds(now)
    };
    for feed in due {
        let fetched = crate::feeds::fetch(
            &feed.url,
            crate::feeds::FetchOptions {
                max_bytes: feeds.max_feed_bytes,
                max_entries: feeds.max_entries_per_feed,
                max_redirects: feeds.max_redirects,
                timeout_seconds: feeds.timeout_seconds,
                allow_private: feeds.allow_private_destinations,
                etag: feed.etag.as_deref(),
                last_modified: feed.last_modified.as_deref(),
            },
        );
        let mut engine = context
            .engine
            .lock()
            .map_err(|_| "engine mutex poisoned".to_owned())?;
        engine.record_feed_refresh(&feed.id, fetched, now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn next_backoff_delay_grows_exponentially_and_caps() {
        assert_eq!(
            super::next_backoff_delay(100, 0, 5_000),
            std::time::Duration::from_millis(100)
        );
        assert_eq!(
            super::next_backoff_delay(100, 1, 5_000),
            std::time::Duration::from_millis(100)
        );
        assert_eq!(
            super::next_backoff_delay(100, 2, 5_000),
            std::time::Duration::from_millis(200)
        );
        assert_eq!(
            super::next_backoff_delay(100, 3, 5_000),
            std::time::Duration::from_millis(400)
        );
        assert_eq!(
            super::next_backoff_delay(100, 10, 5_000),
            std::time::Duration::from_millis(5_000)
        );
        // Zero base_ms still backs off with MIN_BACKOFF_BASE_MS.
        assert_eq!(
            super::next_backoff_delay(0, 1, 5_000),
            std::time::Duration::from_millis(super::MIN_BACKOFF_BASE_MS)
        );
    }

    #[test]
    fn poll_loop_survives_transient_errors_with_backoff_without_setting_stop() {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mut attempts = 0_u32;
        let mut delays = Vec::new();
        super::run_loop_with_backoff(
            "test poll",
            100,
            1_000,
            &stop,
            None,
            || {
                attempts = attempts.saturating_add(1);
                match attempts {
                    1..=3 => {
                        assert!(
                            !stop.load(std::sync::atomic::Ordering::Acquire),
                            "transient error must never set stop"
                        );
                        Err(format!("transient failure {attempts}"))
                    }
                    4 => Ok(()),
                    _ => {
                        stop.store(true, std::sync::atomic::Ordering::Release);
                        Ok(())
                    }
                }
            },
            |delay| delays.push(delay),
        );
        assert_eq!(attempts, 5);
        assert_eq!(
            delays,
            vec![
                std::time::Duration::from_millis(100),
                std::time::Duration::from_millis(200),
                std::time::Duration::from_millis(400),
                std::time::Duration::from_millis(100),
            ]
        );
    }
}
