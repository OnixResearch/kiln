//! Pure Rust SSR embeddable SVG build status badges.
//!
//! Two routes share one visibility decision from the pure core
//! (`kiln_ci_core::forge_projection`):
//!
//! * `GET /api/v1/ci/badge/{owner}/{repo}.svg` is canonical. Unknown
//!   repositories and private repositories without an authorized principal
//!   return `404` (indistinguishable), rejected credentials return `401`, and
//!   every denial carries `Cache-Control: no-store` and no gate status.
//! * `GET /badges/{owner}/{repo}.svg` is the legacy embed route. It never
//!   reveals non-public gate status: unknown or unauthorized private
//!   repositories render a constant `unknown` badge with `no-store`.
// r[impl kiln.ci.forge.badges]

#[cfg(test)]
mod tests;

pub use kiln_ci_core::forge_projection::BadgeStatus;
use kiln_ci_core::forge_projection::{
    BadgeAuthDecision, RepoVisibility, ViewerAccess, decide_badge_access,
};

/// Maximum byte length admitted for `<owner>` or `<repo>` path segments.
pub const MAX_SEGMENT_BYTES: usize = 64;
/// Maximum byte length admitted for the optional `?branch=` query value.
pub const MAX_BRANCH_BYTES: usize = 128;
/// Maximum character count rendered in the badge left-hand label.
pub const MAX_LABEL_CHARS: usize = kiln_ci_core::forge_projection::MAX_BADGE_LABEL_CHARS;
/// Legacy embeddable badge route prefix.
pub const LEGACY_BADGE_PREFIX: &str = "/badges/";
/// Canonical visibility-aware badge route prefix.
pub const CANONICAL_BADGE_PREFIX: &str = "/api/v1/ci/badge/";

const SVG_CONTENT_TYPE: &str = "image/svg+xml; charset=utf-8";

/// Parse `/badges/<owner>/<repo>.svg` with an optional `?branch=<name>` query parameter.
#[must_use]
pub fn parse_badge_target(target: &str) -> Option<(String, String, Option<String>)> {
    parse_badge_target_with_prefix(target, LEGACY_BADGE_PREFIX)
}

/// Parse `/api/v1/ci/badge/<owner>/<repo>.svg` with an optional `?branch=<name>`.
#[must_use]
pub fn parse_canonical_badge_target(target: &str) -> Option<(String, String, Option<String>)> {
    parse_badge_target_with_prefix(target, CANONICAL_BADGE_PREFIX)
}

fn parse_badge_target_with_prefix(
    target: &str,
    prefix: &str,
) -> Option<(String, String, Option<String>)> {
    if target.contains('#') {
        return None;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    let rest = path.strip_prefix(prefix)?;
    let (owner, repo_svg) = rest.split_once('/')?;
    if repo_svg.contains('/') {
        return None;
    }
    let repo = repo_svg.strip_suffix(".svg")?;
    if !valid_segment(owner) || !valid_segment(repo) {
        return None;
    }
    let branch = match query {
        None => None,
        Some(raw) => Some(parse_branch_query(raw)?),
    };
    Some((owner.to_owned(), repo.to_owned(), branch))
}

fn valid_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= MAX_SEGMENT_BYTES
        && segment != "."
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn parse_branch_query(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('&') {
        return None;
    }
    let (key, value) = raw.split_once('=')?;
    if key != "branch" || value.is_empty() || value.len() > MAX_BRANCH_BYTES.saturating_mul(3) {
        return None;
    }
    let decoded = decode_percent_utf8(value)?;
    if decoded.is_empty()
        || decoded.len() > MAX_BRANCH_BYTES
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    Some(decoded)
}

pub(crate) fn decode_percent_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0_usize;
    while let Some(&byte) = bytes.get(idx) {
        if byte == b'%' {
            let hi = *bytes.get(idx.checked_add(1)?)?;
            let lo = *bytes.get(idx.checked_add(2)?)?;
            let decoded = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
            out.push(decoded);
            idx = idx.checked_add(3)?;
        } else {
            out.push(byte);
            idx = idx.checked_add(1)?;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Render a deterministic, compact, flat Shields-style SVG badge.
///
/// Delegates to the shared pure core so every badge surface renders identically.
#[must_use]
pub fn render_svg_badge(label: &str, status: BadgeStatus) -> String {
    kiln_ci_core::forge_projection::render_badge_svg(label, status)
}

fn badge_label(owner: &str, repo: &str, branch: Option<&str>) -> String {
    match branch {
        Some(branch) => format!("{owner}/{repo}@{branch}"),
        None => format!("{owner}/{repo}"),
    }
}

fn svg_response(
    label: &str,
    status: BadgeStatus,
    cache_control: &str,
) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status: 200,
        content_type: SVG_CONTENT_TYPE,
        body: render_svg_badge(label, status).into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", cache_control.to_owned())],
    }
}

/// Build an HTTP 200 SVG response for a public repository build status badge.
#[must_use]
pub fn badge_response(
    owner: &str,
    repo: &str,
    branch: Option<&str>,
    status: BadgeStatus,
) -> crate::engine::ApiResponse {
    svg_response(
        &badge_label(owner, repo, branch),
        status,
        kiln_ci_core::forge_projection::BADGE_PUBLIC_CACHE_CONTROL,
    )
}

/// Denial carrying no gate status and `Cache-Control: no-store`.
fn denied_response(decision: BadgeAuthDecision) -> crate::engine::ApiResponse {
    let code = match decision {
        BadgeAuthDecision::Unauthenticated => "unauthorized",
        BadgeAuthDecision::NotFound | BadgeAuthDecision::Render { .. } => "not_found",
    };
    crate::engine::ApiResponse {
        status: decision.http_status(),
        content_type: "application/json",
        body: format!("{{\"code\":\"{code}\"}}").into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", decision.cache_control().to_owned())],
    }
}

/// One enrolled project's declared visibility and canonical repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectVisibility {
    pub project_id: String,
    pub repository: String,
    pub visibility: RepoVisibility,
}

/// Declared visibility of `<owner>/<repo>`: `None` when no enrolled project
/// or canonical CI fact names it; private when any matching project is private.
#[must_use]
pub fn repository_visibility(
    projects: &[ProjectVisibility],
    facts: &[kiln_review_core::change_review::CiFact],
    owner: &str,
    repo: &str,
) -> Option<RepoVisibility> {
    let fact_projects: std::collections::BTreeSet<&str> = facts
        .iter()
        .filter(|fact| repository_matches(&fact.repository, owner, repo))
        .map(|fact| fact.project.as_str())
        .collect();
    let mut matched = projects.iter().filter(|project| {
        repository_matches(&project.repository, owner, repo)
            || fact_projects.contains(project.project_id.as_str())
    });
    let first = matched.next()?.visibility;
    let declared = matched.fold(first, |visibility, project| {
        visibility.restrict(project.visibility)
    });
    // Facts for a repository no enrolled project declares stay private.
    let orphan_fact = fact_projects
        .iter()
        .any(|id| !projects.iter().any(|project| project.project_id == *id));
    Some(if orphan_fact {
        RepoVisibility::Private
    } else {
        declared
    })
}

/// Viewer access proven by an HTTP request.
#[must_use]
pub fn viewer_access(
    principal: Option<&crate::access::Principal>,
    presented_credentials: bool,
) -> ViewerAccess {
    match principal {
        Some(principal) => match principal.role {
            crate::engine::Role::Operator | crate::engine::Role::Viewer => ViewerAccess::Authorized,
            crate::engine::Role::Worker => ViewerAccess::Anonymous,
        },
        None if presented_credentials => ViewerAccess::InvalidCredentials,
        None => ViewerAccess::Anonymous,
    }
}

/// Inputs shared by both badge routes.
#[derive(Clone, Copy, Debug)]
pub struct BadgeRequest<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub branch: Option<&'a str>,
    pub viewer: ViewerAccess,
    pub projects: &'a [ProjectVisibility],
    pub facts: &'a [kiln_review_core::change_review::CiFact],
}

/// Canonical `GET /api/v1/ci/badge/{owner}/{repo}.svg` response.
#[must_use]
pub fn canonical_badge_response(request: &BadgeRequest<'_>) -> crate::engine::ApiResponse {
    let visibility =
        repository_visibility(request.projects, request.facts, request.owner, request.repo);
    match decide_badge_access(visibility, request.viewer) {
        decision @ BadgeAuthDecision::Render { .. } => svg_response(
            &badge_label(request.owner, request.repo, request.branch),
            status_from_ci_facts_for_projects(
                request.owner,
                request.repo,
                request.projects,
                request.facts,
            ),
            decision.cache_control(),
        ),
        decision @ (BadgeAuthDecision::Unauthenticated | BadgeAuthDecision::NotFound) => {
            denied_response(decision)
        }
    }
}

/// Legacy `GET /badges/{owner}/{repo}.svg` response. Embeds keep working, but
/// non-public gate status is never revealed: denials render a constant
/// `unknown` badge with `Cache-Control: no-store`.
#[must_use]
pub fn legacy_badge_response(request: &BadgeRequest<'_>) -> crate::engine::ApiResponse {
    let visibility =
        repository_visibility(request.projects, request.facts, request.owner, request.repo);
    let viewer = match request.viewer {
        // The legacy embed route never answers 401; it simply reveals nothing.
        ViewerAccess::InvalidCredentials => ViewerAccess::Anonymous,
        ViewerAccess::Anonymous | ViewerAccess::Authorized => request.viewer,
    };
    let label = badge_label(request.owner, request.repo, request.branch);
    match decide_badge_access(visibility, viewer) {
        decision @ BadgeAuthDecision::Render { .. } => svg_response(
            &label,
            status_from_ci_facts_for_projects(
                request.owner,
                request.repo,
                request.projects,
                request.facts,
            ),
            decision.cache_control(),
        ),
        BadgeAuthDecision::Unauthenticated | BadgeAuthDecision::NotFound => svg_response(
            &label,
            BadgeStatus::Unknown,
            kiln_ci_core::forge_projection::BADGE_DENIED_CACHE_CONTROL,
        ),
    }
}

/// Derive the latest [`BadgeStatus`] for `<owner>/<repo>` from canonical `CiFact` records.
#[must_use]
pub fn status_from_ci_facts(
    owner: &str,
    repo: &str,
    facts: &[kiln_review_core::change_review::CiFact],
) -> BadgeStatus {
    status_from_ci_facts_for_projects(owner, repo, &[], facts)
}

/// Derive the latest [`BadgeStatus`] for `<owner>/<repo>`, matching facts either
/// directly by `fact.repository` or through their enrolled project's canonical
/// repository path (local git runs store a 64-hex repository digest on the fact).
#[must_use]
pub fn status_from_ci_facts_for_projects(
    owner: &str,
    repo: &str,
    projects: &[ProjectVisibility],
    facts: &[kiln_review_core::change_review::CiFact],
) -> BadgeStatus {
    let latest = facts
        .iter()
        .filter(|fact| fact_matches_repository(fact, projects, owner, repo))
        .max_by_key(|fact| fact.ordinal);

    match latest {
        None => BadgeStatus::Unknown,
        Some(fact) if fact.terminal => {
            if fact.success {
                BadgeStatus::Passing
            } else {
                BadgeStatus::Failing
            }
        }
        Some(fact) => {
            let has_finished_check = fact.checks.iter().any(|check| {
                matches!(
                    check.outcome.as_str(),
                    "pass" | "fail" | "cancelled" | "skipped"
                )
            });
            if has_finished_check {
                BadgeStatus::Running
            } else {
                BadgeStatus::Pending
            }
        }
    }
}

/// Whether a canonical `CiFact` belongs to `<owner>/<repo>` directly or through
/// its enrolled project's canonical repository path.
#[must_use]
pub fn fact_matches_repository(
    fact: &kiln_review_core::change_review::CiFact,
    projects: &[ProjectVisibility],
    owner: &str,
    repo: &str,
) -> bool {
    repository_matches(&fact.repository, owner, repo)
        || projects.iter().any(|project| {
            project.project_id == fact.project
                && repository_matches(&project.repository, owner, repo)
        })
}

/// Whether a canonical repository (URL, SCP-style remote or path) names `<owner>/<repo>`.
#[must_use]
pub fn repository_matches(candidate: &str, owner: &str, repo: &str) -> bool {
    let trimmed = candidate.trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let mut parts = without_git
        .split(['/', ':'])
        .filter(|part| !part.is_empty());
    let Some(last) = parts.next_back() else {
        return false;
    };
    let Some(prev) = parts.next_back() else {
        return false;
    };
    prev.eq_ignore_ascii_case(owner) && last.eq_ignore_ascii_case(repo)
}
