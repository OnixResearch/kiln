//! Atom, RSS, OPML rendering and timestamp tests.

#[test]
fn rendered_xml_strips_controls_that_xml_1_0_forbids() {
    let item = super::super::AtomItem {
        id: "urn:kiln:item:1".into(),
        title: "bad\u{1}title".into(),
        link: "https://example.invalid/item".into(),
        updated_ms: 1_700_000_000_000,
        summary: "bad\u{2}summary".into(),
    };
    let atom = super::super::render_atom(
        "urn:kiln:feed:1",
        "bad\u{3}feed",
        "https://example.invalid/feed",
        1_700_000_000_000,
        &[item],
    );
    assert!(!atom.contains('\u{1}'));
    assert!(!atom.contains('\u{2}'));
    assert!(!atom.contains('\u{3}'));
    assert!(super::super::parse(atom.as_bytes(), 1).is_ok());

    let rss = super::super::render_rss(
        "bad\u{4}rss",
        "https://example.invalid/rss",
        "bad\u{5}description",
        &[super::super::AtomItem {
            id: "urn:kiln:item:2".into(),
            title: "ok".into(),
            link: "https://example.invalid/item2".into(),
            updated_ms: 1_700_000_000_000,
            summary: "ok".into(),
        }],
    );
    assert!(!rss.contains('\u{4}'));
    assert!(!rss.contains('\u{5}'));
    assert!(super::super::parse(rss.as_bytes(), 1).is_ok());

    let opml = super::super::render_opml(
        "bad\u{6}opml",
        &[("bad\u{7}label", "https://example.invalid/feed")],
    );
    assert!(!opml.contains('\u{6}'));
    assert!(!opml.contains('\u{7}'));
    assert!(super::super::parse_opml(opml.as_bytes(), 1).is_ok());
}

// r[verify kiln.web.feeds.publish.scenario.rss]
#[test]
fn rss_publication_renders_channel_and_dates() {
    let xml = super::super::render_rss(
        "Repo & CI",
        "https://localhost/feeds/x.rss",
        "Retained runs",
        &[super::super::AtomItem {
            id: "urn:run:1".into(),
            title: "Run <one>".into(),
            link: "https://localhost/?page=runs&run=1".into(),
            updated_ms: 1_709_385_000_000,
            summary: "A & B".into(),
        }],
    );
    assert!(xml.starts_with("<?xml"));
    assert!(xml.contains("<rss version=\"2.0\">"));
    assert!(xml.contains("<title>Repo &amp; CI</title>"));
    assert!(xml.contains("<pubDate>Sat, 02 Mar 2024 13:10:00 +0000</pubDate>"));
    assert!(xml.contains("https://localhost/?page=runs&amp;run=1"));
    assert!(xml.contains("A &amp; B"));
}

// r[verify kiln.web.feeds.publish.scenario.opml]
#[test]
fn opml_export_escapes_labels_and_urls() {
    let xml = super::super::render_opml(
        "Kiln & repositories",
        &[("A & B", "https://localhost/feeds/abc.xml?token=def&x=1")],
    );
    assert!(xml.starts_with("<?xml"));
    assert!(xml.contains("<opml version=\"2.0\">"));
    assert!(xml.contains("text=\"A &amp; B\""));
    assert!(xml.contains("xmlUrl=\"https://localhost/feeds/abc.xml?token=def&amp;x=1\""));
}

// r[verify kiln.web.feeds.publish.scenario.rendered]
#[test]
fn repository_atom_filters_orders_limits_and_escapes_runs() {
    let mut runs = vec![
        super::super::FeedRun {
            id: "run-old".into(),
            project_id: "a".into(),
            project_label: "A & B".into(),
            ordinal: 1,
            updated_ms: 1_000,
            outcome: "Success".into(),
            revision: "a".repeat(40),
        },
        super::super::FeedRun {
            id: "run-new".into(),
            project_id: "b".into(),
            project_label: "Other".into(),
            ordinal: 2,
            updated_ms: 2_000,
            outcome: "Failed".into(),
            revision: "b".repeat(40),
        },
        super::super::FeedRun {
            id: "run-third".into(),
            project_id: "a".into(),
            project_label: "A & B".into(),
            ordinal: 3,
            updated_ms: 3_000,
            outcome: "Success".into(),
            revision: "c".repeat(40),
        },
    ];
    let repo_key = "d".repeat(64);
    let xml = super::super::repository_atom(
        &super::super::RepositoryAtom {
            origin: "https://localhost:9443",
            repository_key: &repo_key,
            title: "Repository runs",
            token: "token",
        },
        &mut runs,
        2,
    );
    assert!(!xml.contains("run-old"));
    assert!(xml.contains("run-third"));
    assert!(xml.contains("run-new"));
    let (Some(third_pos), Some(new_pos)) = (xml.find("run-third"), xml.find("run-new")) else {
        unreachable!("expected both runs in output");
    };
    assert!(third_pos < new_pos);
    assert!(xml.contains("A &amp; B"));
    assert!(xml.contains("https://localhost:9443/?page=runs&amp;run=run-new"));
}

#[test]
fn timestamp_matches_known_utc_values() {
    assert_eq!(super::super::rfc3339(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(
        super::super::rfc3339(1_709_385_000_000),
        "2024-03-02T13:10:00.000Z"
    );
}

#[test]
fn atom_render_escapes_text_and_links() {
    let xml = super::super::render_atom(
        "urn:kiln:feed",
        "Repo & <CI>",
        "https://localhost/feeds/x.xml?token=abc",
        0,
        &[super::super::AtomItem {
            id: "urn:run:1".into(),
            title: "Run <one>".into(),
            link: "https://localhost/?page=runs&run=1".into(),
            updated_ms: 0,
            summary: "A & B".into(),
        }],
    );
    assert!(xml.contains("Repo &amp; &lt;CI&gt;"));
    assert!(xml.contains("https://localhost/?page=runs&amp;run=1"));
    assert!(xml.contains("A &amp; B"));
    assert!(xml.starts_with("<?xml"));
}
