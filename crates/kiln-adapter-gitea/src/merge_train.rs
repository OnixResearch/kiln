//! Bounded, fail-closed Gitea Merge Train readiness and write-back client.
//!
//! Pure functions validate configuration, repository coordinates, exact commit
//! SHAs, review/status readiness windows, and deterministic comment formatting.
//! The [`GiteaMergeTrainClient`] shell owns HTTPS origin pinning, bounded DNS
//! resolution, explicit connect/read timeouts, response size caps, and secret
//! redaction.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::time::Duration;

use kiln_forge_shell::webhook::{valid_branch_reference, valid_repository_name};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_review_core::merge_train::{MAX_PATH_BYTES, MAX_TOUCHED_PATHS_PER_ENTRY};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::events::{MAX_LABEL_NAME_BYTES, MAX_PULL_REQUEST_LABELS, valid_label_name};
use crate::secret::ResolvedSecret;
use crate::status::{BoundedGiteaResolver, error_chain_timeout};
use crate::url::{HttpsOrigin, admit_https_origin};
use crate::{domain, infrastructure};

/// Default TCP/DNS connect timeout in milliseconds.
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 5_000;
/// Default socket read/write timeout in milliseconds.
pub const DEFAULT_READ_TIMEOUT_MS: u64 = 15_000;
/// Maximum allowed connect or read timeout in milliseconds.
pub const MAX_TIMEOUT_MS: u64 = 120_000;
/// Default maximum response body size in bytes (512 KiB).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 512 * 1024;
/// Maximum allowed response body size in bytes (4 MiB).
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum pagination count for list APIs.
pub const DEFAULT_MAX_PAGES: usize = 20;
/// Maximum allowed pagination count for list APIs.
pub const MAX_PAGES: usize = 100;
/// Fixed page size used for Gitea list endpoints.
pub const PAGE_SIZE: usize = 50;
/// Maximum UTF-8 byte length of a posted PR comment body.
pub const MAX_COMMENT_BODY_BYTES: usize = 16 * 1024;
/// Maximum number of conflict locations formatted in a `needs-rebase` comment.
pub const MAX_CONFLICT_LOCATIONS: usize = 128;
/// Maximum UTF-8 byte length of a single conflict file path.
pub const MAX_CONFLICT_PATH_BYTES: usize = 512;
/// Maximum number of commit statuses retained on a single PR readiness read.
pub const MAX_COMMIT_STATUSES: usize = 256;
/// Maximum number of PR reviews retained across pages.
pub const MAX_PR_REVIEWS: usize = 500;
/// Maximum UTF-8 byte length for a reviewer login.
pub const MAX_REVIEWER_LOGIN_BYTES: usize = 100;
/// Maximum UTF-8 byte length for a commit status context string.
pub const MAX_STATUS_CONTEXT_BYTES: usize = 256;
/// Maximum UTF-8 byte length for a commit status description string.
pub const MAX_STATUS_DESCRIPTION_BYTES: usize = 1024;
/// Canonical merge-train enrollment label.
pub const MERGE_TRAIN_LABEL: &str = "merge-train";
/// Canonical merge-train conflict/rebase label.
pub const NEEDS_REBASE_LABEL: &str = "needs-rebase";
/// Maximum age (8 hours, in seconds) for green commit statuses.
pub const GREEN_FRESHNESS_WINDOW_SECS: u64 = 8 * 60 * 60;

/// Bounded configuration for [`GiteaMergeTrainClient`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainClientConfig {
    /// Reviewed normalized API origin ending in `/api/v1`, for example
    /// `https://git.example.com/api/v1`.
    pub api_base: String,
    pub connect_timeout_ms: u64,
    pub read_timeout_ms: u64,
    pub maximum_response_bytes: usize,
    pub maximum_pages: usize,
}

impl MergeTrainClientConfig {
    /// Constructs a configuration with standard bounded timeouts and limits.
    pub fn with_defaults(api_base: impl Into<String>) -> Self {
        Self {
            api_base: api_base.into(),
            connect_timeout_ms: DEFAULT_CONNECT_TIMEOUT_MS,
            read_timeout_ms: DEFAULT_READ_TIMEOUT_MS,
            maximum_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            maximum_pages: DEFAULT_MAX_PAGES,
        }
    }
}

/// Admitted pull request lifecycle state returned by Gitea.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrState {
    Open,
    Closed,
}

/// Normalized Gitea pull request review state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approved,
    RequestChanges,
    Comment,
    Pending,
    Other,
}

/// One admitted pull-request review fact returned by Gitea.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GiteaPrReview {
    pub id: u64,
    pub reviewer: String,
    pub state: ReviewDecision,
    pub commit_id: Option<String>,
    pub stale: bool,
    pub dismissed: bool,
    pub submitted_at: Option<String>,
    pub submitted_at_unix_secs: Option<i64>,
}

/// Deterministic approval summary derived from a PR's reviews.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GiteaApprovalSummary {
    /// Lowercase logins whose latest non-dismissed decisive review approves the current head.
    pub approved_reviewers: Vec<String>,
    /// Lowercase logins whose latest non-dismissed decisive review requests changes.
    pub changes_requested_reviewers: Vec<String>,
    /// Lowercase logins whose latest approval is stale or bound to an older commit SHA.
    pub stale_approved_reviewers: Vec<String>,
}

impl GiteaApprovalSummary {
    /// True only when at least one non-stale approval exists and zero changes are requested.
    pub fn is_approved(&self) -> bool {
        !self.approved_reviewers.is_empty() && self.changes_requested_reviewers.is_empty()
    }
}

/// Combined commit status state reported by Gitea.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CombinedStatusState {
    Success,
    Pending,
    Failure,
    Error,
    Warning,
    Empty,
}

/// One commit status entry reported by Gitea's combined commit status endpoint.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitStatusEntry {
    pub id: u64,
    pub context: String,
    pub state: CombinedStatusState,
    pub description: String,
    pub updated_at: Option<String>,
    pub updated_at_unix_secs: Option<i64>,
}

/// Combined commit status and freshness timestamps for a PR's exact head SHA.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GiteaCombinedStatus {
    pub state: CombinedStatusState,
    pub sha: String,
    pub statuses: Vec<CommitStatusEntry>,
    pub oldest_status_at: Option<String>,
    pub oldest_status_unix_secs: Option<i64>,
    pub latest_status_at: Option<String>,
    pub latest_status_unix_secs: Option<i64>,
}

/// Deterministic readiness snapshot fetched from Gitea for one PR.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GiteaPrReadiness {
    pub pr_number: u64,
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    pub state: PrState,
    pub draft: bool,
    pub mergeable: bool,
    pub merged: bool,
    pub labels: Vec<String>,
    pub approval: GiteaApprovalSummary,
    pub reviews: Vec<GiteaPrReview>,
    pub combined_status: GiteaCombinedStatus,
}

impl GiteaPrReadiness {
    /// Returns true if the PR currently carries the exact given label name.
    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|label| label == name)
    }

    /// True iff the combined status is `Success`, at least one status exists,
    /// every status entry is `Success`, and every status timestamp falls within
    /// `[now_unix_secs - max_age_secs, now_unix_secs]`.
    pub fn is_green_within(&self, now_unix_secs: i64, max_age_secs: u64) -> bool {
        if self.combined_status.state != CombinedStatusState::Success
            || self.combined_status.statuses.is_empty()
        {
            return false;
        }
        self.combined_status.statuses.iter().all(|entry| {
            entry.state == CombinedStatusState::Success
                && entry
                    .updated_at_unix_secs
                    .and_then(|ts| now_unix_secs.checked_sub(ts))
                    .and_then(|age| u64::try_from(age).ok())
                    .is_some_and(|age| age <= max_age_secs)
        })
    }

    /// Deterministic gate: open, non-draft, unmerged, mergeable, approved with
    /// zero change requests, and green within `max_age_secs`.
    pub fn is_reviewed_and_green_within(&self, now_unix_secs: i64, max_age_secs: u64) -> bool {
        self.state == PrState::Open
            && !self.draft
            && !self.merged
            && self.mergeable
            && self.approval.is_approved()
            && self.is_green_within(now_unix_secs, max_age_secs)
    }

    /// Deterministic gate for the standard 8-hour freshness window.
    pub fn is_reviewed_and_green_within_8h(&self, now_unix_secs: i64) -> bool {
        self.is_reviewed_and_green_within(now_unix_secs, GREEN_FRESHNESS_WINDOW_SECS)
    }
}

/// One exact `file:line` conflict site for `needs-rebase` comments.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictLocation {
    pub path: String,
    pub line: u32,
}

/// Receipt returned after posting a PR comment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostedComment {
    pub comment_id: u64,
}

/// Pure validation of [`MergeTrainClientConfig`] including normalized HTTPS origin pinning.
pub fn admit_merge_train_config(config: &MergeTrainClientConfig) -> PortResult<()> {
    let _ = admit_merge_train_origin(config)?;
    Ok(())
}

fn admit_merge_train_origin(config: &MergeTrainClientConfig) -> PortResult<HttpsOrigin> {
    let origin = admit_https_origin(&config.api_base, true)?;
    if origin.value != config.api_base {
        return Err(domain(
            "gitea_merge_train_origin",
            "merge_train.api_base",
            "Gitea API base must be normalized without a trailing slash or default port",
        ));
    }
    if !(1..=MAX_TIMEOUT_MS).contains(&config.connect_timeout_ms)
        || !(1..=MAX_TIMEOUT_MS).contains(&config.read_timeout_ms)
        || !(1..=MAX_RESPONSE_BYTES).contains(&config.maximum_response_bytes)
        || !(1..=MAX_PAGES).contains(&config.maximum_pages)
    {
        return Err(domain(
            "gitea_merge_train_config",
            "merge_train",
            "Gitea merge train client configuration is invalid or exceeds its bounds",
        ));
    }
    Ok(origin)
}

/// Pure validation of a 40-character lowercase hexadecimal non-zero commit SHA.
pub fn admit_commit_sha(sha: &str) -> PortResult<()> {
    if sha.len() != 40
        || !sha
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || sha.bytes().all(|byte| byte == b'0')
    {
        return Err(domain(
            "gitea_merge_train_sha",
            "merge_commit_sha",
            "Commit SHA must be a 40-character lowercase non-zero hexadecimal string",
        ));
    }
    Ok(())
}

/// Pure deterministic formatter for a FIFO queue position comment.
pub fn format_queue_position_comment(
    pr_number: u64,
    head_sha: &str,
    base_ref: &str,
    position: usize,
    queue_len: usize,
) -> PortResult<String> {
    admit_pr_number(pr_number)?;
    admit_commit_sha(head_sha)?;
    if !valid_branch_reference(base_ref) {
        return Err(domain(
            "gitea_merge_train_base_ref",
            "base_ref",
            "Merge train base branch reference is invalid",
        ));
    }
    if position == 0 || queue_len == 0 || position > queue_len {
        return Err(domain(
            "gitea_merge_train_position",
            "position",
            "Merge train queue position must be 1-based and within queue length",
        ));
    }
    let short_sha = head_sha.get(..12).unwrap_or(head_sha);
    let body = format!(
        "Kiln merge train: PR #{pr_number} (`{short_sha}`) is queued for `{base_ref}` at FIFO position **{position} of {queue_len}**.\n\n\
         - Head SHA: `{head_sha}`\n\
         - Target branch: `{base_ref}`\n\
         - Queue position: `{position}/{queue_len}`"
    );
    admit_comment_body(&body)?;
    Ok(body)
}

/// Pure deterministic formatter for a `needs-rebase` comment with exact `file:line` conflicts.
pub fn format_needs_rebase_comment(
    pr_number: u64,
    head_sha: &str,
    base_ref: &str,
    conflicts: &[ConflictLocation],
) -> PortResult<String> {
    admit_pr_number(pr_number)?;
    admit_commit_sha(head_sha)?;
    if !valid_branch_reference(base_ref) {
        return Err(domain(
            "gitea_merge_train_base_ref",
            "base_ref",
            "Merge train base branch reference is invalid",
        ));
    }
    if conflicts.is_empty() || conflicts.len() > MAX_CONFLICT_LOCATIONS {
        return Err(domain(
            "gitea_merge_train_conflicts",
            "conflicts",
            "Conflict list must be non-empty and within the admitted bound",
        ));
    }
    let mut normalized = Vec::with_capacity(conflicts.len());
    for location in conflicts {
        admit_conflict_location(location)?;
        normalized.push(location.clone());
    }
    normalized.sort();
    normalized.dedup();

    let short_sha = head_sha.get(..12).unwrap_or(head_sha);
    let mut body = format!(
        "Kiln merge train: PR #{pr_number} (`{short_sha}`) cannot cleanly merge onto `{base_ref}` and has been labeled `{NEEDS_REBASE_LABEL}`.\n\n\
         Please rebase onto `{base_ref}` and resolve the following conflicts:\n"
    );
    for location in &normalized {
        use std::fmt::Write as _;
        let _ = writeln!(&mut body, "- `{}:{}`", location.path, location.line);
    }
    admit_comment_body(&body)?;
    Ok(body)
}

/// Pure RFC 3339 timestamp parser returning Unix epoch seconds.
///
/// Accepts `YYYY-MM-DDTHH:MM:SS(.frac)?(Z|z|[+-]HH:MM)` with strict calendar
/// bounds and returns `None` on malformed or out-of-range inputs.
pub fn parse_rfc3339_unix_secs(input: &str) -> Option<i64> {
    let bytes = input.as_bytes();
    if bytes.len() < 20 || bytes.len() > 64 {
        return None;
    }
    let year = parse_u32_fixed(input.get(0..4)?)?;
    if *bytes.get(4)? != b'-' {
        return None;
    }
    let month = parse_u32_fixed(input.get(5..7)?)?;
    if *bytes.get(7)? != b'-' {
        return None;
    }
    let day = parse_u32_fixed(input.get(8..10)?)?;
    let sep = *bytes.get(10)?;
    if sep != b'T' && sep != b't' {
        return None;
    }
    let hour = parse_u32_fixed(input.get(11..13)?)?;
    if *bytes.get(13)? != b':' {
        return None;
    }
    let minute = parse_u32_fixed(input.get(14..16)?)?;
    if *bytes.get(16)? != b':' {
        return None;
    }
    let second = parse_u32_fixed(input.get(17..19)?)?;

    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(i64::from(year), month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut rest = input.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 || frac_len > 9 {
            return None;
        }
        rest = after_dot.get(frac_len..)?;
    }

    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else {
        let (sign, tz) = if let Some(tz) = rest.strip_prefix('+') {
            (1_i64, tz)
        } else {
            let tz = rest.strip_prefix('-')?;
            (-1_i64, tz)
        };
        if tz.len() != 5 || *tz.as_bytes().get(2)? != b':' {
            return None;
        }
        let tz_hour = parse_u32_fixed(tz.get(0..2)?)?;
        let tz_min = parse_u32_fixed(tz.get(3..5)?)?;
        if tz_hour > 23 || tz_min > 59 {
            return None;
        }
        sign * (i64::from(tz_hour) * 3_600 + i64::from(tz_min) * 60)
    };

    let days = days_from_civil(i64::from(year), month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second))?
        .checked_sub(offset_secs)?;
    Some(secs)
}

fn parse_u32_fixed(segment: &str) -> Option<u32> {
    if segment.is_empty() || !segment.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse::<u32>().ok()
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Bounded, fail-closed Gitea Merge Train HTTP client.
///
/// Credentials never appear in `Debug`, serialization, or error messages.
pub struct GiteaMergeTrainClient {
    config: MergeTrainClientConfig,
    token: ResolvedSecret,
    endpoint: String,
    agent: ureq::Agent,
}

impl std::fmt::Debug for GiteaMergeTrainClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GiteaMergeTrainClient")
            .field("config", &self.config)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl GiteaMergeTrainClient {
    /// Constructs a production client pinned to a reviewed HTTPS Gitea API origin.
    pub fn new(config: MergeTrainClientConfig, token: ResolvedSecret) -> PortResult<Self> {
        let origin = admit_merge_train_origin(&config)?;
        Self::build(config, token, origin, true)
    }

    /// Loopback HTTP test fixture constructor; unavailable in production builds.
    #[cfg(any(test, feature = "protocol-fixtures", feature = "jj-fixtures"))]
    pub fn new_fixture(
        config: MergeTrainClientConfig,
        token: ResolvedSecret,
        endpoint: &str,
    ) -> PortResult<Self> {
        admit_merge_train_config(&config)?;
        let authority = endpoint.strip_prefix("http://").ok_or_else(|| {
            domain(
                "gitea_fixture_endpoint",
                "merge_train",
                "Fixture endpoint must be a loopback HTTP origin",
            )
        })?;
        let (host, port) = authority.rsplit_once(':').ok_or_else(|| {
            domain(
                "gitea_fixture_endpoint",
                "merge_train",
                "Fixture endpoint must declare a loopback port",
            )
        })?;
        let port_number = port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or_else(|| {
                domain(
                    "gitea_fixture_endpoint",
                    "merge_train",
                    "Fixture endpoint must declare a loopback port",
                )
            })?;
        if !matches!(host, "127.0.0.1" | "[::1]") {
            return Err(domain(
                "gitea_fixture_endpoint",
                "merge_train",
                "Fixture endpoint must be a loopback HTTP origin",
            ));
        }
        let destination = format!("{host}:{port_number}");
        Self::build(
            config,
            token,
            HttpsOrigin {
                value: endpoint.into(),
                destination,
                port: port_number,
            },
            false,
        )
    }

    fn build(
        config: MergeTrainClientConfig,
        token: ResolvedSecret,
        origin: HttpsOrigin,
        https: bool,
    ) -> PortResult<Self> {
        if !token.as_bytes().iter().all(|b| (b'!'..=b'~').contains(b)) {
            return Err(domain(
                "gitea_merge_train_token",
                "secret",
                "Gitea token is not valid header material",
            ));
        }
        let connect_timeout = Duration::from_millis(config.connect_timeout_ms);
        let read_timeout = Duration::from_millis(config.read_timeout_ms);
        let total_timeout = Duration::from_millis(
            config
                .connect_timeout_ms
                .saturating_add(config.read_timeout_ms),
        );
        let mut builder = ureq::AgentBuilder::new()
            .https_only(https)
            .redirects(0)
            .try_proxy_from_env(false)
            .max_idle_connections(0)
            .timeout_connect(connect_timeout)
            .timeout_read(read_timeout)
            .timeout_write(read_timeout)
            .timeout(total_timeout);
        if https {
            let resolver = BoundedGiteaResolver::current_executable(
                config.connect_timeout_ms,
                &origin.destination,
                origin.port,
            )?;
            builder = builder.resolver(move |netloc: &str| resolver.resolve(netloc));
        }
        let agent = builder.build();
        Ok(Self {
            config,
            token,
            endpoint: origin.value,
            agent,
        })
    }

    /// Reads PR metadata, labels, reviews/approval state, and combined commit
    /// statuses with timestamps so Kiln can deterministically enforce
    /// "reviewed + green within 8h".
    pub fn fetch_pr_readiness(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
    ) -> PortResult<GiteaPrReadiness> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;

        let pr_path = format!("/repos/{owner}/{repo}/pulls/{pr_number}");
        let pr_response = self.response(self.request("GET", &pr_path)?.call(), false, 200)?;
        let pr_bytes = self.body(pr_response, false)?;
        let pr: WirePullRequest = serde_json::from_slice(&pr_bytes).map_err(|_| {
            unknown(
                "gitea_pr_malformed",
                "Gitea pull request response was malformed",
            )
        })?;
        let pr_state = parse_pr_state(&pr.state)?;
        if pr.number != pr_number
            || !valid_branch_reference(&pr.head.reference)
            || !valid_branch_reference(&pr.base.reference)
        {
            return Err(unknown(
                "gitea_pr_inconsistent",
                "Gitea pull request response carried inconsistent PR metadata",
            ));
        }
        admit_commit_sha(&pr.head.sha).map_err(|_| {
            unknown(
                "gitea_pr_inconsistent",
                "Gitea pull request head SHA is malformed",
            )
        })?;
        let labels = parse_wire_labels(pr.labels)?;

        let reviews = self.fetch_pr_reviews(owner, repo, pr_number)?;
        let approval = summarize_reviews(&pr.head.sha, &reviews);
        let combined_status = self.fetch_combined_status(owner, repo, &pr.head.sha)?;

        Ok(GiteaPrReadiness {
            pr_number,
            head_sha: pr.head.sha,
            head_ref: pr.head.reference,
            base_ref: pr.base.reference,
            state: pr_state,
            draft: pr.draft,
            mergeable: pr.mergeable,
            merged: pr.merged,
            labels,
            approval,
            reviews,
            combined_status,
        })
    }

    /// Reads the bounded, deduplicated, canonically sorted list of repository-relative
    /// file paths modified by `pr_number` via Gitea's paginated PR files endpoint.
    pub fn fetch_pr_files(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
    ) -> PortResult<Vec<String>> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;

        let mut files: BTreeSet<String> = BTreeSet::new();
        for page in 1..=self.config.maximum_pages {
            let path = format!(
                "/repos/{owner}/{repo}/pulls/{pr_number}/files?page={page}&limit={PAGE_SIZE}"
            );
            let response = self.response(self.request("GET", &path)?.call(), false, 200)?;
            let next_link = response
                .header("Link")
                .is_some_and(|value| value.contains("rel=\"next\""));
            let total = response
                .header("X-Total-Count")
                .and_then(|value| value.parse::<usize>().ok());
            let bytes = self.body(response, false)?;
            let page_items: Vec<WirePullRequestFile> =
                serde_json::from_slice(&bytes).map_err(|_| {
                    unknown(
                        "gitea_pr_files_malformed",
                        "Gitea PR files response was malformed",
                    )
                })?;
            let page_len = page_items.len();
            if page_len > PAGE_SIZE {
                return Err(unknown(
                    "gitea_pr_files_page_bound",
                    "Gitea PR files response exceeded its page bound",
                ));
            }
            for raw in page_items {
                admit_pr_file_path(&raw.filename)?;
                files.insert(raw.filename);
                if files.len() > MAX_TOUCHED_PATHS_PER_ENTRY {
                    return Err(unknown(
                        "gitea_pr_files_bound",
                        "Gitea PR changed files exceeded MAX_TOUCHED_PATHS_PER_ENTRY",
                    ));
                }
            }
            if total.is_some_and(|total| total <= page * PAGE_SIZE)
                || (page_len < PAGE_SIZE && !next_link)
            {
                return Ok(files.into_iter().collect());
            }
        }
        Err(unknown(
            "gitea_pr_files_pages_exhausted",
            "Gitea PR files lookup exhausted its page bound",
        ))
    }

    /// Posts a bounded markdown comment on the pull request.
    pub fn post_pr_comment(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
        body: &str,
    ) -> PortResult<PostedComment> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;
        admit_comment_body(body)?;

        let path = format!("/repos/{owner}/{repo}/issues/{pr_number}/comments");
        let payload = serde_json::to_vec(&CommentRequest { body }).map_err(|_| {
            infrastructure(
                "gitea_comment_encode",
                "Gitea PR comment request could not be encoded",
            )
        })?;
        let response = self.response(
            self.request("POST", &path)?
                .set("Content-Type", "application/json")
                .send_bytes(&payload),
            true,
            201,
        )?;
        let bytes = self.body(response, true)?;
        let created: WireCommentResponse = serde_json::from_slice(&bytes).map_err(|_| {
            unknown(
                "gitea_comment_malformed_unknown",
                "Gitea comment response was malformed; outcome is unknown",
            )
        })?;
        if created.id == 0 {
            return Err(unknown(
                "gitea_comment_malformed_unknown",
                "Gitea comment response lacked a valid comment ID",
            ));
        }
        Ok(PostedComment {
            comment_id: created.id,
        })
    }

    /// Resolves `label_name` to its numeric repository label ID and attaches it to the PR.
    pub fn set_pr_label(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
        label_name: &str,
    ) -> PortResult<u64> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;
        admit_label_name(label_name)?;

        let label_id = self.resolve_label_id(owner, repo, label_name)?;
        let path = format!("/repos/{owner}/{repo}/issues/{pr_number}/labels");
        let payload =
            serde_json::to_vec(&AddLabelsRequest { labels: [label_id] }).map_err(|_| {
                infrastructure(
                    "gitea_label_encode",
                    "Gitea add-label request could not be encoded",
                )
            })?;
        let response = self.response(
            self.request("POST", &path)?
                .set("Content-Type", "application/json")
                .send_bytes(&payload),
            true,
            200,
        )?;
        let bytes = self.body(response, true)?;
        let applied: Vec<WireLabel> = serde_json::from_slice(&bytes).map_err(|_| {
            unknown(
                "gitea_label_malformed_unknown",
                "Gitea add-label response was malformed; outcome is unknown",
            )
        })?;
        if applied.len() > MAX_PULL_REQUEST_LABELS
            || !applied.iter().any(|entry| entry.id == label_id)
        {
            return Err(unknown(
                "gitea_label_mismatch_unknown",
                "Gitea add-label response did not confirm the requested label",
            ));
        }
        Ok(label_id)
    }

    /// Resolves `label_name` to its numeric repository label ID and removes it from the PR.
    pub fn remove_pr_label(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
        label_name: &str,
    ) -> PortResult<u64> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;
        admit_label_name(label_name)?;

        let label_id = self.resolve_label_id(owner, repo, label_name)?;
        let path = format!("/repos/{owner}/{repo}/issues/{pr_number}/labels/{label_id}");
        let response = self.response(self.request("DELETE", &path)?.call(), true, 204)?;
        let _ = self.body(response, true)?;
        Ok(label_id)
    }

    /// Marks the pull request as manually merged in Gitea with an exact
    /// 40-character lowercase hexadecimal commit SHA.
    ///
    /// Validates repository coordinates, PR number, and commit SHA before any
    /// network effect.
    pub fn mark_manually_merged(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
        merge_commit_sha: &str,
    ) -> PortResult<()> {
        admit_repo_coords(owner, repo)?;
        admit_pr_number(pr_number)?;
        admit_commit_sha(merge_commit_sha)?;

        let path = format!("/repos/{owner}/{repo}/pulls/{pr_number}/merge");
        let payload = serde_json::to_vec(&ManualMergeRequest {
            do_action: "manually-merged",
            merge_commit_id: merge_commit_sha,
        })
        .map_err(|_| {
            infrastructure(
                "gitea_manual_merge_encode",
                "Gitea manual-merge request could not be encoded",
            )
        })?;
        let response = self.response(
            self.request("POST", &path)?
                .set("Content-Type", "application/json")
                .send_bytes(&payload),
            true,
            200,
        )?;
        let _ = self.body(response, true)?;
        Ok(())
    }

    fn resolve_label_id(&self, owner: &str, repo: &str, label_name: &str) -> PortResult<u64> {
        for page in 1..=self.config.maximum_pages {
            let path = format!("/repos/{owner}/{repo}/labels?page={page}&limit={PAGE_SIZE}");
            let response = self.response(self.request("GET", &path)?.call(), false, 200)?;
            let next_link = response
                .header("Link")
                .is_some_and(|value| value.contains("rel=\"next\""));
            let total = response
                .header("X-Total-Count")
                .and_then(|value| value.parse::<usize>().ok());
            let bytes = self.body(response, false)?;
            let labels: Vec<WireLabel> = serde_json::from_slice(&bytes).map_err(|_| {
                unknown(
                    "gitea_labels_malformed",
                    "Gitea repository labels response was malformed",
                )
            })?;
            if labels.len() > PAGE_SIZE {
                return Err(unknown(
                    "gitea_labels_page_bound",
                    "Gitea repository labels response exceeded its page bound",
                ));
            }
            for entry in &labels {
                if entry.name == label_name {
                    if entry.id == 0 {
                        return Err(unknown(
                            "gitea_labels_malformed",
                            "Gitea repository label carried a zero ID",
                        ));
                    }
                    return Ok(entry.id);
                }
            }
            if total.is_some_and(|total| total <= page * PAGE_SIZE)
                || (labels.len() < PAGE_SIZE && !next_link)
            {
                return Err(domain(
                    "gitea_label_not_found",
                    "label",
                    "Requested Gitea repository label does not exist",
                ));
            }
        }
        Err(unknown(
            "gitea_labels_pages_exhausted",
            "Gitea repository label lookup exhausted its page bound",
        ))
    }

    fn fetch_pr_reviews(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
    ) -> PortResult<Vec<GiteaPrReview>> {
        let mut reviews = Vec::new();
        for page in 1..=self.config.maximum_pages {
            let path = format!(
                "/repos/{owner}/{repo}/pulls/{pr_number}/reviews?page={page}&limit={PAGE_SIZE}"
            );
            let response = self.response(self.request("GET", &path)?.call(), false, 200)?;
            let next_link = response
                .header("Link")
                .is_some_and(|value| value.contains("rel=\"next\""));
            let total = response
                .header("X-Total-Count")
                .and_then(|value| value.parse::<usize>().ok());
            let bytes = self.body(response, false)?;
            let page_items: Vec<WireReview> = serde_json::from_slice(&bytes).map_err(|_| {
                unknown(
                    "gitea_reviews_malformed",
                    "Gitea PR reviews response was malformed",
                )
            })?;
            if page_items.len() > PAGE_SIZE {
                return Err(unknown(
                    "gitea_reviews_page_bound",
                    "Gitea PR reviews response exceeded its page bound",
                ));
            }
            for raw in &page_items {
                if reviews.len() >= MAX_PR_REVIEWS {
                    return Err(unknown(
                        "gitea_reviews_bound",
                        "Gitea PR reviews exceeded the admitted review count bound",
                    ));
                }
                reviews.push(parse_wire_review(raw)?);
            }
            if total.is_some_and(|total| total <= page * PAGE_SIZE)
                || (page_items.len() < PAGE_SIZE && !next_link)
            {
                return Ok(reviews);
            }
        }
        Err(unknown(
            "gitea_reviews_pages_exhausted",
            "Gitea PR reviews lookup exhausted its page bound",
        ))
    }

    fn fetch_combined_status(
        &self,
        owner: &str,
        repo: &str,
        head_sha: &str,
    ) -> PortResult<GiteaCombinedStatus> {
        let path = format!("/repos/{owner}/{repo}/commits/{head_sha}/status");
        let response = self.response(self.request("GET", &path)?.call(), false, 200)?;
        let bytes = self.body(response, false)?;
        let raw: WireCombinedStatus = serde_json::from_slice(&bytes).map_err(|_| {
            unknown(
                "gitea_combined_status_malformed",
                "Gitea combined commit status response was malformed",
            )
        })?;
        if !raw.sha.is_empty() && raw.sha != head_sha {
            return Err(unknown(
                "gitea_combined_status_mismatch",
                "Gitea combined commit status SHA disagreed with PR head SHA",
            ));
        }
        let state = parse_combined_status_state(&raw.state)?;
        let raw_entries = raw.statuses.unwrap_or_default();
        if raw_entries.len() > MAX_COMMIT_STATUSES {
            return Err(unknown(
                "gitea_combined_status_bound",
                "Gitea combined commit status list exceeded its admitted bound",
            ));
        }
        let mut statuses = Vec::with_capacity(raw_entries.len());
        let mut oldest: Option<(i64, String)> = None;
        let mut latest: Option<(i64, String)> = None;
        for entry in raw_entries {
            if entry.context.is_empty()
                || entry.context.len() > MAX_STATUS_CONTEXT_BYTES
                || entry.context.bytes().any(|b| b.is_ascii_control())
                || entry.description.len() > MAX_STATUS_DESCRIPTION_BYTES
            {
                return Err(unknown(
                    "gitea_combined_status_malformed",
                    "Gitea commit status entry was malformed or exceeded bounds",
                ));
            }
            let entry_state = parse_combined_status_state(&entry.status)?;
            let (ts_raw, ts_unix) =
                choose_valid_timestamp(entry.updated_at.as_deref(), entry.created_at.as_deref());
            if let (Some(ts), Some(raw_str)) = (ts_unix, ts_raw.as_ref()) {
                if oldest.as_ref().is_none_or(|(min_ts, _)| ts < *min_ts) {
                    oldest = Some((ts, raw_str.clone()));
                }
                if latest.as_ref().is_none_or(|(max_ts, _)| ts > *max_ts) {
                    latest = Some((ts, raw_str.clone()));
                }
            }
            statuses.push(CommitStatusEntry {
                id: entry.id,
                context: entry.context,
                state: entry_state,
                description: entry.description,
                updated_at: ts_raw,
                updated_at_unix_secs: ts_unix,
            });
        }
        let (oldest_status_unix_secs, oldest_status_at) = match oldest {
            Some((ts, s)) => (Some(ts), Some(s)),
            None => (None, None),
        };
        let (latest_status_unix_secs, latest_status_at) = match latest {
            Some((ts, s)) => (Some(ts), Some(s)),
            None => (None, None),
        };
        Ok(GiteaCombinedStatus {
            state,
            sha: head_sha.to_owned(),
            statuses,
            oldest_status_at,
            oldest_status_unix_secs,
            latest_status_at,
            latest_status_unix_secs,
        })
    }

    fn request(&self, method: &str, path: &str) -> PortResult<ureq::Request> {
        let authorization = Zeroizing::new(format!("token {}", self.token.as_str()?));
        Ok(self
            .agent
            .request(method, &format!("{}{path}", self.endpoint))
            .set("Authorization", &authorization)
            .set("Accept", "application/json")
            .set("User-Agent", "kiln-gitea-adapter"))
    }

    fn response(
        &self,
        result: Result<ureq::Response, ureq::Error>,
        mutation: bool,
        expected: u16,
    ) -> PortResult<ureq::Response> {
        let response = match result {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                let timed_out = error_chain_timeout(&error);
                return Err(if mutation {
                    unknown(
                        if timed_out {
                            "gitea_merge_train_timeout_unknown"
                        } else {
                            "gitea_merge_train_transport_unknown"
                        },
                        "Gitea merge train write outcome is unknown; reconciliation is required",
                    )
                } else if timed_out {
                    PortFailure::TimedOut(failure(
                        "gitea_merge_train_timeout",
                        "Gitea merge train read exceeded its deadline",
                    ))
                } else {
                    infrastructure(
                        "gitea_merge_train_transport",
                        "Gitea merge train read transport failed",
                    )
                });
            }
        };
        let code = response.status();
        if code == expected {
            return Ok(response);
        }
        if code == 429
            || (code == 403
                && (response.header("X-RateLimit-Remaining") == Some("0")
                    || response.header("Retry-After").is_some()))
        {
            return Err(PortFailure::Retryable(failure(
                "gitea_merge_train_rate_limit",
                "Gitea merge train request was rate limited",
            )));
        }
        if matches!(code, 401 | 403 | 404) {
            return Err(domain(
                "gitea_merge_train_denied",
                "merge_train",
                "Gitea denied the merge train request or resource was not found",
            ));
        }
        if matches!(code, 405 | 409 | 422) {
            return Err(domain(
                "gitea_merge_train_conflict",
                "merge_train",
                "Gitea rejected the merge train operation due to PR state or conflict",
            ));
        }
        if mutation && (code >= 500 || code == 408 || (200..300).contains(&code)) {
            return Err(unknown(
                "gitea_merge_train_response_unknown",
                "Gitea merge train write may have been accepted; reconciliation is required",
            ));
        }
        if code == 408 {
            return Err(PortFailure::TimedOut(failure(
                "gitea_merge_train_timeout",
                "Gitea merge train read exceeded its deadline",
            )));
        }
        if code >= 500 {
            return Err(PortFailure::Retryable(failure(
                "gitea_merge_train_server",
                "Gitea merge train provider returned a server error",
            )));
        }
        Err(domain(
            "gitea_merge_train_rejected",
            "merge_train",
            "Gitea rejected the merge train request or attempted a redirect",
        ))
    }

    fn body(&self, response: ureq::Response, mutation: bool) -> PortResult<Vec<u8>> {
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(self.config.maximum_response_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                if mutation {
                    unknown(
                        "gitea_merge_train_body_unknown",
                        "Gitea merge train write response was lost; reconciliation is required",
                    )
                } else if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    PortFailure::TimedOut(failure(
                        "gitea_merge_train_timeout",
                        "Gitea merge train read exceeded its deadline",
                    ))
                } else {
                    unknown(
                        "gitea_merge_train_read_unknown",
                        "Gitea merge train response was incomplete",
                    )
                }
            })?;
        if bytes.len() > self.config.maximum_response_bytes {
            return Err(unknown(
                "gitea_merge_train_body_bound",
                "Gitea merge train response exceeded its admitted byte bound",
            ));
        }
        Ok(bytes)
    }
}

fn admit_repo_coords(owner: &str, repo: &str) -> PortResult<()> {
    let owner_valid = !owner.is_empty()
        && owner.len() <= 100
        && !matches!(owner, "." | "..")
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
    if !owner_valid || !valid_repository_name(repo) {
        return Err(domain(
            "gitea_merge_train_repo",
            "repository",
            "Gitea repository owner or name is invalid",
        ));
    }
    Ok(())
}

fn admit_pr_number(pr_number: u64) -> PortResult<()> {
    if pr_number == 0 {
        return Err(domain(
            "gitea_merge_train_pr_number",
            "pr_number",
            "Pull request number must be greater than zero",
        ));
    }
    Ok(())
}

fn admit_label_name(label_name: &str) -> PortResult<()> {
    if !valid_label_name(label_name) {
        return Err(domain(
            "gitea_merge_train_label",
            "label",
            "Gitea label name is empty, malformed, or exceeds its admitted bound",
        ));
    }
    Ok(())
}

fn admit_comment_body(body: &str) -> PortResult<()> {
    if body.is_empty() || body.len() > MAX_COMMENT_BODY_BYTES || body.bytes().any(|b| b == 0) {
        return Err(domain(
            "gitea_merge_train_comment",
            "body",
            "Gitea PR comment body is empty, contains NUL bytes, or exceeds its admitted bound",
        ));
    }
    Ok(())
}

fn admit_conflict_location(location: &ConflictLocation) -> PortResult<()> {
    if location.line == 0
        || location.path.is_empty()
        || location.path.len() > MAX_CONFLICT_PATH_BYTES
        || location.path.starts_with('/')
        || location.path.contains('\\')
        || location
            .path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b'`')
        || location
            .path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(domain(
            "gitea_merge_train_conflict_location",
            "conflicts",
            "Conflict location path or line number is invalid",
        ));
    }
    Ok(())
}

fn admit_pr_file_path(path: &str) -> PortResult<()> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.contains('\0')
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(unknown(
            "gitea_pr_files_malformed",
            "Gitea PR file entry carried a malformed repository-relative path",
        ));
    }
    Ok(())
}

fn parse_pr_state(state: &str) -> PortResult<PrState> {
    match state {
        "open" => Ok(PrState::Open),
        "closed" => Ok(PrState::Closed),
        _ => Err(unknown(
            "gitea_pr_malformed",
            "Gitea pull request state was unrecognized",
        )),
    }
}

fn parse_combined_status_state(state: &str) -> PortResult<CombinedStatusState> {
    match state {
        "success" => Ok(CombinedStatusState::Success),
        "pending" => Ok(CombinedStatusState::Pending),
        "failure" => Ok(CombinedStatusState::Failure),
        "error" => Ok(CombinedStatusState::Error),
        "warning" => Ok(CombinedStatusState::Warning),
        "" => Ok(CombinedStatusState::Empty),
        _ => Err(unknown(
            "gitea_combined_status_malformed",
            "Gitea commit status state was unrecognized",
        )),
    }
}

fn parse_wire_labels(raw: Option<Vec<WireLabel>>) -> PortResult<Vec<String>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    if raw.len() > MAX_PULL_REQUEST_LABELS {
        return Err(unknown(
            "gitea_pr_labels_bound",
            "Gitea pull request labels exceeded the admitted bound",
        ));
    }
    let mut labels = Vec::with_capacity(raw.len());
    for entry in raw {
        if entry.name.is_empty()
            || entry.name.len() > MAX_LABEL_NAME_BYTES
            || entry.name.trim() != entry.name
            || entry.name.bytes().any(|b| b.is_ascii_control())
        {
            return Err(unknown(
                "gitea_pr_malformed",
                "Gitea pull request label name was malformed or exceeded its bound",
            ));
        }
        labels.push(entry.name);
    }
    Ok(labels)
}

fn parse_wire_review(raw: &WireReview) -> PortResult<GiteaPrReview> {
    if raw.id == 0 {
        return Err(unknown(
            "gitea_reviews_malformed",
            "Gitea pull request review carried a zero ID",
        ));
    }
    let reviewer = raw
        .user
        .as_ref()
        .map(|user| user.login.as_str())
        .unwrap_or("");
    if reviewer.is_empty()
        || reviewer.len() > MAX_REVIEWER_LOGIN_BYTES
        || reviewer.bytes().any(|b| b.is_ascii_control())
    {
        return Err(unknown(
            "gitea_reviews_malformed",
            "Gitea pull request review carried a malformed reviewer login",
        ));
    }
    let state = match raw.state.as_str() {
        "APPROVED" => ReviewDecision::Approved,
        "REQUEST_CHANGES" => ReviewDecision::RequestChanges,
        "COMMENT" => ReviewDecision::Comment,
        "PENDING" => ReviewDecision::Pending,
        _ => ReviewDecision::Other,
    };
    let commit_id = raw
        .commit_id
        .as_deref()
        .filter(|sha| !sha.is_empty())
        .map(str::to_owned);
    if let Some(ref sha) = commit_id {
        admit_commit_sha(sha).map_err(|_| {
            unknown(
                "gitea_reviews_malformed",
                "Gitea pull request review carried a malformed commit ID",
            )
        })?;
    }
    let (submitted_at, submitted_at_unix_secs) =
        choose_valid_timestamp(raw.submitted_at.as_deref(), None);
    Ok(GiteaPrReview {
        id: raw.id,
        reviewer: reviewer.to_owned(),
        state,
        commit_id,
        stale: raw.stale,
        dismissed: raw.dismissed,
        submitted_at,
        submitted_at_unix_secs,
    })
}

fn summarize_reviews(head_sha: &str, reviews: &[GiteaPrReview]) -> GiteaApprovalSummary {
    let mut ordered: Vec<&GiteaPrReview> = reviews.iter().collect();
    ordered.sort_by_key(|review| review.id);

    let mut latest_by_reviewer: BTreeMap<String, &GiteaPrReview> = BTreeMap::new();
    for review in ordered {
        if review.dismissed {
            continue;
        }
        if matches!(
            review.state,
            ReviewDecision::Approved | ReviewDecision::RequestChanges
        ) {
            latest_by_reviewer.insert(review.reviewer.to_ascii_lowercase(), review);
        }
    }

    let mut summary = GiteaApprovalSummary::default();
    for (reviewer, review) in latest_by_reviewer {
        match review.state {
            ReviewDecision::RequestChanges => summary.changes_requested_reviewers.push(reviewer),
            ReviewDecision::Approved => {
                let matches_head = !review.stale
                    && review
                        .commit_id
                        .as_deref()
                        .is_none_or(|sha| sha == head_sha);
                if matches_head {
                    summary.approved_reviewers.push(reviewer);
                } else {
                    summary.stale_approved_reviewers.push(reviewer);
                }
            }
            ReviewDecision::Comment | ReviewDecision::Pending | ReviewDecision::Other => {}
        }
    }
    summary
}

fn choose_valid_timestamp(
    primary: Option<&str>,
    fallback: Option<&str>,
) -> (Option<String>, Option<i64>) {
    for candidate in [primary, fallback].into_iter().flatten() {
        if let Some(unix) = parse_rfc3339_unix_secs(candidate)
            && unix >= 0
        {
            return (Some(candidate.to_owned()), Some(unix));
        }
    }
    (None, None)
}

fn failure(code: &str, message: &str) -> InfrastructureFailure {
    InfrastructureFailure {
        code: code.into(),
        message: message.into(),
    }
}

fn unknown(code: &str, message: &str) -> PortFailure {
    PortFailure::Unknown(failure(code, message))
}

#[derive(Deserialize)]
struct WirePullRequest {
    number: u64,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    mergeable: bool,
    #[serde(default)]
    merged: bool,
    head: WirePrRef,
    base: WirePrRef,
    #[serde(default)]
    labels: Option<Vec<WireLabel>>,
}

#[derive(Deserialize)]
struct WirePrRef {
    #[serde(rename = "ref")]
    reference: String,
    sha: String,
}

#[derive(Deserialize)]
struct WireLabel {
    #[serde(default)]
    id: u64,
    name: String,
}

#[derive(Deserialize)]
struct WireReviewUser {
    login: String,
}

#[derive(Deserialize)]
struct WireReview {
    id: u64,
    user: Option<WireReviewUser>,
    state: String,
    #[serde(default)]
    commit_id: Option<String>,
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    dismissed: bool,
    #[serde(default)]
    submitted_at: Option<String>,
}

#[derive(Deserialize)]
struct WireCombinedStatus {
    #[serde(default)]
    state: String,
    #[serde(default)]
    sha: String,
    #[serde(default)]
    statuses: Option<Vec<WireCommitStatus>>,
}

#[derive(Deserialize)]
struct WireCommitStatus {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    context: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Deserialize)]
struct WirePullRequestFile {
    filename: String,
}

#[derive(Serialize)]
struct CommentRequest<'a> {
    body: &'a str,
}

#[derive(Deserialize)]
struct WireCommentResponse {
    id: u64,
}

#[derive(Serialize)]
struct AddLabelsRequest {
    labels: [u64; 1],
}

#[derive(Serialize)]
struct ManualMergeRequest<'a> {
    #[serde(rename = "Do")]
    do_action: &'static str,
    merge_commit_id: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    const HEAD_SHA: &str = "1111111111111111111111111111111111111111";
    const OLD_SHA: &str = "2222222222222222222222222222222222222222";
    const MERGE_SHA: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const SECRET_VALUE: &str = "super-secret-gitea-merge-train-token";

    fn config() -> MergeTrainClientConfig {
        MergeTrainClientConfig {
            api_base: "https://git.example.com/api/v1".into(),
            connect_timeout_ms: 400,
            read_timeout_ms: 400,
            maximum_response_bytes: 65_536,
            maximum_pages: 3,
        }
    }

    fn http_reply(code: u16, body: &str, extra_headers: &str) -> String {
        format!(
            "HTTP/1.1 {code} Fixture\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n{extra_headers}\r\n{body}",
            body.len()
        )
    }

    enum Reply {
        Http(String),
        Disconnect,
        Delay,
    }

    struct CapturedRequest {
        request_line: String,
        headers: String,
        body: Vec<u8>,
    }

    fn spawn_fixture(
        cfg: MergeTrainClientConfig,
        replies: Vec<Reply>,
    ) -> (
        GiteaMergeTrainClient,
        thread::JoinHandle<Vec<CapturedRequest>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .unwrap_or_else(|_| unreachable!("loopback fixture listener binds"));
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|_| unreachable!("loopback fixture listener supports nonblocking"));
        let endpoint = format!(
            "http://{}",
            listener
                .local_addr()
                .unwrap_or_else(|_| unreachable!("loopback fixture listener exposes address"))
        );
        let server = thread::spawn(move || {
            let mut captures = Vec::new();
            for reply in replies {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => unreachable!("fixture received expected request before deadline"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap_or_else(|_| unreachable!("fixture socket supports read timeout"));
                let mut raw_headers = Vec::new();
                loop {
                    let mut byte = [0u8; 1];
                    stream
                        .read_exact(&mut byte)
                        .unwrap_or_else(|_| unreachable!("fixture reads request headers"));
                    raw_headers.extend_from_slice(&byte);
                    assert!(raw_headers.len() <= 16_384);
                    if raw_headers.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let headers = String::from_utf8(raw_headers)
                    .unwrap_or_else(|_| unreachable!("fixture HTTP headers are UTF-8"));
                let request_line = headers.lines().next().unwrap_or("").to_owned();
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length").then(|| {
                            value.trim().parse::<usize>().unwrap_or_else(|_| {
                                unreachable!("fixture request has valid content-length")
                            })
                        })
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; content_length];
                stream
                    .read_exact(&mut body)
                    .unwrap_or_else(|_| unreachable!("fixture reads request body"));
                captures.push(CapturedRequest {
                    request_line,
                    headers,
                    body,
                });
                match reply {
                    Reply::Http(response) => {
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Reply::Disconnect => {}
                    Reply::Delay => thread::sleep(Duration::from_millis(950)),
                }
            }
            captures
        });
        let client = GiteaMergeTrainClient::new_fixture(
            cfg,
            ResolvedSecret::from_bytes(SECRET_VALUE.as_bytes().to_vec())
                .unwrap_or_else(|_| unreachable!("fixture secret is admitted")),
            &endpoint,
        )
        .unwrap_or_else(|_| unreachable!("loopback fixture merge train client is admitted"));
        (client, server)
    }

    fn pr_json(mergeable: bool, labels: Value) -> String {
        json!({
            "number": 42,
            "state": "open",
            "draft": false,
            "mergeable": mergeable,
            "merged": false,
            "head": {"ref": "feat/train", "sha": HEAD_SHA},
            "base": {"ref": "dev", "sha": OLD_SHA},
            "labels": labels
        })
        .to_string()
    }

    #[test]
    fn config_origin_and_debug_enforce_https_pinning_and_secret_redaction() {
        for bad_base in [
            "http://git.example.com/api/v1",
            "https://user:pass@git.example.com/api/v1",
            "https://git.example.com/api/v1/",
            "https://git.example.com/api/v1?x=1",
            "https://git.example.com/api/v1#frag",
            "https://git.example.com/other",
            "https://git.example.com:443/api/v1",
        ] {
            let mut cfg = config();
            cfg.api_base = bad_base.into();
            assert!(admit_merge_train_config(&cfg).is_err(), "{bad_base}");
            let secret = ResolvedSecret::from_bytes(SECRET_VALUE.as_bytes().to_vec())
                .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
            assert!(GiteaMergeTrainClient::new(cfg, secret).is_err());
        }

        // Loopback fixture also rejects non-loopback endpoints.
        let secret = ResolvedSecret::from_bytes(SECRET_VALUE.as_bytes().to_vec())
            .unwrap_or_else(|_| unreachable!("fixture secret is admitted"));
        assert!(
            GiteaMergeTrainClient::new_fixture(config(), secret, "http://10.0.0.1:8080").is_err()
        );

        // Debug never leaks token material or length.
        let (client_short, _s1) = spawn_fixture(config(), vec![]);
        let debug_out = format!("{client_short:?}");
        assert!(!debug_out.contains(SECRET_VALUE));
        assert!(debug_out.contains("[REDACTED]"));
    }

    #[test]
    fn rfc3339_parser_handles_utc_offsets_fractions_and_rejects_malformed() {
        assert_eq!(parse_rfc3339_unix_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_unix_secs("2026-11-30T22:00:00Z"),
            parse_rfc3339_unix_secs("2026-11-30T17:00:00-05:00")
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-11-30T22:00:00.123456Z"),
            parse_rfc3339_unix_secs("2026-11-30T22:00:00Z")
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2024-02-29T12:00:00Z"),
            Some(1_709_208_000)
        );
        for bad in [
            "",
            "2025-02-29T12:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-11-30T24:00:00Z",
            "2026-11-30T22:00:00",
            "2026-11-30T22:00:00.Z",
            "not-a-timestamp",
        ] {
            assert_eq!(parse_rfc3339_unix_secs(bad), None, "{bad}");
        }
    }

    #[test]
    fn fetch_pr_readiness_approved_and_green_within_8h() {
        let now = parse_rfc3339_unix_secs("2026-11-30T22:00:00Z")
            .unwrap_or_else(|| unreachable!("fixture timestamp is valid"));
        let replies = vec![
            Reply::Http(http_reply(
                200,
                &pr_json(true, json!([{"id": 5, "name": "merge-train"}])),
                "",
            )),
            Reply::Http(http_reply(
                200,
                &json!([
                    {
                        "id": 1,
                        "user": {"login": "Alice"},
                        "state": "REQUEST_CHANGES",
                        "commit_id": OLD_SHA,
                        "stale": true,
                        "dismissed": false,
                        "submitted_at": "2026-11-30T18:00:00Z"
                    },
                    {
                        "id": 2,
                        "user": {"login": "Alice"},
                        "state": "APPROVED",
                        "commit_id": HEAD_SHA,
                        "stale": false,
                        "dismissed": false,
                        "submitted_at": "2026-11-30T20:00:00Z"
                    }
                ])
                .to_string(),
                "",
            )),
            Reply::Http(http_reply(
                200,
                &json!({
                    "state": "success",
                    "sha": HEAD_SHA,
                    "statuses": [
                        {
                            "id": 100,
                            "status": "success",
                            "context": "kiln/ci",
                            "description": "passed",
                            "updated_at": "2026-11-30T15:00:00Z"
                        },
                        {
                            "id": 101,
                            "status": "success",
                            "context": "kiln/lint",
                            "description": "clean",
                            "updated_at": "2026-11-30T21:30:00Z"
                        }
                    ]
                })
                .to_string(),
                "",
            )),
        ];

        let (client, server) = spawn_fixture(config(), replies);
        let readiness = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .unwrap_or_else(|error| unreachable!("readiness lookup succeeds: {error:?}"));
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));

        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests.first().map(|r| r.request_line.as_str()),
            Some("GET /repos/OnixResearch/kiln/pulls/42 HTTP/1.1")
        );
        assert_eq!(
            requests.get(1).map(|r| r.request_line.as_str()),
            Some("GET /repos/OnixResearch/kiln/pulls/42/reviews?page=1&limit=50 HTTP/1.1")
        );
        assert_eq!(
            requests.get(2).map(|r| r.request_line.as_str()),
            Some(
                format!("GET /repos/OnixResearch/kiln/commits/{HEAD_SHA}/status HTTP/1.1").as_str()
            )
        );

        assert_eq!(readiness.pr_number, 42);
        assert_eq!(readiness.head_sha, HEAD_SHA);
        assert_eq!(readiness.base_ref, "dev");
        assert_eq!(readiness.state, PrState::Open);
        assert!(readiness.mergeable);
        assert!(readiness.has_label(MERGE_TRAIN_LABEL));
        assert!(readiness.approval.is_approved());
        assert_eq!(readiness.approval.approved_reviewers, vec!["alice"]);
        assert_eq!(
            readiness.combined_status.oldest_status_at.as_deref(),
            Some("2026-11-30T15:00:00Z")
        );
        assert_eq!(
            readiness.combined_status.latest_status_at.as_deref(),
            Some("2026-11-30T21:30:00Z")
        );
        // Oldest check is 7h old -> passes 8h window!
        assert!(readiness.is_reviewed_and_green_within_8h(now));
        // At 23:00:01Z, oldest check is 8h 0m 1s old -> fails 8h window!
        let expired_now = parse_rfc3339_unix_secs("2026-11-30T23:00:01Z")
            .unwrap_or_else(|| unreachable!("fixture timestamp is valid"));
        assert!(!readiness.is_reviewed_and_green_within_8h(expired_now));
    }

    #[test]
    fn fetch_pr_readiness_unapproved_changes_requested_and_stale_or_red_statuses() {
        let now = parse_rfc3339_unix_secs("2026-11-30T22:00:00Z")
            .unwrap_or_else(|| unreachable!("fixture timestamp is valid"));

        // Case 1: approved by alice, but bob requested changes -> NOT approved.
        let replies = vec![
            Reply::Http(http_reply(200, &pr_json(true, json!([])), "")),
            Reply::Http(http_reply(
                200,
                &json!([
                    {
                        "id": 1,
                        "user": {"login": "alice"},
                        "state": "APPROVED",
                        "commit_id": HEAD_SHA,
                        "stale": false,
                        "dismissed": false
                    },
                    {
                        "id": 2,
                        "user": {"login": "bob"},
                        "state": "REQUEST_CHANGES",
                        "commit_id": HEAD_SHA,
                        "stale": false,
                        "dismissed": false
                    }
                ])
                .to_string(),
                "",
            )),
            Reply::Http(http_reply(
                200,
                &json!({
                    "state": "success",
                    "sha": HEAD_SHA,
                    "statuses": [{
                        "id": 10,
                        "status": "success",
                        "context": "kiln/ci",
                        "updated_at": "2026-11-30T21:00:00Z"
                    }]
                })
                .to_string(),
                "",
            )),
        ];
        let (client, server) = spawn_fixture(config(), replies);
        let readiness = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .unwrap_or_else(|error| unreachable!("readiness lookup succeeds: {error:?}"));
        let _ = server.join();
        assert!(!readiness.approval.is_approved());
        assert_eq!(readiness.approval.changes_requested_reviewers, vec!["bob"]);
        assert!(!readiness.is_reviewed_and_green_within_8h(now));

        // Case 2: approval on stale SHA + failing status -> NOT ready.
        let replies = vec![
            Reply::Http(http_reply(200, &pr_json(true, Value::Null), "")),
            Reply::Http(http_reply(
                200,
                &json!([{
                    "id": 3,
                    "user": {"login": "alice"},
                    "state": "APPROVED",
                    "commit_id": OLD_SHA,
                    "stale": false,
                    "dismissed": false
                }])
                .to_string(),
                "",
            )),
            Reply::Http(http_reply(
                200,
                &json!({
                    "state": "failure",
                    "sha": HEAD_SHA,
                    "statuses": [{
                        "id": 11,
                        "status": "failure",
                        "context": "kiln/ci",
                        "updated_at": "2026-11-30T21:55:00Z"
                    }]
                })
                .to_string(),
                "",
            )),
        ];
        let (client, server) = spawn_fixture(config(), replies);
        let readiness = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .unwrap_or_else(|error| unreachable!("readiness lookup succeeds: {error:?}"));
        let _ = server.join();
        assert!(!readiness.approval.is_approved());
        assert_eq!(readiness.approval.stale_approved_reviewers, vec!["alice"]);
        assert_eq!(
            readiness.combined_status.state,
            CombinedStatusState::Failure
        );
        assert!(!readiness.is_green_within(now, GREEN_FRESHNESS_WINDOW_SECS));
        assert!(!readiness.is_reviewed_and_green_within_8h(now));
    }

    #[test]
    fn fetch_pr_readiness_refuses_oversized_and_malformed_json() {
        // Oversized response fails closed with gitea_merge_train_body_bound.
        let mut small_cfg = config();
        small_cfg.maximum_response_bytes = 64;
        let (client, server) = spawn_fixture(
            small_cfg,
            vec![Reply::Http(http_reply(200, &pr_json(true, json!([])), ""))],
        );
        let err = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("oversized response must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_merge_train_body_bound"
        ));

        // Malformed JSON fails closed with gitea_pr_malformed and redacts secrets.
        let (client, server) = spawn_fixture(
            config(),
            vec![Reply::Http(http_reply(200, "{not-valid-json", ""))],
        );
        let err = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("malformed JSON must fail"));
        let _ = server.join();
        assert!(!format!("{err:?}").contains(SECRET_VALUE));
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_pr_malformed"
        ));
    }

    #[test]
    fn mark_manually_merged_sends_exact_payload_and_rejects_bad_sha_before_http() {
        // Invalid SHAs fail BEFORE any HTTP call (server expects 0 requests).
        let (client, server) = spawn_fixture(config(), vec![]);
        for bad_sha in [
            "",
            "short",
            "0000000000000000000000000000000000000000",
            "ABCDEF0123456789ABCDEF0123456789ABCDEF01",
            "abcdef0123456789abcdef0123456789abcdef0g",
            "abcdef0123456789abcdef0123456789abcdef012",
        ] {
            let err = client
                .mark_manually_merged("OnixResearch", "kiln", 42, bad_sha)
                .err()
                .unwrap_or_else(|| unreachable!("invalid SHA must be rejected: {bad_sha}"));
            assert!(matches!(
                err,
                PortFailure::Domain(ref diag) if diag.code == "gitea_merge_train_sha"
            ));
        }
        // Invalid repo/PR number also fail before HTTP.
        assert!(
            client
                .mark_manually_merged("../escape", "kiln", 42, MERGE_SHA)
                .is_err()
        );
        assert!(
            client
                .mark_manually_merged("OnixResearch", "kiln", 0, MERGE_SHA)
                .is_err()
        );
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert!(requests.is_empty());

        // Positive: valid call sends exact {"Do":"manually-merged","merge_commit_id":"..."}.
        let (client, server) =
            spawn_fixture(config(), vec![Reply::Http(http_reply(200, "{}", ""))]);
        client
            .mark_manually_merged("OnixResearch", "kiln", 42, MERGE_SHA)
            .unwrap_or_else(|error| unreachable!("manual merge succeeds: {error:?}"));
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert_eq!(requests.len(), 1);
        let req = requests
            .first()
            .unwrap_or_else(|| unreachable!("captured request exists"));
        assert_eq!(
            req.request_line,
            "POST /repos/OnixResearch/kiln/pulls/42/merge HTTP/1.1"
        );
        assert!(req.headers.contains(&format!("token {SECRET_VALUE}")));
        assert_eq!(
            String::from_utf8(req.body.clone())
                .unwrap_or_else(|_| unreachable!("request body is UTF-8")),
            format!(r#"{{"Do":"manually-merged","merge_commit_id":"{MERGE_SHA}"}}"#)
        );
    }

    #[test]
    fn mark_manually_merged_handles_non_2xx_timeout_and_ambiguous_outcomes() {
        // 405 Method Not Allowed -> Domain conflict rejection.
        let (client, server) = spawn_fixture(
            config(),
            vec![Reply::Http(http_reply(
                405,
                r#"{"message":"not mergeable"}"#,
                "",
            ))],
        );
        let err = client
            .mark_manually_merged("OnixResearch", "kiln", 42, MERGE_SHA)
            .err()
            .unwrap_or_else(|| unreachable!("405 must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Domain(ref diag) if diag.code == "gitea_merge_train_conflict"
        ));

        // 500 Internal Server Error on mutation -> Unknown (reconciliation required).
        let (client, server) =
            spawn_fixture(config(), vec![Reply::Http(http_reply(500, "error", ""))]);
        let err = client
            .mark_manually_merged("OnixResearch", "kiln", 42, MERGE_SHA)
            .err()
            .unwrap_or_else(|| unreachable!("500 must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_merge_train_response_unknown"
        ));

        // Disconnect mid-write -> Unknown.
        let (client, server) = spawn_fixture(config(), vec![Reply::Disconnect]);
        let err = client
            .mark_manually_merged("OnixResearch", "kiln", 42, MERGE_SHA)
            .err()
            .unwrap_or_else(|| unreachable!("disconnect must fail"));
        let _ = server.join();
        assert!(!format!("{err:?}").contains(SECRET_VALUE));
        assert!(matches!(err, PortFailure::Unknown(_)));

        // Timeout on mutation -> Unknown timeout.
        let (client, server) = spawn_fixture(config(), vec![Reply::Delay]);
        let err = client
            .mark_manually_merged("OnixResearch", "kiln", 42, MERGE_SHA)
            .err()
            .unwrap_or_else(|| unreachable!("timeout must fail"));
        let _ = server.join();
        assert!(!format!("{err:?}").contains(SECRET_VALUE));
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_merge_train_timeout_unknown"
        ));
    }

    #[test]
    fn post_pr_comment_and_deterministic_formatting_helpers() {
        let queue_comment = format_queue_position_comment(42, HEAD_SHA, "dev", 2, 5)
            .unwrap_or_else(|error| unreachable!("queue comment formats: {error:?}"));
        assert!(queue_comment.contains("FIFO position **2 of 5**"));
        assert!(queue_comment.contains(HEAD_SHA));
        assert!(queue_comment.contains("`dev`"));
        // Invalid queue positions fail closed.
        assert!(format_queue_position_comment(42, HEAD_SHA, "dev", 0, 5).is_err());
        assert!(format_queue_position_comment(42, HEAD_SHA, "dev", 6, 5).is_err());

        // needs-rebase deterministic sorting & deduplication of exact file:line list.
        let conflicts = vec![
            ConflictLocation {
                path: "src/z.rs".into(),
                line: 99,
            },
            ConflictLocation {
                path: "Cargo.lock".into(),
                line: 14,
            },
            ConflictLocation {
                path: "Cargo.lock".into(),
                line: 14,
            },
            ConflictLocation {
                path: "Cargo.lock".into(),
                line: 8,
            },
        ];
        let rebase_comment = format_needs_rebase_comment(42, HEAD_SHA, "dev", &conflicts)
            .unwrap_or_else(|error| unreachable!("rebase comment formats: {error:?}"));
        let expected_lines = "- `Cargo.lock:8`\n- `Cargo.lock:14`\n- `src/z.rs:99`\n";
        assert!(rebase_comment.contains(NEEDS_REBASE_LABEL));
        assert!(rebase_comment.ends_with(expected_lines));

        // Negative conflict inputs fail closed.
        assert!(format_needs_rebase_comment(42, HEAD_SHA, "dev", &[]).is_err());
        assert!(
            format_needs_rebase_comment(
                42,
                HEAD_SHA,
                "dev",
                &[ConflictLocation {
                    path: "../escape.rs".into(),
                    line: 1,
                }]
            )
            .is_err()
        );
        assert!(
            format_needs_rebase_comment(
                42,
                HEAD_SHA,
                "dev",
                &[ConflictLocation {
                    path: "src/lib.rs".into(),
                    line: 0,
                }]
            )
            .is_err()
        );

        // HTTP post_pr_comment sends exact body & rejects oversized comment before HTTP.
        let (client, server) = spawn_fixture(
            config(),
            vec![Reply::Http(http_reply(201, r#"{"id":777}"#, ""))],
        );
        let oversized = "x".repeat(MAX_COMMENT_BODY_BYTES + 1);
        assert!(
            client
                .post_pr_comment("OnixResearch", "kiln", 42, &oversized)
                .is_err()
        );
        let posted = client
            .post_pr_comment("OnixResearch", "kiln", 42, &rebase_comment)
            .unwrap_or_else(|error| unreachable!("comment posts: {error:?}"));
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert_eq!(posted.comment_id, 777);
        assert_eq!(requests.len(), 1);
        let req = requests
            .first()
            .unwrap_or_else(|| unreachable!("captured request exists"));
        assert_eq!(
            req.request_line,
            "POST /repos/OnixResearch/kiln/issues/42/comments HTTP/1.1"
        );
        let sent: Value = serde_json::from_slice(&req.body)
            .unwrap_or_else(|_| unreachable!("sent comment JSON parses"));
        assert_eq!(sent.get("body"), Some(&json!(rebase_comment)));
    }

    #[test]
    fn set_and_remove_pr_label_resolve_ids_and_fail_closed_when_missing() {
        let repo_labels = json!([
            {"id": 10, "name": "merge-train"},
            {"id": 11, "name": "needs-rebase"}
        ])
        .to_string();

        // Set `needs-rebase` -> resolves ID 11 -> POSTs {"labels":[11]}.
        // Remove `merge-train` -> resolves ID 10 -> DELETEs .../labels/10.
        // Set missing label -> fails closed with gitea_label_not_found without POSTing.
        let replies = vec![
            Reply::Http(http_reply(200, &repo_labels, "")),
            Reply::Http(http_reply(
                200,
                &json!([{"id": 11, "name": "needs-rebase"}]).to_string(),
                "",
            )),
            Reply::Http(http_reply(200, &repo_labels, "")),
            Reply::Http(http_reply(204, "", "")),
            Reply::Http(http_reply(200, &repo_labels, "")),
        ];
        let (client, server) = spawn_fixture(config(), replies);

        let added_id = client
            .set_pr_label("OnixResearch", "kiln", 42, NEEDS_REBASE_LABEL)
            .unwrap_or_else(|error| unreachable!("set_pr_label succeeds: {error:?}"));
        assert_eq!(added_id, 11);

        let removed_id = client
            .remove_pr_label("OnixResearch", "kiln", 42, MERGE_TRAIN_LABEL)
            .unwrap_or_else(|error| unreachable!("remove_pr_label succeeds: {error:?}"));
        assert_eq!(removed_id, 10);

        let missing_err = client
            .set_pr_label("OnixResearch", "kiln", 42, "nonexistent-label")
            .err()
            .unwrap_or_else(|| unreachable!("missing label must fail"));
        assert!(matches!(
            missing_err,
            PortFailure::Domain(ref diag) if diag.code == "gitea_label_not_found"
        ));

        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert_eq!(requests.len(), 5);
        assert_eq!(
            requests.get(1).map(|r| r.request_line.as_str()),
            Some("POST /repos/OnixResearch/kiln/issues/42/labels HTTP/1.1")
        );
        assert_eq!(
            requests
                .get(1)
                .and_then(|r| std::str::from_utf8(&r.body).ok()),
            Some(r#"{"labels":[11]}"#)
        );
        assert_eq!(
            requests.get(3).map(|r| r.request_line.as_str()),
            Some("DELETE /repos/OnixResearch/kiln/issues/42/labels/10 HTTP/1.1")
        );
    }

    #[test]
    fn label_lookup_paginates_and_client_refuses_redirects_and_rate_limits() {
        // Page 1 has 50 unrelated labels with rel="next"; page 2 has `merge-train` (id 99).
        let page1: Vec<Value> = (1..=PAGE_SIZE)
            .map(|idx| json!({"id": idx, "name": format!("other-{idx}")}))
            .collect();
        let page2 = json!([{"id": 99, "name": "merge-train"}]).to_string();

        let replies = vec![
            Reply::Http(http_reply(
                200,
                &Value::Array(page1).to_string(),
                "Link: <https://git.example.com/api/v1/repos/o/r/labels?page=2>; rel=\"next\"\r\n",
            )),
            Reply::Http(http_reply(200, &page2, "")),
            Reply::Http(http_reply(204, "", "")),
            // 302 redirect on PR readiness must fail closed without following.
            Reply::Http(http_reply(
                302,
                "",
                "Location: https://evil.example.net/steal-token\r\n",
            )),
            // 429 rate limit must surface as Retryable.
            Reply::Http(http_reply(
                429,
                r#"{"message":"slow down"}"#,
                "Retry-After: 5\r\n",
            )),
        ];
        let (client, server) = spawn_fixture(config(), replies);

        let removed = client
            .remove_pr_label("OnixResearch", "kiln", 42, MERGE_TRAIN_LABEL)
            .unwrap_or_else(|error| unreachable!("paginated label removal succeeds: {error:?}"));
        assert_eq!(removed, 99);

        let redirect_err = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("redirect must be rejected"));
        assert!(matches!(
            redirect_err,
            PortFailure::Domain(ref diag) if diag.code == "gitea_merge_train_rejected"
        ));

        let rate_err = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("429 must be retryable"));
        assert!(matches!(
            rate_err,
            PortFailure::Retryable(ref f) if f.code == "gitea_merge_train_rate_limit"
        ));

        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert_eq!(requests.len(), 5);
        assert_eq!(
            requests.get(1).map(|r| r.request_line.as_str()),
            Some("GET /repos/OnixResearch/kiln/labels?page=2&limit=50 HTTP/1.1")
        );
    }

    #[test]
    fn status_timestamps_handle_go_zero_time_fallback_and_future_timestamp_fails_closed() {
        let now = parse_rfc3339_unix_secs("2026-11-30T22:00:00Z")
            .unwrap_or_else(|| unreachable!("fixture timestamp is valid"));
        // Go zero-time updated_at falls back to valid created_at.
        let replies = vec![
            Reply::Http(http_reply(200, &pr_json(true, json!([])), "")),
            Reply::Http(http_reply(
                200,
                &json!([{
                    "id": 1,
                    "user": {"login": "alice"},
                    "state": "APPROVED",
                    "commit_id": HEAD_SHA,
                    "stale": false,
                    "dismissed": false
                }])
                .to_string(),
                "",
            )),
            Reply::Http(http_reply(
                200,
                &json!({
                    "state": "success",
                    "sha": HEAD_SHA,
                    "statuses": [{
                        "id": 20,
                        "status": "success",
                        "context": "kiln/ci",
                        "created_at": "2026-11-30T21:00:00Z",
                        "updated_at": "0001-01-01T00:00:00Z"
                    }]
                })
                .to_string(),
                "",
            )),
        ];
        let (client, server) = spawn_fixture(config(), replies);
        let readiness = client
            .fetch_pr_readiness("OnixResearch", "kiln", 42)
            .unwrap_or_else(|error| unreachable!("readiness lookup succeeds: {error:?}"));
        let _ = server.join();
        assert_eq!(
            readiness.combined_status.latest_status_at.as_deref(),
            Some("2026-11-30T21:00:00Z")
        );
        assert!(readiness.is_reviewed_and_green_within_8h(now));
        // A clock earlier than the status timestamp (future status) fails closed.
        let earlier = parse_rfc3339_unix_secs("2026-11-30T20:59:59Z")
            .unwrap_or_else(|| unreachable!("fixture timestamp is valid"));
        assert!(!readiness.is_reviewed_and_green_within_8h(earlier));
    }

    #[test]
    fn fetch_pr_files_paginates_deduplicates_and_sorts_canonically() {
        let mut page1: Vec<Value> = (0..PAGE_SIZE)
            .map(|idx| json!({"filename": format!("crates/mod-{idx:02}/lib.rs")}))
            .collect();
        // Reverse order on page 1 so we verify canonical sorting across pages.
        page1.reverse();
        let page2 = json!([
            {"filename": "Cargo.lock"},
            {"filename": "crates/mod-00/lib.rs"},
            {"filename": "src/main.rs"}
        ])
        .to_string();

        let replies = vec![
            Reply::Http(http_reply(
                200,
                &Value::Array(page1).to_string(),
                "Link: <https://git.example.com/api/v1/repos/o/r/pulls/42/files?page=2>; rel=\"next\"\r\n",
            )),
            Reply::Http(http_reply(200, &page2, "")),
        ];
        let (client, server) = spawn_fixture(config(), replies);
        let files = client
            .fetch_pr_files("OnixResearch", "kiln", 42)
            .unwrap_or_else(|err| unreachable!("fetch_pr_files succeeds: {err:?}"));
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));

        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests.first().map(|r| r.request_line.as_str()),
            Some("GET /repos/OnixResearch/kiln/pulls/42/files?page=1&limit=50 HTTP/1.1")
        );
        assert_eq!(
            requests.get(1).map(|r| r.request_line.as_str()),
            Some("GET /repos/OnixResearch/kiln/pulls/42/files?page=2&limit=50 HTTP/1.1")
        );
        // 50 unique files from page 1 + 2 new files from page 2 (1 duplicate removed).
        assert_eq!(files.len(), PAGE_SIZE + 2);
        assert_eq!(files.first().map(String::as_str), Some("Cargo.lock"));
        assert_eq!(
            files.get(1).map(String::as_str),
            Some("crates/mod-00/lib.rs")
        );
        assert_eq!(files.last().map(String::as_str), Some("src/main.rs"));
        let mut sorted = files.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(files, sorted);
    }

    #[test]
    fn fetch_pr_files_rejects_excessive_count_malformed_json_and_bad_paths() {
        // Invalid repo/PR number fails BEFORE any HTTP call.
        let (client, server) = spawn_fixture(config(), vec![]);
        assert!(client.fetch_pr_files("../escape", "kiln", 42).is_err());
        assert!(client.fetch_pr_files("OnixResearch", "kiln", 0).is_err());
        let requests = server
            .join()
            .unwrap_or_else(|_| unreachable!("fixture server joins cleanly"));
        assert!(requests.is_empty());

        // Malformed JSON fails closed with gitea_pr_files_malformed.
        let (client, server) =
            spawn_fixture(config(), vec![Reply::Http(http_reply(200, "not-json", ""))]);
        let err = client
            .fetch_pr_files("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("malformed JSON must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_pr_files_malformed"
        ));

        // Path traversal filename fails closed with gitea_pr_files_malformed.
        let (client, server) = spawn_fixture(
            config(),
            vec![Reply::Http(http_reply(
                200,
                &json!([{"filename": "../escape.rs"}]).to_string(),
                "",
            ))],
        );
        let err = client
            .fetch_pr_files("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("traversal path must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_pr_files_malformed"
        ));

        // Exceeding MAX_TOUCHED_PATHS_PER_ENTRY across pages fails closed with gitea_pr_files_bound.
        let pages_needed = (MAX_TOUCHED_PATHS_PER_ENTRY / PAGE_SIZE) + 1;
        let mut big_cfg = config();
        big_cfg.maximum_pages = pages_needed + 2;
        let mut replies = Vec::with_capacity(pages_needed);
        for page_idx in 0..pages_needed {
            let items: Vec<Value> = (0..PAGE_SIZE)
                .map(|item_idx| {
                    json!({
                        "filename": format!("src/file_{:04}.rs", page_idx * PAGE_SIZE + item_idx)
                    })
                })
                .collect();
            let extra = format!(
                "Link: <https://git.example.com/api/v1/repos/o/r/pulls/42/files?page={}>; rel=\"next\"\r\n",
                page_idx + 2
            );
            replies.push(Reply::Http(http_reply(
                200,
                &Value::Array(items).to_string(),
                &extra,
            )));
        }
        let (client, server) = spawn_fixture(big_cfg, replies);
        let err = client
            .fetch_pr_files("OnixResearch", "kiln", 42)
            .err()
            .unwrap_or_else(|| unreachable!("exceeding MAX_TOUCHED_PATHS_PER_ENTRY must fail"));
        let _ = server.join();
        assert!(matches!(
            err,
            PortFailure::Unknown(ref f) if f.code == "gitea_pr_files_bound"
        ));
    }
}
