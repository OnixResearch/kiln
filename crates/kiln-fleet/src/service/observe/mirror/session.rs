//! Subscription lifecycle and coalesced snapshot refreshes against Herdr Core.

/// Own one subscription lifetime. The caller invalidates on return and reconnects.
/// A missed notification invalidates immediately, until another list succeeds.
pub(crate) fn run(
    socket: &std::path::Path,
    version: &str,
    host_aliases: &std::collections::BTreeMap<String, String>,
    mut update: impl FnMut(Option<std::collections::BTreeMap<String, super::summary::CoreHost>>),
) -> Result<(), &'static str> {
    let mut stream = super::link::Connection::hello(socket, version)?;
    let _: super::wire::Subscription = stream.call(super::wire::SUBSCRIBE, 3)?;
    // Subscribe before taking the baseline. Anything changing during the list
    // then has a notification buffered on the independent subscription.
    update(Some(snapshot(socket, version, host_aliases)?));

    let mut liveness_ms =
        crate::runtime::now_monotonic_ms().saturating_add(super::wire::STREAM_TIMEOUT_MS);
    let mut refresh_at_ms: Option<u64> = None;
    let mut is_invalidated = false;
    loop {
        let now_ms = crate::runtime::now_monotonic_ms();
        if now_ms >= liveness_ms {
            return Err("Core subscription timeout");
        }
        if refresh_at_ms.is_some_and(|when| now_ms >= when) {
            update(Some(snapshot(socket, version, host_aliases)?));
            refresh_at_ms = None;
            is_invalidated = false;
            continue;
        }
        let deadline_ms = refresh_at_ms.map_or(liveness_ms, |when| liveness_ms.min(when));
        if !stream.frame(deadline_ms)? {
            if refresh_at_ms.is_some_and(|when| when <= liveness_ms) {
                update(Some(snapshot(socket, version, host_aliases)?));
                refresh_at_ms = None;
                is_invalidated = false;
                continue;
            }
            return Err("Core subscription timeout");
        }
        let notice: super::wire::Notification = stream.decode()?;
        if notice.id.is_some() {
            return Err("invalid Core notification");
        }
        if matches!(notice.method, super::wire::Notice::Missed) && !is_invalidated {
            update(None);
            is_invalidated = true;
        }
        let after_ms = crate::runtime::now_monotonic_ms();
        liveness_ms = after_ms.saturating_add(super::wire::STREAM_TIMEOUT_MS);
        // Bound work even under a continuous event burst. Heartbeats also
        // refresh because a remote can disconnect without a terminal event.
        refresh_at_ms.get_or_insert(after_ms.saturating_add(super::wire::COALESCE_MS));
    }
}

fn snapshot(
    socket: &std::path::Path,
    version: &str,
    aliases: &std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, super::summary::CoreHost>, &'static str> {
    let mut connection = super::link::Connection::hello(socket, version)?;
    let list: super::wire::TerminalList<'_> = connection.call(super::wire::LIST, 2)?;
    Ok(super::summary::project(list, aliases))
}
