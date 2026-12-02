//! Incremental `/v1/watch` batch decoding and HTTP polling.

const HTTP_STATUS_BAD_REQUEST: u16 = 400;
const HTTP_STATUS_GONE: u16 = 410;

/// Result of one `GET {prefix}/watch?since=<rv>` HTTP poll.
pub(crate) enum HttpOutcome {
    Batch(crate::cockpit::core::model::WatchPollBatch),
    GoneResync,
    Error,
}

fn decode_payload_json(item: &serde_json::Value) -> Option<Option<String>> {
    match item.get("payload_json") {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(text)) => Some(Some(text.clone())),
        Some(
            serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        ) => None,
    }
}

fn decode_frame(item: &serde_json::Value) -> Option<crate::cockpit::core::model::WatchEventFrame> {
    let rv = item.get("rv").and_then(serde_json::Value::as_u64)?;
    let kind = item
        .get("kind")
        .and_then(serde_json::Value::as_str)?
        .to_owned();
    let resource = item
        .get("resource")
        .and_then(serde_json::Value::as_str)?
        .to_owned();
    let key = item
        .get("key")
        .and_then(serde_json::Value::as_str)?
        .to_owned();
    let payload_json = decode_payload_json(item)?;
    Some(crate::cockpit::core::model::WatchEventFrame {
        rv,
        kind,
        resource,
        key,
        payload_json,
    })
}

fn decode_events(
    raw_events: &serde_json::Value,
) -> Option<Vec<crate::cockpit::core::model::WatchEventFrame>> {
    let arr = raw_events.as_array()?;
    if arr.len() > crate::cockpit::core::text::MAX_WATCH_EVENTS_PER_BATCH {
        return None;
    }
    arr.iter().map(decode_frame).collect()
}

/// Pure parser for `GET /v1/watch?since=<rv>` JSON responses, capturing typed
/// delta frames (with `payload_json`), `Bookmark` `rv` cursors, and `410` `resync_required`.
#[must_use]
pub(crate) fn decode_batch(raw: &str) -> Option<crate::cockpit::core::model::WatchPollBatch> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    if value.get("code").and_then(serde_json::Value::as_str) == Some("resync_required") {
        let head_rv = value
            .get("current_head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        return Some(crate::cockpit::core::model::WatchPollBatch {
            head_rv,
            bookmark_rv: 0,
            events: Vec::new(),
            is_resync_required: true,
        });
    }
    let head_rv = value.get("head_rv").and_then(serde_json::Value::as_u64)?;
    let mut bookmark_rv = value
        .pointer("/bookmark/rv")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(head_rv);
    let events = match value.get("events") {
        Some(raw_events) => decode_events(raw_events)?,
        None => Vec::new(),
    };
    for frame in &events {
        if frame.kind == "bookmark" || frame.resource == "bookmark" {
            bookmark_rv = bookmark_rv.max(frame.rv);
        }
    }
    Some(crate::cockpit::core::model::WatchPollBatch {
        head_rv,
        bookmark_rv,
        events,
        is_resync_required: false,
    })
}

/// Poll `GET {prefix}/watch?since=<rv>`, preserving incremental delta frames,
/// `Bookmark` `rv` cursors, and `410 Gone` full-resync responses.
#[must_use]
pub(crate) fn poll_http(client: &ureq::Agent, base_url: &str, since_rv: u64) -> HttpOutcome {
    let prefix = super::http::api_prefix(base_url);
    let url = format!("{base_url}{prefix}/watch?since={since_rv}");
    match client.get(&url).call() {
        Ok(resp) => resp
            .into_string()
            .ok()
            .and_then(|raw| decode_batch(&raw))
            .map_or(HttpOutcome::Error, HttpOutcome::Batch),
        Err(ureq::Error::Status(HTTP_STATUS_GONE | HTTP_STATUS_BAD_REQUEST, _)) => {
            HttpOutcome::GoneResync
        }
        Err(ureq::Error::Status(_, _) | ureq::Error::Transport(_)) => HttpOutcome::Error,
    }
}
