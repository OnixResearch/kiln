//! Bounded keyset pagination for build matrices and visibility-aware SVG badges.

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::*;

// ---------------------------------------------------------------------------
// Paginated build matrix
// ---------------------------------------------------------------------------

/// Bounded keyset page request over attribute names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MatrixPageRequest {
    limit: usize,
    after: Option<String>,
    status: Option<AttributeStatus>,
}

impl MatrixPageRequest {
    /// Admit a page request. `limit` defaults to [`DEFAULT_MATRIX_PAGE_SIZE`].
    ///
    /// # Errors
    /// Rejects a zero limit, a limit above [`MAX_MATRIX_PAGE_SIZE`], and
    /// malformed cursors.
    pub fn new(
        limit: Option<usize>,
        after: Option<&str>,
        status: Option<AttributeStatus>,
    ) -> Result<Self, ProjectionError> {
        let limit = limit.unwrap_or(DEFAULT_MATRIX_PAGE_SIZE);
        if limit == 0 || limit > MAX_MATRIX_PAGE_SIZE {
            return Err(ProjectionError::InvalidPageSize);
        }
        if let Some(cursor) = after {
            admit_attribute(cursor).map_err(|_| ProjectionError::InvalidCursor)?;
        }
        Ok(Self {
            limit,
            after: after.map(ToOwned::to_owned),
            status,
        })
    }

    #[must_use]
    pub const fn limit(&self) -> usize {
        self.limit
    }
    #[must_use]
    pub fn after(&self) -> Option<&str> {
        self.after.as_deref()
    }
    #[must_use]
    pub const fn status(&self) -> Option<AttributeStatus> {
        self.status
    }
}

/// One page of a build matrix with whole-matrix summary and aggregate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MatrixPageResponse {
    pub rows: Vec<AttributeRow>,
    pub next_cursor: Option<String>,
    pub limit: usize,
    pub total_rows: usize,
    pub matched_rows: usize,
    pub summary: AttributeSummary,
    pub aggregate: CommitState,
}

/// Paginate rows by attribute name (ascending, keyset after the cursor).
/// Summary and aggregate always describe the whole matrix, not the page.
#[must_use]
pub fn paginate_matrix(
    rows: &[AttributeRow],
    request: &MatrixPageRequest,
    evaluation_complete: bool,
) -> MatrixPageResponse {
    let decision = reduce_aggregate(rows, evaluation_complete);
    let mut ordered: Vec<&AttributeRow> = rows
        .iter()
        .filter(|row| request.status.is_none_or(|status| row.status == status))
        .collect();
    ordered.sort_by(|left, right| left.attribute.cmp(&right.attribute));
    let matched_rows = ordered.len();
    let mut remaining = ordered
        .into_iter()
        .filter(|row| {
            request
                .after
                .as_deref()
                .is_none_or(|cursor| row.attribute.as_str() > cursor)
        })
        .peekable();
    let mut page = Vec::with_capacity(request.limit.min(matched_rows));
    while page.len() < request.limit {
        match remaining.next() {
            Some(row) => page.push(row.clone()),
            None => break,
        }
    }
    let next_cursor = if remaining.peek().is_some() {
        page.last().map(|row| row.attribute.clone())
    } else {
        None
    };
    MatrixPageResponse {
        rows: page,
        next_cursor,
        limit: request.limit,
        total_rows: rows.len(),
        matched_rows,
        summary: decision.summary,
        aggregate: decision.state,
    }
}

// ---------------------------------------------------------------------------
// Visibility-aware badges
// ---------------------------------------------------------------------------

/// Declared repository visibility for public projections.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoVisibility {
    Public,
    Private,
}

impl RepoVisibility {
    #[must_use]
    pub const fn is_private(self) -> bool {
        match self {
            Self::Public => false,
            Self::Private => true,
        }
    }

    /// Most restrictive of two declarations (private wins).
    #[must_use]
    pub const fn restrict(self, other: Self) -> Self {
        match (self, other) {
            (Self::Public, Self::Public) => Self::Public,
            (Self::Private, _) | (_, Self::Private) => Self::Private,
        }
    }
}

/// What the badge requester proved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewerAccess {
    /// No credentials presented.
    Anonymous,
    /// Credentials presented but not accepted.
    InvalidCredentials,
    /// An authenticated principal authorized to read the repository.
    Authorized,
}

/// Badge authorization decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum BadgeAuthDecision {
    /// Render the canonical gate status.
    Render { visibility: RepoVisibility },
    /// Presented credentials were rejected (401).
    Unauthenticated,
    /// Unknown repository, or private repository without authorization (404).
    /// Indistinguishable so private repository existence is not leaked.
    NotFound,
}

impl BadgeAuthDecision {
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::Render { .. } => 200,
            Self::Unauthenticated => 401,
            Self::NotFound => 404,
        }
    }

    #[must_use]
    pub const fn cache_control(self) -> &'static str {
        match self {
            Self::Render {
                visibility: RepoVisibility::Public,
            } => BADGE_PUBLIC_CACHE_CONTROL,
            Self::Render {
                visibility: RepoVisibility::Private,
            } => BADGE_PRIVATE_CACHE_CONTROL,
            Self::Unauthenticated | Self::NotFound => BADGE_DENIED_CACHE_CONTROL,
        }
    }
}

/// Decide whether a badge may reveal gate status. `visibility` is `None` for
/// repositories that are not enrolled.
pub const fn decide_badge_access(
    visibility: Option<RepoVisibility>,
    viewer: ViewerAccess,
) -> BadgeAuthDecision {
    match (viewer, visibility) {
        (ViewerAccess::InvalidCredentials, _) => BadgeAuthDecision::Unauthenticated,
        (ViewerAccess::Anonymous | ViewerAccess::Authorized, None) => BadgeAuthDecision::NotFound,
        (ViewerAccess::Anonymous | ViewerAccess::Authorized, Some(RepoVisibility::Public)) => {
            BadgeAuthDecision::Render {
                visibility: RepoVisibility::Public,
            }
        }
        (ViewerAccess::Authorized, Some(RepoVisibility::Private)) => BadgeAuthDecision::Render {
            visibility: RepoVisibility::Private,
        },
        (ViewerAccess::Anonymous, Some(RepoVisibility::Private)) => BadgeAuthDecision::NotFound,
    }
}

/// Status shown on a rendered badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeStatus {
    Passing,
    Failing,
    Pending,
    Running,
    Unknown,
}

impl BadgeStatus {
    const fn descriptor(self) -> (&'static str, &'static str) {
        match self {
            Self::Passing => ("passing", "#4c1"),
            Self::Failing => ("failing", "#e05d44"),
            Self::Pending => ("pending", "#dfb317"),
            Self::Running => ("running", "#007ec6"),
            Self::Unknown => ("unknown", "#9f9f9f"),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.descriptor().0
    }

    /// Flat Shields-style fill colour.
    #[must_use]
    pub const fn color(self) -> &'static str {
        self.descriptor().1
    }

    /// Badge status for an aggregate decision.
    #[must_use]
    pub const fn from_aggregate(state: CommitState, summary: &AttributeSummary) -> Self {
        match state {
            CommitState::Success => Self::Passing,
            CommitState::Failure | CommitState::Error => Self::Failing,
            CommitState::Pending => {
                if summary.running > 0 || summary.total > summary.pending() {
                    Self::Running
                } else {
                    Self::Pending
                }
            }
        }
    }
}

fn escape_xml(value: &str) -> String {
    kiln_types::escape_chars(value, |ch| match ch {
        '&' => Some("&amp;"),
        '<' => Some("&lt;"),
        '>' => Some("&gt;"),
        '"' => Some("&quot;"),
        '\'' => Some("&apos;"),
        _ => None,
    })
}

/// Render a deterministic, compact, flat Shields-style SVG badge. The label is
/// stripped of control characters, bounded and XML-escaped.
#[must_use]
pub fn render_badge_svg(label: &str, status: BadgeStatus) -> String {
    let clean_label: String = label
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_BADGE_LABEL_CHARS)
        .collect();
    let status_text = status.as_str();
    let color = status.color();
    let label_width = clean_label
        .chars()
        .count()
        .saturating_mul(BADGE_CHAR_WIDTH_PX)
        .saturating_add(BADGE_SEGMENT_PADDING_PX)
        .max(BADGE_MIN_SEGMENT_WIDTH_PX);
    let status_width = status_text
        .chars()
        .count()
        .saturating_mul(BADGE_CHAR_WIDTH_PX)
        .saturating_add(BADGE_SEGMENT_PADDING_PX)
        .max(BADGE_MIN_SEGMENT_WIDTH_PX);
    let total_width = label_width.saturating_add(status_width);
    let label_x = label_width / 2;
    let status_x = label_width.saturating_add(status_width / 2);
    let escaped_label = escape_xml(&clean_label);
    let aria_label = format!("{escaped_label}: {status_text}");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{total_width}\" height=\"{BADGE_HEIGHT_PX}\" role=\"img\" aria-label=\"{aria_label}\">\
<title>{aria_label}</title>\
<clipPath id=\"r\"><rect width=\"{total_width}\" height=\"{BADGE_HEIGHT_PX}\" rx=\"3\" fill=\"#fff\"/></clipPath>\
<g clip-path=\"url(#r)\">\
<rect width=\"{label_width}\" height=\"{BADGE_HEIGHT_PX}\" fill=\"#555\"/>\
<rect x=\"{label_width}\" width=\"{status_width}\" height=\"{BADGE_HEIGHT_PX}\" fill=\"{color}\"/>\
</g>\
<g fill=\"#fff\" text-anchor=\"middle\" font-family=\"Verdana,Geneva,DejaVu Sans,sans-serif\" font-size=\"11\">\
<text x=\"{label_x}\" y=\"14\">{escaped_label}</text>\
<text x=\"{status_x}\" y=\"14\">{status_text}</text>\
</g>\
</svg>"
    )
}
