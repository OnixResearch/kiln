//! Monotonic watch endpoint, long-poll waiter, and SSE/JSON rendering.

use std::borrow::ToOwned;
use std::fmt::Write;

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.watch.monotonic]
    // r[impl kiln.fleet.watch.resume]
    // r[impl kiln.fleet.watch.too_old]
    pub(in crate::gateway) fn watch(
        &self,
        query: Option<&str>,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed = super::cursor::parse_watch_query(query)?;
        let deadline_ms = (parsed.wait_ms > 0)
            .then(|| crate::runtime::now_monotonic_ms().saturating_add(parsed.wait_ms));
        let outcome =
            self.poll_watch_events(parsed.since_rv, parsed.repo_filter.as_deref(), deadline_ms)?;
        render_watch_outcome(outcome, &parsed, now_ms)
    }

    fn poll_watch_events(
        &self,
        since_rv: u64,
        repo_filter: Option<&str>,
        deadline_ms: Option<u64>,
    ) -> Result<
        Result<(u64, Vec<kiln_fleet_core::watch::WatchEvent>), kiln_fleet_core::watch::WatchError>,
        crate::gateway::core::ReplyErr,
    > {
        let mut latest = None;
        for _ in 0..crate::gateway::core::MAX_WATCH_WAIT_SPINS {
            let epoch = self.watch_epoch();
            let mut pool = self.open("GET /v1/watch")?;
            let outcome = crate::gateway::core::checked_out_mut(&mut pool)?
                .fleet_watch_since(since_rv)
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
            if let Ok((_, ref events)) = outcome {
                let has_matched_any = match repo_filter {
                    Some(repo) => events.iter().any(|ev| watch_event_matches_repo(ev, repo)),
                    None => !events.is_empty(),
                };
                if !has_matched_any
                    && let Some(deadline) = deadline_ms
                    && self.wait_watch_change(epoch, deadline).is_some()
                {
                    latest = Some(outcome);
                    continue;
                }
            }
            return Ok(outcome);
        }
        latest.ok_or_else(|| {
            crate::gateway::core::err_reply(500, "fleet_watch", "watch poll exhausted spin budget")
        })
    }
}

fn render_watch_outcome(
    outcome: Result<
        (u64, Vec<kiln_fleet_core::watch::WatchEvent>),
        kiln_fleet_core::watch::WatchError,
    >,
    query: &super::cursor::WatchQuery,
    now_ms: u64,
) -> crate::gateway::core::Handled {
    match outcome {
        Ok((head_rv, events)) => render_watch_events(head_rv, events, query, now_ms),
        Err(error) => render_watch_error(error),
    }
}

fn render_watch_events(
    head_rv: u64,
    mut events: Vec<kiln_fleet_core::watch::WatchEvent>,
    query: &super::cursor::WatchQuery,
    now_ms: u64,
) -> crate::gateway::core::Handled {
    if let Some(ref repo) = query.repo_filter {
        events.retain(|ev| watch_event_matches_repo(ev, repo));
    }
    let bookmark = kiln_fleet_core::watch::WatchEvent {
        rv: head_rv,
        kind: kiln_fleet_core::watch::WatchEventKind::Bookmark,
        resource: kiln_fleet_core::watch::WatchResourceKind::Bookmark,
        key: "bookmark".to_owned(),
        observed_ms: now_ms,
        payload_json: None,
    };
    if query.is_sse_format {
        let body = format_watch_sse(&events, &bookmark)?;
        Ok(crate::http::Response::sse(body))
    } else {
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "head_rv": head_rv,
                "since_rv": query.since_rv,
                "events": events,
                "bookmark": bookmark,
            }),
        ))
    }
}

fn render_watch_error(error: kiln_fleet_core::watch::WatchError) -> crate::gateway::core::Handled {
    match error {
        kiln_fleet_core::watch::WatchError::TooOld {
            cursor_rv,
            oldest_rv,
            current_head_rv,
        } => Ok(crate::http::Response::new(
            410,
            serde_json::json!({
                "code": "resync_required",
                "error": format!(
                    "watch cursor rv {cursor_rv} was evicted (oldest retained rv {oldest_rv})"
                ),
                "cursor_rv": cursor_rv,
                "oldest_rv": oldest_rv,
                "current_head_rv": current_head_rv,
            }),
        )),
        kiln_fleet_core::watch::WatchError::CursorAhead {
            cursor_rv,
            current_head_rv,
        } => Err(crate::gateway::core::err_reply(
            400,
            "fleet_watch_cursor_ahead",
            format!("cursor rv {cursor_rv} exceeds current head rv {current_head_rv}"),
        )),
        kiln_fleet_core::watch::WatchError::InvalidEvent { field, message } => {
            Err(crate::gateway::core::err_reply(
                400,
                "fleet_watch_invalid",
                format!("{field}: {message}"),
            ))
        }
    }
}

fn format_watch_sse(
    events: &[kiln_fleet_core::watch::WatchEvent],
    bookmark: &kiln_fleet_core::watch::WatchEvent,
) -> Result<String, crate::gateway::core::ReplyErr> {
    let mut out = String::new();
    for event in events {
        let data = serde_json::to_string(event).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_watch_encode",
                format!("failed to serialize watch event: {error}"),
            )
        })?;
        writeln!(out, "id: {}\nevent: watch\ndata: {data}\n", event.rv).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_watch_format",
                format!("failed to format watch SSE output: {error}"),
            )
        })?;
    }
    let bm_data = serde_json::to_string(bookmark).map_err(|error| {
        crate::gateway::core::err_reply(
            500,
            "fleet_watch_encode",
            format!("failed to serialize watch bookmark: {error}"),
        )
    })?;
    writeln!(
        out,
        "id: {}\nevent: bookmark\ndata: {bm_data}\n",
        bookmark.rv
    )
    .map_err(|error| {
        crate::gateway::core::err_reply(
            500,
            "fleet_watch_format",
            format!("failed to format watch SSE bookmark: {error}"),
        )
    })?;
    Ok(out)
}

fn watch_event_matches_repo(event: &kiln_fleet_core::watch::WatchEvent, repo: &str) -> bool {
    let needle = repo.to_ascii_lowercase();
    if event.key.to_ascii_lowercase().contains(&needle) {
        return true;
    }
    event
        .payload_json
        .as_deref()
        .is_some_and(|payload| payload.to_ascii_lowercase().contains(&needle))
}
