//! URL admission, bounded HTTP fetching, and scheduling tests.

use std::io::Read as _;
use std::io::Write as _;

#[test]
// r[verify kiln.web.feeds.security.scenario.private]
fn url_admission_rejects_public_http_and_private_addresses() {
    assert!(super::super::admit_url("http://example.invalid/feed", false).is_err());
    assert!(super::super::admit_url("https://user@example.invalid/feed", false).is_err());
    assert!(super::super::admit_url("https://127.0.0.1/feed", false).is_err());
    assert!(super::super::admit_url("https://[::1]/feed", false).is_err());
    assert!(super::super::admit_url("https://10.0.0.1/feed", false).is_err());
    assert!(super::super::admit_url("https://example.invalid:8443/feed", false).is_err());
    assert!(super::super::admit_url("https://example.invalid/feed#x", false).is_err());
    assert!(super::super::admit_url("http://127.0.0.1:8080/feed", true).is_ok());
    assert!(super::super::admit_url("https://example.invalid/feed", false).is_ok());
}

fn options<'a>(
    is_private_allowed: bool,
    etag: Option<&'a str>,
    last_modified: Option<&'a str>,
) -> super::super::FetchOptions<'a> {
    super::super::FetchOptions {
        max_bytes: super::super::ABSOLUTE_MAX_FEED_BYTES,
        max_entries: 10,
        max_redirects: 1,
        timeout_seconds: 5,
        allow_private: is_private_allowed,
        etag,
        last_modified,
    }
}

fn serve(
    responses: Vec<(&'static str, &'static str, &'static str)>,
) -> (u16, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let port = listener
        .local_addr()
        .unwrap_or_else(|_| unreachable!())
        .port();
    let handle = std::thread::spawn(move || {
        for (status, headers, body) in responses {
            let (mut stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
            let mut request = [0_u8; 4096];
            if stream.read(&mut request).is_err() {
                continue;
            }
            let response = format!(
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if stream.write_all(response.as_bytes()).is_err() {
                continue;
            }
        }
    });
    (port, handle)
}

#[test]
// r[verify kiln.web.feeds.security.scenario.redirect]
fn bounded_fetch_reads_local_feed_and_follows_one_redirect() -> Result<(), String> {
    let (port, handle) = serve(vec![
        ("302 Found", "Location: /feed.xml\r\n", ""),
        ("200 OK", "", super::RSS),
    ]);
    let fetched = super::super::fetch(
        &format!("http://127.0.0.1:{port}/start"),
        options(true, None, None),
    )?;
    let super::super::FetchOutcome::Modified { feed, .. } = fetched else {
        unreachable!("redirected feed must be modified")
    };
    assert_eq!(feed.entries.len(), 2);
    handle.join().unwrap_or_else(|_| unreachable!());
    Ok(())
}

#[test]
fn fetch_refuses_private_destinations_without_the_explicit_exception() {
    assert!(
        super::super::fetch("https://127.0.0.1:9/feed.xml", options(false, None, None)).is_err()
    );
    assert!(
        super::super::fetch("http://127.0.0.1:9/feed.xml", options(false, None, None)).is_err()
    );
    assert!(super::super::fetch("https://10.0.0.1/feed.xml", options(false, None, None)).is_err());
}

// r[verify kiln.web.feeds.security.scenario.conditional]
#[test]
fn conditional_fetch_honours_not_modified_and_requires_a_validator() -> Result<(), String> {
    let (port, handle) = serve(vec![("304 Not Modified", "ETag: \"v2\"\r\n", "")]);
    let fetched = super::super::fetch(
        &format!("http://127.0.0.1:{port}/feed.xml"),
        options(true, Some("\"v1\""), None),
    )?;
    assert!(matches!(
        fetched,
        super::super::FetchOutcome::NotModified { etag: Some(ref value), .. } if value == "\"v2\""
    ));
    handle.join().unwrap_or_else(|_| unreachable!());

    let (port, handle) = serve(vec![("304 Not Modified", "", "")]);
    assert!(
        super::super::fetch(
            &format!("http://127.0.0.1:{port}/feed.xml"),
            super::super::FetchOptions {
                max_redirects: 0,
                ..options(true, None, None)
            },
        )
        .is_err()
    );
    handle.join().unwrap_or_else(|_| unreachable!());
    Ok(())
}

// r[verify kiln.web.feeds.bounds.scenario.body]
#[test]
// r[verify kiln.web.feeds.bounds]
fn fetch_enforces_the_body_bound() {
    let (port, handle) = serve(vec![("200 OK", "", super::RSS)]);
    assert!(
        super::super::fetch(
            &format!("http://127.0.0.1:{port}/feed.xml"),
            super::super::FetchOptions {
                max_bytes: 16,
                ..options(true, None, None)
            },
        )
        .is_err()
    );
    handle.join().unwrap_or_else(|_| unreachable!());
}

// r[verify kiln.web.feeds.subscriptions.scenario.background]
#[test]
fn due_selection_is_oldest_first_and_bounded() {
    let subscription = |id: &str, fetched| super::super::FeedSubscription {
        id: id.into(),
        url: format!("https://example.invalid/{id}.xml"),
        label: id.into(),
        title: None,
        fetched_at_ms: fetched,
        last_success_ms: fetched,
        error: None,
        etag: None,
        last_modified: None,
        failures: 0,
        enabled: true,
        entries: Vec::new(),
    };
    let subscriptions = [
        subscription("never", None),
        subscription("newer", Some(50)),
        subscription("oldest", Some(10)),
    ];
    let due = super::super::due_subscriptions(subscriptions.iter(), 100, 60, 2);
    assert_eq!(due.len(), 2);
    assert_eq!(due.first().map(|feed| feed.id.as_str()), Some("never"));
    assert_eq!(due.get(1).map(|feed| feed.id.as_str()), Some("oldest"));
    assert!(super::super::due_subscriptions(subscriptions.iter(), 100, 0, 2).is_empty());
}

#[test]
fn failure_backoff_grows_and_caps() {
    assert_eq!(super::super::failure_backoff_ms(0, 10), 0);
    assert_eq!(super::super::failure_backoff_ms(60_000, 0), 60_000);
    assert_eq!(super::super::failure_backoff_ms(60_000, 1), 120_000);
    assert_eq!(super::super::failure_backoff_ms(60_000, 6), 3_840_000);
    assert_eq!(super::super::failure_backoff_ms(60_000, 100), 3_840_000);
    assert_eq!(super::super::failure_backoff_ms(86_400_000, 6), 86_400_000);
}

#[test]
fn due_intervals_are_bounded_and_monotonic() {
    assert!(!super::super::is_due(1_000, Some(0), 0));
    assert!(super::super::is_due(60_000, None, 60_000));
    assert!(!super::super::is_due(59_999, Some(0), 60_000));
    assert!(super::super::is_due(60_000, Some(0), 60_000));
    assert!(!super::super::is_due(10, Some(100), 60_000));
}
