//! Repository Atom 1.0, RSS 2.0, OPML 2.0 rendering and UTC timestamp formatting.

/// Select and render the newest retained runs for one repository.
#[must_use]
pub fn repository_items(
    origin: &str,
    runs: &mut [super::FeedRun],
    max_items: impl core::convert::TryInto<u64>,
) -> Vec<super::AtomItem> {
    let Ok(limit_u64) = max_items.try_into() else {
        return Vec::new();
    };
    runs.sort_by_key(|run| std::cmp::Reverse(run.ordinal));
    let mut remaining = limit_u64;
    runs.iter()
        .take_while(|_| {
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            true
        })
        .map(|run| super::AtomItem {
            id: format!("urn:kiln:run:{}", run.id),
            title: format!("{} · {}", run.project_label, run.outcome),
            link: format!("{origin}/?page=runs&run={}", run.id),
            updated_ms: run.updated_ms,
            summary: format!("Run {} on {} — {}", run.id, run.revision, run.outcome),
        })
        .collect()
}

#[derive(Debug)]
pub struct RepositoryAtom<'a> {
    pub origin: &'a str,
    pub repository_key: &'a str,
    pub title: &'a str,
    pub token: &'a str,
}

pub fn repository_atom(
    spec: &RepositoryAtom<'_>,
    runs: &mut [super::FeedRun],
    max_items: impl core::convert::TryInto<u64>,
) -> String {
    let items = repository_items(spec.origin, runs, max_items);
    let newest = items.iter().map(|item| item.updated_ms).max().unwrap_or(0);
    render_atom(
        &format!("urn:kiln:repository:{}", spec.repository_key),
        spec.title,
        &format!(
            "{}/feeds/{}.xml?token={}",
            spec.origin, spec.repository_key, spec.token
        ),
        newest,
        &items,
    )
}

fn render_xml_document(
    capacity: usize,
    open: &str,
    close: &str,
    body: impl FnOnce(&mut String),
) -> String {
    let mut output = String::with_capacity(capacity);
    output.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    output.push_str(open);
    body(&mut output);
    output.push_str(close);
    output
}

fn push_escaped_fragments(output: &mut String, fragments: &[(&str, Option<&str>)]) {
    for &(literal, escaped) in fragments {
        output.push_str(literal);
        if let Some(value) = escaped {
            output.push_str(&escape(value));
        }
    }
}

/// Render a bounded RSS 2.0 document.
#[must_use]
pub fn render_rss(title: &str, link: &str, description: &str, items: &[super::AtomItem]) -> String {
    render_xml_document(
        512 + items.len() * 512,
        "<rss version=\"2.0\"><channel>",
        "</channel></rss>\n",
        |output| {
            push_escaped_fragments(
                output,
                &[
                    ("<title>", Some(title)),
                    ("</title><link>", Some(link)),
                    ("</link><description>", Some(description)),
                    ("</description>", None),
                ],
            );
            for item in items {
                let pub_date = rfc2822(item.updated_ms);
                push_escaped_fragments(
                    output,
                    &[
                        ("<item><title>", Some(&item.title)),
                        ("</title><link>", Some(&item.link)),
                        ("</link><guid isPermaLink=\"false\">", Some(&item.id)),
                        ("</guid><pubDate>", None),
                    ],
                );
                output.push_str(&pub_date);
                push_escaped_fragments(
                    output,
                    &[
                        ("</pubDate><description>", Some(&item.summary)),
                        ("</description></item>", None),
                    ],
                );
            }
        },
    )
}

/// RFC 2822 UTC timestamp for an epoch millisecond value.
#[must_use]
pub fn rfc2822(ms: u64) -> String {
    let seconds = ms / 1_000;
    let days = seconds / 86_400;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let weekday = weekday_name((days + 4) % 7);
    let month_text = month_name(month);
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    format!("{weekday}, {day:02} {month_text} {year:04} {hour:02}:{minute:02}:{second:02} +0000")
}

fn weekday_name(index: u64) -> &'static str {
    match index {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        _ => "Sat",
    }
}

fn month_name(month: u64) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

/// Render an OPML 2.0 subscription list for repository feeds.
#[must_use]
pub fn render_opml(title: &str, feeds: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(256 + feeds.len() * 256);
    output.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    output.push_str("<opml version=\"2.0\"><head><title>");
    output.push_str(&escape(title));
    output.push_str("</title></head><body>\n");
    for (label, url) in feeds {
        output.push_str("<outline type=\"rss\" text=\"");
        output.push_str(&escape(label));
        output.push_str("\" title=\"");
        output.push_str(&escape(label));
        output.push_str("\" xmlUrl=\"");
        output.push_str(&escape(url));
        output.push_str("\"/>\n");
    }
    output.push_str("</body></opml>\n");
    output
}

// r[impl kiln.web.feeds.publish]
/// Render a bounded Atom 1.0 document.
#[must_use]
pub fn render_atom(
    feed_id: &str,
    title: &str,
    self_link: &str,
    updated_ms: u64,
    items: &[super::AtomItem],
) -> String {
    let updated = rfc3339(updated_ms);
    render_xml_document(
        512 + items.len() * 512,
        "<feed xmlns=\"http://www.w3.org/2005/Atom\">\n",
        "</feed>\n",
        |output| {
            push_escaped_fragments(
                output,
                &[
                    ("<id>", Some(feed_id)),
                    ("</id>\n<title type=\"text\">", Some(title)),
                    ("</title>\n<updated>", None),
                ],
            );
            output.push_str(&updated);
            push_escaped_fragments(
                output,
                &[
                    ("</updated>\n<link rel=\"self\" href=\"", Some(self_link)),
                    ("\"/>\n<author><name>Kiln</name></author>\n", None),
                ],
            );
            for item in items {
                let item_updated = rfc3339(item.updated_ms);
                push_escaped_fragments(
                    output,
                    &[
                        ("<entry><id>", Some(&item.id)),
                        ("</id><title type=\"text\">", Some(&item.title)),
                        ("</title><link rel=\"alternate\" href=\"", Some(&item.link)),
                        ("\"/><updated>", None),
                    ],
                );
                output.push_str(&item_updated);
                push_escaped_fragments(
                    output,
                    &[
                        ("</updated><summary type=\"text\">", Some(&item.summary)),
                        ("</summary></entry>\n", None),
                    ],
                );
            }
        },
    )
}

fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML 1.0 permits tab, newline and carriage return only among
            // C0 controls. Strip every other control character rather than
            // emitting an invalid document.
            character if character.is_control() && !matches!(character, '\n' | '\t' | '\r') => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

/// RFC 3339 UTC timestamp for a non-negative epoch millisecond value.
#[must_use]
pub fn rfc3339(ms: u64) -> String {
    let seconds = ms / 1_000;
    let millis = ms % 1_000;
    let days = seconds / 86_400;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_epoch: u64) -> (u64, u64, u64) {
    let z = days_since_epoch + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}
