//! Unit tests for repository feed parsing, transport bounds, and publication.

mod intake;
mod output;
mod transport;

pub(super) const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Repo &amp; CI</title><item><title>Release 1.0</title><link>https://example.invalid/r1</link><guid>tag:r1</guid><pubDate>Wed, 02 Oct 2024 13:00:00 GMT</pubDate><description>First release</description></item><item><title>Second</title><link>https://example.invalid/r2</link><description>Second release</description></item></channel></rss>"#;
pub(super) const ATOM: &str = r#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Repo feed</title><entry><title>Commit one</title><id>urn:commit:one</id><updated>2024-10-02T13:00:00Z</updated><link rel="alternate" href="https://example.invalid/c1"/><summary>Change one</summary></entry></feed>"#;
