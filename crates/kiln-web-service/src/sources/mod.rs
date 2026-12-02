//! Read-only local source observation for Git, Jujutsu and Pijul repositories.
//!
//! Git and Jujutsu are read through the repository's Git object store. Pijul is
//! read through a separately executed `pijul` program, never a linked library,
//! and only for its current channel state. Nothing here mutates a repository,
//! resolves a remote, or grants CI, gate or release meaning.

mod backend;
mod guard;
mod local;
mod model;
#[cfg(test)]
mod tests;
mod util;

pub use self::model::{
    BrowserMode, Profile, RestrictedSourceAccess, RestrictedSourceRepo, SourcePolicy,
};

pub const MAX_SOURCES: usize = 64;
const MAX_ID_BYTES: usize = 128;
const MAX_POLICY_BYTES: usize = 262_144;
const MAX_QUERY_BYTES: usize = 1024;
const MAX_QUERY_PARAMS: usize = 32;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_LOG_LIMIT: usize = 30;
const MAX_LOG_LIMIT: usize = 100;
const MAX_LOG_OFFSET: usize = 100_000;
const MAX_TREE_ENTRIES: usize = 512;
const MAX_TREE_WALK_PATHS: usize = MAX_TREE_ENTRIES * 8;
const MAX_FILE_BYTES: usize = 262_144;
const MAX_FILE_BYTES_U64: u64 = 262_144;
const MAX_PATH_BYTES: usize = 1024;
const MAX_SUMMARY_CHARS: usize = 256;
const MAX_AUTHOR_CHARS: usize = 256;
const MAX_COMMIT_BYTES: usize = 65_536;
const MAX_TREE_BYTES: usize = 65_536;
const MAX_DIFF_BYTES: usize = 262_144;
const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_QUERY_BYTES: usize = 256;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_SNIPPETS_PER_FILE: usize = 3;
const MAX_SNIPPET_CHARS: usize = 200;
const SEARCH_CURSOR_DOMAIN: &str = "kiln.source-view-search-cursor.v1";
const PIJUL_TIMEOUT_MS: u64 = 15_000;
const PIJUL_POLL_MS: u64 = 25;
const PIJUL_TEARDOWN_MS: u64 = 2_000;
const PIJUL_OUTPUT_BYTES: usize = 1_048_576;
const PIJUL_ERROR_BYTES: usize = 8_192;

const KINDS: [&str; 3] = ["git", "jj", "pijul"];

const NON_CLAIMS: [&str; 3] = [
    "Source views are bounded local reads of one repository; they are not a checkout, build, verification or provenance claim.",
    "Git and Jujutsu views resolve an exact commit in the repository's Git object store; Pijul views cover its current channel state and working copy only.",
    "Browsing never fetches, mutates, signs, publishes or grants CI, gate, acceptance or release authority.",
];

#[derive(Debug)]
pub struct Browser {
    profile: Option<Profile>,
    mode: BrowserMode,
}

impl Browser {
    pub fn new(profile: Option<Profile>) -> Result<Self, String> {
        if let Some(profile) = &profile {
            profile.admit()?;
        }
        Ok(Self {
            profile,
            mode: BrowserMode::LocalUnrestricted,
        })
    }

    /// Construct a restricted-projection browser. Un-scoped [`Self::response`]
    /// calls fail closed with `PublicUnavailable` (`{"error":"unavailable"}`);
    /// callers must use [`Self::restricted_response`] with a live
    /// [`RestrictedSourceAccess`].
    pub fn restricted(profile: Option<Profile>) -> Result<Self, String> {
        if let Some(profile) = &profile {
            profile.admit()?;
        }
        Ok(Self {
            profile,
            mode: BrowserMode::RestrictedProjection,
        })
    }

    #[must_use]
    pub const fn mode(&self) -> BrowserMode {
        self.mode
    }

    // r[impl kiln.dashboard.source.read] r[impl kiln.dashboard.source.authority]
    pub fn response(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> crate::engine::ApiResponse {
        if self.mode == BrowserMode::RestrictedProjection {
            if role == crate::engine::Role::Worker {
                return crate::engine::api::error(403, "worker_scope")
                    .unwrap_or_else(|_| util::public_unavailable());
            }
            if method != "GET" {
                return crate::engine::api::error(405, "sources_read_only")
                    .unwrap_or_else(|_| util::public_unavailable());
            }
            return util::public_unavailable();
        }
        let request = util::Request {
            method,
            target,
            body,
            role,
        };
        match local::read(self.profile.as_ref(), &request) {
            Ok(response) if response.body.len() <= MAX_RESPONSE_BYTES => response,
            _ => crate::engine::ApiResponse {
                status: 503,
                content_type: "application/json",
                body: br#"{"code":"source_read_unavailable","message":"Source read exceeded its bounds or is unavailable"}"#.to_vec(),
                download_name: None,
                headers: Vec::new(),
            },
        }
    }

    // r[impl kiln.source.projection.disclosure.restricted]
    // r[impl kiln.source.projection.disclosure.handles]
    // r[impl kiln.source.projection.disclosure.unavailable]
    /// Serve `/api/sources*` strictly through `SourceAuthority` (`Discover`,
    /// `ReadContent`, `ReadHistory`), `ViewCeiling`, `ScopedSelection`, and
    /// `AudienceView::restrict`/`resolve`. Missing, forbidden, expired, revoked,
    /// or stale requests all return uniform [`PublicUnavailable`]
    /// (`{"error":"unavailable"}`) with status `404` so hidden repositories and
    /// paths never leak via a 403/404 oracle.
    pub fn restricted_response(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
        access: &mut RestrictedSourceAccess<'_>,
    ) -> crate::engine::ApiResponse {
        let request = util::Request {
            method,
            target,
            body,
            role,
        };
        match guard::read_restricted(self.profile.as_ref(), &request, access) {
            Ok(response) if response.body.len() <= MAX_RESPONSE_BYTES => response,
            Ok(_) => util::public_unavailable(),
            Err(response) => response,
        }
    }
}
