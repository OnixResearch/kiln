//! Bounded repository Atom publication and external RSS/Atom subscription support.

mod address;
mod ingest;
mod model;
mod net;
mod publish;
mod select;

#[cfg(test)]
mod checks;

pub const ABSOLUTE_MAX_SUBSCRIPTIONS: usize = 128;
pub const ABSOLUTE_MAX_ENTRIES_PER_FEED: usize = 200;
#[cfg(not(feature = "fuzzing"))]
pub const ABSOLUTE_MAX_FEED_BYTES: usize = 4_194_304;
#[cfg(feature = "fuzzing")]
pub const ABSOLUTE_MAX_FEED_BYTES: usize = 16_384;
pub const ABSOLUTE_MAX_REDIRECTS: usize = 5;
pub const ABSOLUTE_MAX_TIMEOUT_SECONDS: u64 = 30;
pub const DEFAULT_REFRESH_INTERVAL_MS: u64 = 900_000;
pub const MIN_REFRESH_INTERVAL_MS: u64 = 60_000;
pub const MAX_REFRESH_INTERVAL_MS: u64 = 86_400_000;
pub const MAX_BACKGROUND_REFRESHES_PER_TICK: usize = 2;
#[cfg(not(feature = "fuzzing"))]
pub const MAX_OPML_OUTLINES: usize = 256;
#[cfg(feature = "fuzzing")]
pub const MAX_OPML_OUTLINES: usize = 8;
#[cfg(not(feature = "fuzzing"))]
pub const MAX_FEED_DEPTH: usize = 64;
#[cfg(feature = "fuzzing")]
pub const MAX_FEED_DEPTH: usize = 4;
pub const MAX_URL_BYTES: usize = 2_048;
#[cfg(not(feature = "fuzzing"))]
pub const MAX_TITLE_BYTES: usize = 512;
#[cfg(feature = "fuzzing")]
pub const MAX_TITLE_BYTES: usize = 64;
#[cfg(not(feature = "fuzzing"))]
pub const MAX_SUMMARY_BYTES: usize = 4_096;
#[cfg(feature = "fuzzing")]
pub const MAX_SUMMARY_BYTES: usize = 256;
#[cfg(not(feature = "fuzzing"))]
pub const MAX_DATE_BYTES: usize = 128;
#[cfg(feature = "fuzzing")]
pub const MAX_DATE_BYTES: usize = 32;
pub const FEED_ACCEPT: &str =
    "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.8";
const USER_AGENT_VALUE: &str = "kiln-web-service/repository-feeds";

pub use self::address::{admit_url, globally_routable};
pub use self::ingest::parse;
pub use self::model::{
    AtomItem, DueFeed, FeedEntry, FeedRun, FeedSubscription, FeedsState, FetchOptions,
    FetchOutcome, ParsedFeed,
};
pub use self::net::fetch;
pub use self::publish::{
    RepositoryAtom, render_atom, render_opml, render_rss, repository_atom, repository_items,
    rfc2822, rfc3339,
};
pub use self::select::{
    due_subscriptions, failure_backoff_ms, is_due, parse_opml, subscription_id,
};
