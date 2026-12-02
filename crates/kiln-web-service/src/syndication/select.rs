//! Subscription identity, refresh scheduling, and OPML outline extraction.

/// Extract bounded subscription URLs from an OPML 2.0 document.
///
/// Only outlines with an `xmlUrl` are returned. Labels use `text` or `title`.
/// Duplicate URLs are collapsed. DTD and entity declarations are refused.
pub fn parse_opml(
    bytes: &[u8],
    max_outlines: impl core::convert::TryInto<u64>,
) -> Result<Vec<(String, Option<String>)>, String> {
    let max_outlines_u64 = max_outlines
        .try_into()
        .map_err(|_| "OPML outline bound is invalid".to_owned())?;
    let max_outlines = usize::try_from(max_outlines_u64)
        .map_err(|_| "OPML outline bound is invalid".to_owned())?;
    if bytes.is_empty() || bytes.len() > super::ABSOLUTE_MAX_FEED_BYTES {
        return Err("OPML bytes are empty or exceed the absolute bound".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "OPML is not UTF-8")?;
    super::ingest::reject_unsafe_xml(text)?;
    let document = roxmltree::Document::parse(text).map_err(|_| "OPML XML is malformed")?;
    if document.root_element().tag_name().name() != "opml" {
        return Err("document is not OPML".into());
    }
    let cap = max_outlines.min(super::MAX_OPML_OUTLINES);
    let mut seen = std::collections::BTreeSet::new();
    let mut outlines = Vec::with_capacity(cap);
    for node in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "outline")
    {
        if outlines.len() >= max_outlines || outlines.len() >= super::MAX_OPML_OUTLINES {
            break;
        }
        let Some(url) = node.attribute("xmlUrl").map(str::trim) else {
            continue;
        };
        if url.is_empty() || url.len() > super::MAX_URL_BYTES || !seen.insert(url.to_string()) {
            continue;
        }
        let label = node
            .attribute("text")
            .or_else(|| node.attribute("title"))
            .map(super::ingest::clean_text)
            .filter(|label| !label.is_empty())
            .map(|label| super::ingest::truncate(&label, 128));
        outlines.push((url.to_string(), label));
    }
    if outlines.is_empty() {
        return Err("OPML contains no subscription outlines".into());
    }
    Ok(outlines)
}

/// Stable identity for one subscription URL.
#[must_use]
pub fn subscription_id(url: &str) -> String {
    blake3::hash(url.as_bytes()).to_hex().to_string()
}

/// Effective retry interval after consecutive failures.
#[must_use]
pub fn failure_backoff_ms(interval_ms: u64, failures: u32) -> u64 {
    if interval_ms == 0 {
        return 0;
    }
    let exponent = failures.min(6);
    interval_ms
        .saturating_mul(1_u64 << exponent)
        .min(super::MAX_REFRESH_INTERVAL_MS)
}

/// Whether a subscription is due for a background refresh.
#[must_use]
pub fn is_due(now_ms: u64, fetched_at_ms: Option<u64>, interval_ms: u64) -> bool {
    interval_ms != 0
        && fetched_at_ms.is_none_or(|fetched| now_ms.saturating_sub(fetched) >= interval_ms)
}

// r[impl kiln.web.feeds.subscriptions.scenario.background]
// r[impl kiln.web.feeds.subscriptions.scenario.pause]
/// Select due subscriptions, oldest attempt first, up to the per-tick bound.
#[must_use]
pub fn due_subscriptions<'a>(
    subscriptions: impl Iterator<Item = &'a super::FeedSubscription>,
    now_ms: u64,
    interval_ms: u64,
    limit: impl core::convert::TryInto<u64>,
) -> Vec<super::DueFeed> {
    let Ok(limit_u64) = limit.try_into() else {
        return Vec::new();
    };
    if interval_ms == 0 || limit_u64 == 0 {
        return Vec::new();
    }
    let mut due: Vec<(u64, super::DueFeed)> = subscriptions
        .filter(|subscription| {
            subscription.enabled
                && is_due(
                    now_ms,
                    subscription.fetched_at_ms,
                    failure_backoff_ms(interval_ms, subscription.failures),
                )
        })
        .map(|subscription| {
            (
                subscription.fetched_at_ms.unwrap_or(0),
                super::DueFeed {
                    id: subscription.id.clone(),
                    url: subscription.url.clone(),
                    etag: subscription.etag.clone(),
                    last_modified: subscription.last_modified.clone(),
                },
            )
        })
        .collect();
    due.sort_by_key(|(attempt, _)| *attempt);
    let mut remaining = limit_u64;
    due.into_iter()
        .take_while(|_| {
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            true
        })
        .map(|(_, feed)| feed)
        .collect()
}
