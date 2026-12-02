//! Bounded RSS 2.0, RSS 1.0/RDF, and Atom XML parsing and text sanitization.

// r[impl kiln.web.feeds.security.scenario.malformed]
/// Parse RSS 2.0 or Atom into bounded text entries.
pub fn parse(
    bytes: &[u8],
    max_entries: impl core::convert::TryInto<u64>,
) -> Result<super::ParsedFeed, String> {
    let max_entries_u64 = max_entries
        .try_into()
        .map_err(|_| "external feed entry bound is invalid".to_owned())?;
    let max_entries = usize::try_from(max_entries_u64)
        .map_err(|_| "external feed entry bound is invalid".to_owned())?;
    if bytes.is_empty() || bytes.len() > super::ABSOLUTE_MAX_FEED_BYTES {
        return Err("external feed bytes are empty or exceed the absolute bound".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "external feed is not UTF-8")?;
    reject_unsafe_xml(text)?;
    let document =
        roxmltree::Document::parse(text).map_err(|_| "external feed XML is malformed")?;
    let root = document.root_element();
    depth_admitted(root)?;
    let root_name = root.tag_name().name();
    match root_name {
        "rss" => parse_rss(root, max_entries),
        "RDF" => parse_rdf(root, max_entries),
        "feed" => parse_atom(root, max_entries),
        _ => Err("external feed is not RSS, RSS 1.0/RDF or Atom".into()),
    }
}

fn depth_admitted(root: roxmltree::Node<'_, '_>) -> Result<(), String> {
    let mut stack = vec![(root, 0_usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > super::MAX_FEED_DEPTH {
            return Err("external feed nesting exceeds its bound".into());
        }
        for child in node.children().filter(|child| child.is_element()) {
            if stack.len() >= super::ABSOLUTE_MAX_FEED_BYTES {
                return Err("external feed element count exceeds its bound".into());
            }
            stack.push((child, depth + 1));
        }
    }
    Ok(())
}

pub(super) fn reject_unsafe_xml(text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("<!doctype") || lower.contains("<!entity") {
        return Err("DTD and entity declarations are refused".into());
    }
    Ok(())
}

fn parse_rss(
    root: roxmltree::Node<'_, '_>,
    max_entries: usize,
) -> Result<super::ParsedFeed, String> {
    let channel = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "channel")
        .ok_or("RSS feed has no channel")?;
    let title = direct_text(channel, "title").map(|text| truncate(&text, super::MAX_TITLE_BYTES));
    let items = channel
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
        .map(rss_entry);
    let entries = collect_bounded_entries(items, max_entries)?;
    Ok(super::ParsedFeed { title, entries })
}

/// RSS 1.0/RDF places items beside the channel, not inside it.
fn parse_rdf(
    root: roxmltree::Node<'_, '_>,
    max_entries: usize,
) -> Result<super::ParsedFeed, String> {
    let title = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "channel")
        .and_then(|channel| direct_text(channel, "title"))
        .map(|text| truncate(&text, super::MAX_TITLE_BYTES));
    let items = root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
        .map(rss_entry);
    let entries = collect_bounded_entries(items, max_entries)?;
    Ok(super::ParsedFeed { title, entries })
}

fn parse_atom(
    root: roxmltree::Node<'_, '_>,
    max_entries: usize,
) -> Result<super::ParsedFeed, String> {
    let title = direct_text(root, "title").map(|text| truncate(&text, super::MAX_TITLE_BYTES));
    let items = root
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "entry")
        .map(atom_entry);
    let entries = collect_bounded_entries(items, max_entries)?;
    Ok(super::ParsedFeed { title, entries })
}

fn collect_bounded_entries(
    items: impl Iterator<Item = super::FeedEntry>,
    max_entries: usize,
) -> Result<Vec<super::FeedEntry>, String> {
    let cap = max_entries.min(super::ABSOLUTE_MAX_ENTRIES_PER_FEED);
    let mut entries = Vec::with_capacity(cap);
    let mut seen = std::collections::BTreeSet::new();
    for entry in items {
        if entries.len() >= max_entries {
            if seen.contains(&entry.id) {
                continue;
            }
            return Err("external feed entry count exceeds its bound".into());
        }
        if seen.insert(entry.id.clone()) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn rss_entry(item: roxmltree::Node<'_, '_>) -> super::FeedEntry {
    let title = direct_text(item, "title")
        .map(|text| truncate(&text, super::MAX_TITLE_BYTES))
        .unwrap_or_else(|| "(untitled)".to_string());
    let link = direct_text(item, "link").and_then(|link| safe_link(&link));
    let published = direct_text(item, "pubDate")
        .or_else(|| direct_text(item, "published"))
        .or_else(|| direct_text(item, "date"))
        .map(|text| truncate(&text, super::MAX_DATE_BYTES));
    let summary =
        direct_text(item, "description").map(|text| truncate(&text, super::MAX_SUMMARY_BYTES));
    let id = direct_text(item, "guid")
        .filter(|value| !value.is_empty())
        .or_else(|| link.clone())
        .unwrap_or_else(|| entry_fallback_id(&title, published.as_deref()));
    super::FeedEntry {
        id: truncate(&id, super::MAX_URL_BYTES),
        title,
        link,
        published,
        summary,
    }
}

fn atom_entry(entry: roxmltree::Node<'_, '_>) -> super::FeedEntry {
    let title = direct_text(entry, "title")
        .map(|text| truncate(&text, super::MAX_TITLE_BYTES))
        .unwrap_or_else(|| "(untitled)".to_string());
    let link = atom_link(entry);
    let published = direct_text(entry, "published")
        .or_else(|| direct_text(entry, "updated"))
        .map(|text| truncate(&text, super::MAX_DATE_BYTES));
    let summary = direct_text(entry, "summary")
        .or_else(|| direct_text(entry, "content"))
        .map(|text| truncate(&text, super::MAX_SUMMARY_BYTES));
    let id = direct_text(entry, "id")
        .filter(|value| !value.is_empty())
        .or_else(|| link.clone())
        .unwrap_or_else(|| entry_fallback_id(&title, published.as_deref()));
    super::FeedEntry {
        id: truncate(&id, super::MAX_URL_BYTES),
        title,
        link,
        published,
        summary,
    }
}

fn atom_link(entry: roxmltree::Node<'_, '_>) -> Option<String> {
    let mut fallback = None;
    for link in entry
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "link")
    {
        let Some(href) = link.attribute("href") else {
            continue;
        };
        let rel = link.attribute("rel").unwrap_or("alternate");
        if rel == "alternate" {
            return safe_link(href);
        }
        if fallback.is_none() {
            fallback = safe_link(href);
        }
    }
    fallback
}

fn direct_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
        .map(|child| clean_text(child.text().unwrap_or("")))
        .filter(|text| !text.is_empty())
}

pub(super) fn clean_text(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control() || *character == '\n' || *character == '\t')
        .collect::<String>()
        .trim()
        .to_string()
}

fn safe_link(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > super::MAX_URL_BYTES {
        return None;
    }
    let url = reqwest::Url::parse(value).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| truncate(value, super::MAX_URL_BYTES))
}

fn entry_fallback_id(title: &str, published: Option<&str>) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln-feed-entry-v1\0");
    hasher.update(title.as_bytes());
    hasher.update(b"\0");
    hasher.update(published.unwrap_or("").as_bytes());
    hasher.finalize().to_hex().to_string()
}

pub(super) fn truncate(text: &str, maximum: usize) -> String {
    if text.len() <= maximum {
        return text.to_string();
    }
    let mut end = maximum;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}
