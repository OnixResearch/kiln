pub(crate) fn run_engine_poll_loop(
    context: &super::runtime::Context<'_>,
    poll_failed: &std::sync::atomic::AtomicBool,
) {
    while !context.stop.load(std::sync::atomic::Ordering::Acquire) {
        if poll_engine_once(context).is_err() {
            poll_failed.store(true, std::sync::atomic::Ordering::Release);
            context
                .stop
                .store(true, std::sync::atomic::Ordering::Release);
            if let Some(hub) = context.events {
                hub.wake_watcher();
            }
            break;
        }
        std::thread::park_timeout(std::time::Duration::from_millis(
            context.profile.bounds.poll_interval_ms,
        ));
    }
}

fn poll_engine_once(context: &super::runtime::Context<'_>) -> Result<(), ()> {
    let now = crate::engine::host_time_ms().map_err(|_| ())?;
    let now = i64::try_from(now).map_err(|_| ())?;
    let fleet_snapshot = context.fleet.map(|client| match client.live_claims() {
        Ok(claims) => crate::engine::FleetClaimsSnapshot::Available(claims),
        Err(()) => crate::engine::FleetClaimsSnapshot::Unavailable,
    });
    let notifications = {
        let mut engine = context.engine.lock().map_err(|_| ())?;
        if let Some(snapshot) = fleet_snapshot {
            engine.set_fleet_claims_snapshot(snapshot);
        }
        let notifications = engine.poll().map_err(|_| ())?;
        context
            .code_review
            .advance_queue(&mut *engine, now)
            .map_err(|_| ())?;
        notifications
    };
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    context
        .code_review
        .deliver_notifications(now)
        .map_err(|_| ())?;
    // One bounded serial executor: no HTTPS runs under Engine's
    // mutex and no detached deliveries accumulate across polls.
    for notification in notifications {
        let observation = notification.deliver().map_err(|_| ())?;
        context
            .engine
            .lock()
            .map_err(|_| ())?
            .record_notification(observation)
            .map_err(|_| ())?;
        if let Some(hub) = context.events {
            hub.wake_watcher();
        }
    }
    Ok(())
}

pub(crate) fn run_feed_refresh_loop(
    context: &super::runtime::Context<'_>,
    feeds: &crate::profile::FeedsProfile,
    poll_failed: &std::sync::atomic::AtomicBool,
) {
    while !context.stop.load(std::sync::atomic::Ordering::Acquire) {
        if refresh_due_feeds_once(context, feeds).is_err() {
            poll_failed.store(true, std::sync::atomic::Ordering::Release);
            context
                .stop
                .store(true, std::sync::atomic::Ordering::Release);
            break;
        }
        std::thread::park_timeout(super::runtime::FEED_REFRESH_TICK);
    }
}

fn refresh_due_feeds_once(
    context: &super::runtime::Context<'_>,
    feeds: &crate::profile::FeedsProfile,
) -> Result<(), ()> {
    let now = crate::engine::host_time_ms().map_err(|_| ())?;
    let due = {
        let engine = context.engine.lock().map_err(|_| ())?;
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
        let mut engine = context.engine.lock().map_err(|_| ())?;
        engine
            .record_feed_refresh(&feed.id, fetched, now)
            .map_err(|_| ())?;
    }
    Ok(())
}
