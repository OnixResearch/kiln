//! XML parsing and OPML outline tests.

#[test]
fn rss_and_atom_parse_with_bounded_text() {
    let rss = super::super::parse(super::RSS.as_bytes(), 50).unwrap_or_else(|_| unreachable!());
    assert_eq!(rss.title.as_deref(), Some("Repo & CI"));
    assert_eq!(rss.entries.len(), 2);
    assert_eq!(
        rss.entries.first().unwrap_or_else(|| unreachable!()).title,
        "Release 1.0"
    );
    assert_eq!(
        rss.entries.first().unwrap_or_else(|| unreachable!()).id,
        "tag:r1"
    );
    assert_eq!(
        rss.entries
            .first()
            .unwrap_or_else(|| unreachable!())
            .link
            .as_deref(),
        Some("https://example.invalid/r1")
    );
    assert_eq!(
        rss.entries.get(1).unwrap_or_else(|| unreachable!()).id,
        "https://example.invalid/r2"
    );
    let atom = super::super::parse(super::ATOM.as_bytes(), 50).unwrap_or_else(|_| unreachable!());
    assert_eq!(atom.title.as_deref(), Some("Repo feed"));
    assert_eq!(
        atom.entries
            .first()
            .unwrap_or_else(|| unreachable!())
            .link
            .as_deref(),
        Some("https://example.invalid/c1")
    );
    assert_eq!(
        atom.entries
            .first()
            .unwrap_or_else(|| unreachable!())
            .published
            .as_deref(),
        Some("2024-10-02T13:00:00Z")
    );
}

#[test]
fn rss_one_rdf_items_parse() {
    let rdf = r#"<?xml version="1.0"?><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel><title>RDF feed</title></channel><item><title>RDF one</title><link>https://example.invalid/rdf</link><dc:date>2024-10-02T13:00:00Z</dc:date><description>RDF summary</description></item></rdf:RDF>"#;
    let parsed = super::super::parse(rdf.as_bytes(), 10).unwrap_or_else(|_| unreachable!());
    assert_eq!(parsed.title.as_deref(), Some("RDF feed"));
    assert_eq!(parsed.entries.len(), 1);
    let entry = parsed
        .entries
        .first()
        .unwrap_or_else(|| unreachable!("fixture entry"));
    assert_eq!(entry.title, "RDF one");
    assert_eq!(entry.published.as_deref(), Some("2024-10-02T13:00:00Z"));
}

#[test]
fn parser_rejects_excessive_nesting() {
    let open = "<item>".repeat(super::super::MAX_FEED_DEPTH + 2);
    let close = "</item>".repeat(super::super::MAX_FEED_DEPTH + 2);
    let deep = format!("<rss><channel>{open}{close}</channel></rss>");
    assert!(super::super::parse(deep.as_bytes(), 10).is_err());
}

#[test]
// r[verify kiln.web.feeds.security.scenario.malformed]
fn parser_rejects_doctype_malformed_xml_and_unknown_roots() {
    assert!(super::super::parse(b"<!DOCTYPE x [<!ENTITY y \"z\">]><rss/>", 10).is_err());
    assert!(super::super::parse(b"<rss>", 10).is_err());
    assert!(super::super::parse(b"<html/>", 10).is_err());
    assert!(super::super::parse(b"", 10).is_err());
}

// r[verify kiln.web.feeds.security.scenario.malformed]
#[test]
fn parser_accepts_entry_limit_and_rejects_entry_overflow() -> Result<(), String> {
    const ENTRY_LIMIT: usize = 3;
    for format in ["rss", "rdf", "atom"] {
        let document = |count: usize| {
            let entries = (0..count)
                .map(|index| {
                    if format == "atom" {
                        format!("<entry><id>entry-{index}</id><title>Entry {index}</title></entry>")
                    } else {
                        format!(
                            "<item><guid>entry-{index}</guid><title>Entry {index}</title></item>"
                        )
                    }
                })
                .collect::<String>();
            match format {
                "rss" => format!("<rss><channel><title>Bounded</title>{entries}</channel></rss>"),
                "rdf" => format!("<RDF><channel><title>Bounded</title></channel>{entries}</RDF>"),
                _ => format!("<feed><title>Bounded</title>{entries}</feed>"),
            }
        };
        let at_limit = document(ENTRY_LIMIT);
        let parsed = super::super::parse(at_limit.as_bytes(), ENTRY_LIMIT)?;
        assert_eq!(
            parsed
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["entry-0", "entry-1", "entry-2"],
            "{format} must retain every admitted entry in source order"
        );
        let overflow = document(ENTRY_LIMIT + 1);
        assert!(
            super::super::parse(overflow.as_bytes(), ENTRY_LIMIT).is_err(),
            "{format} must reject the whole feed instead of silently truncating entries"
        );
    }
    Ok(())
}

#[test]
fn parser_sanitizes_links_and_retains_first_duplicate_id() {
    let many = format!(
        "<rss><channel>{}</channel></rss>",
        (0..3)
            .map(|i| format!("<item><title>{i}</title><link>javascript:alert(1)</link></item>"))
            .collect::<String>()
    );
    let parsed = super::super::parse(many.as_bytes(), 3).unwrap_or_else(|_| unreachable!());
    assert_eq!(parsed.entries.len(), 3);
    assert!(parsed.entries.iter().all(|entry| entry.link.is_none()));
    let duplicates = br#"<rss><channel><item><title>one</title><guid>same</guid></item><item><title>two</title><guid>same</guid></item></channel></rss>"#;
    let parsed = super::super::parse(duplicates, 10).unwrap_or_else(|_| unreachable!());
    assert_eq!(parsed.entries.len(), 1);
    assert_eq!(
        parsed.entries.first().map(|entry| entry.title.as_str()),
        Some("one")
    );
}

#[test]
fn opml_import_extracts_bounded_unique_outlines() {
    let xml = br#"<?xml version="1.0"?><opml version="2.0"><body>
        <outline text="One" title="One title" xmlUrl="https://example.invalid/one.xml"/>
        <outline text="Duplicate" xmlUrl="https://example.invalid/one.xml"/>
        <outline text="Folder"><outline text="Nested" xmlUrl="https://example.invalid/nested.xml"/></outline>
        <outline text="No URL"/>
    </body></opml>"#;
    let outlines = super::super::parse_opml(xml, 10).unwrap_or_else(|_| unreachable!());
    assert_eq!(outlines.len(), 2);
    assert_eq!(
        outlines.first().map(|outline| outline.0.as_str()),
        Some("https://example.invalid/one.xml")
    );
    assert_eq!(
        outlines.first().and_then(|outline| outline.1.as_deref()),
        Some("One")
    );
    assert_eq!(
        outlines.get(1).and_then(|outline| outline.1.as_deref()),
        Some("Nested")
    );
    assert!(
        super::super::parse_opml(xml, 1)
            .unwrap_or_else(|_| unreachable!())
            .len()
            == 1
    );
    assert!(super::super::parse_opml(b"<!DOCTYPE x><opml/>", 10).is_err());
    assert!(super::super::parse_opml(b"<rss/>", 10).is_err());
    assert!(super::super::parse_opml(b"<opml><body/></opml>", 10).is_err());
}
