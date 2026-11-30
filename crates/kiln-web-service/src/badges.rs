//! Pure Rust SSR embeddable SVG build status badges (`GET /badges/{owner}/{repo}.svg`).

use crate::engine::ApiResponse;

/// Maximum byte length admitted for `<owner>` or `<repo>` path segments.
pub const MAX_SEGMENT_BYTES: usize = 64;
/// Maximum byte length admitted for the optional `?branch=` query value.
pub const MAX_BRANCH_BYTES: usize = 128;
/// Maximum character count rendered in the badge left-hand label.
pub const MAX_LABEL_CHARS: usize = 64;

const BADGE_HEIGHT_PX: usize = 20;
const CHAR_WIDTH_PX: usize = 7;
const SEGMENT_PADDING_PX: usize = 12;
const MIN_SEGMENT_WIDTH_PX: usize = 24;

/// Build status displayed on a rendered SVG badge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadgeStatus {
    Passing,
    Failing,
    Pending,
    Running,
    Unknown,
}

impl BadgeStatus {
    /// Canonical lowercase status text displayed in the right-hand segment.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passing => "passing",
            Self::Failing => "failing",
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Unknown => "unknown",
        }
    }

    /// Flat Shields-style fill color for the right-hand status segment.
    #[must_use]
    pub const fn color(self) -> &'static str {
        match self {
            Self::Passing => "#4c1",
            Self::Failing => "#e05d44",
            Self::Pending => "#dfb317",
            Self::Running => "#007ec6",
            Self::Unknown => "#9f9f9f",
        }
    }
}

/// Parse `/badges/<owner>/<repo>.svg` with an optional `?branch=<name>` query parameter.
#[must_use]
pub fn parse_badge_target(target: &str) -> Option<(String, String, Option<String>)> {
    if target.contains('#') {
        return None;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    let rest = path.strip_prefix("/badges/")?;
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

fn decode_percent_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while let Some(&byte) = bytes.get(idx) {
        if byte == b'%' {
            let hi = *bytes.get(idx + 1)?;
            let lo = *bytes.get(idx + 2)?;
            let decoded = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
            out.push(decoded);
            idx += 3;
        } else {
            out.push(byte);
            idx += 1;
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

fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render a deterministic, compact, flat Shields-style SVG badge.
#[must_use]
pub fn render_svg_badge(label: &str, status: BadgeStatus) -> String {
    let clean_label: String = label
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_LABEL_CHARS)
        .collect();
    let status_text = status.as_str();
    let color = status.color();

    let label_chars = clean_label.chars().count();
    let status_chars = status_text.chars().count();
    let label_width = (label_chars * CHAR_WIDTH_PX + SEGMENT_PADDING_PX).max(MIN_SEGMENT_WIDTH_PX);
    let status_width =
        (status_chars * CHAR_WIDTH_PX + SEGMENT_PADDING_PX).max(MIN_SEGMENT_WIDTH_PX);
    let total_width = label_width + status_width;

    let label_x = label_width / 2;
    let status_x = label_width + status_width / 2;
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

/// Build an HTTP 200 SVG response for a repository build status badge.
#[must_use]
pub fn badge_response(
    owner: &str,
    repo: &str,
    branch: Option<&str>,
    status: BadgeStatus,
) -> ApiResponse {
    let label = match branch {
        Some(branch) => format!("{owner}/{repo}@{branch}"),
        None => format!("{owner}/{repo}"),
    };
    let svg = render_svg_badge(&label, status);
    ApiResponse {
        status: 200,
        content_type: "image/svg+xml; charset=utf-8",
        body: svg.into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-cache, max-age=0".to_owned())],
    }
}

/// Derive the latest [`BadgeStatus`] for `<owner>/<repo>` from canonical `CiFact` records.
#[must_use]
pub fn status_from_ci_facts(
    owner: &str,
    repo: &str,
    facts: &[kiln_core::change_review::CiFact],
) -> BadgeStatus {
    let latest = facts
        .iter()
        .filter(|fact| repository_matches(&fact.repository, owner, repo))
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
            let any_check_done = fact.checks.iter().any(|check| {
                matches!(
                    check.outcome.as_str(),
                    "pass" | "fail" | "cancelled" | "skipped"
                )
            });
            if any_check_done {
                BadgeStatus::Running
            } else {
                BadgeStatus::Pending
            }
        }
    }
}

fn repository_matches(candidate: &str, owner: &str, repo: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_core::change_review::{CiCheck, CiFact};

    #[test]
    fn parses_valid_badge_targets_with_and_without_branch() {
        assert_eq!(
            parse_badge_target("/badges/OnixResearch/kiln.svg"),
            Some(("OnixResearch".to_owned(), "kiln".to_owned(), None))
        );
        assert_eq!(
            parse_badge_target("/badges/org_1/repo-2.v1.svg?branch=main"),
            Some((
                "org_1".to_owned(),
                "repo-2.v1".to_owned(),
                Some("main".to_owned()),
            ))
        );
        assert_eq!(
            parse_badge_target("/badges/OnixResearch/kiln.svg?branch=feat%2Fbadges"),
            Some((
                "OnixResearch".to_owned(),
                "kiln".to_owned(),
                Some("feat/badges".to_owned()),
            ))
        );
    }

    #[test]
    fn rejects_invalid_segments_traversal_and_malformed_queries() {
        let long_seg = "a".repeat(MAX_SEGMENT_BYTES + 1);
        let long_branch = "b".repeat(MAX_BRANCH_BYTES + 1);
        let long_seg_target = format!("/badges/{long_seg}/kiln.svg");
        let long_branch_target = format!("/badges/OnixResearch/kiln.svg?branch={long_branch}");

        for invalid in [
            "/badges/",
            "/badges/OnixResearch",
            "/badges/OnixResearch/kiln",
            "/badges/OnixResearch/kiln.png",
            "/badges/OnixResearch/kiln.svg/extra",
            "/badges//kiln.svg",
            "/badges/OnixResearch/.svg",
            "/badges/../kiln.svg",
            "/badges/OnixResearch/..svg",
            "/badges/OnixResearch/foo..bar.svg",
            "/badges/./kiln.svg",
            "/badges/OnixResearch/kiln.svg?",
            "/badges/OnixResearch/kiln.svg?branch=",
            "/badges/OnixResearch/kiln.svg?other=main",
            "/badges/OnixResearch/kiln.svg?branch=main&extra=1",
            "/badges/OnixResearch/kiln.svg?branch=bad%00branch",
            "/badges/OnixResearch/kiln.svg?branch=bad%zz",
            "/badges/OnixResearch/kiln.svg#frag",
            "/badges/Onix%20Research/kiln.svg",
            long_seg_target.as_str(),
            long_branch_target.as_str(),
        ] {
            assert_eq!(
                parse_badge_target(invalid),
                None,
                "expected rejection for {invalid}"
            );
        }
    }

    #[test]
    fn renders_deterministic_svg_with_xml_escaping_and_bounded_label() {
        let escaped = render_svg_badge("<script>alert(\"x\" & 'y')</script>", BadgeStatus::Failing);
        assert!(escaped.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(escaped.contains("role=\"img\""));
        assert!(escaped.contains("<title>&lt;script&gt;alert(&quot;x&quot; &amp; &apos;y&apos;)&lt;/script&gt;: failing</title>"));
        assert!(!escaped.contains("<script>"));

        let overlong = "x".repeat(MAX_LABEL_CHARS + 20);
        let bounded = render_svg_badge(&overlong, BadgeStatus::Passing);
        assert!(bounded.contains(&format!(
            "<title>{}: passing</title>",
            "x".repeat(MAX_LABEL_CHARS)
        )));

        for status in [
            BadgeStatus::Passing,
            BadgeStatus::Failing,
            BadgeStatus::Pending,
            BadgeStatus::Running,
            BadgeStatus::Unknown,
        ] {
            let first = render_svg_badge("OnixResearch/kiln", status);
            let second = render_svg_badge("OnixResearch/kiln", status);
            assert_eq!(first, second);
            assert!(first.contains(&format!(": {}</title>", status.as_str())));
            assert!(first.contains(&format!("fill=\"{}\"", status.color())));
        }
    }

    #[test]
    fn badge_response_sets_svg_content_type_and_no_cache_header() {
        let resp = badge_response("OnixResearch", "kiln", Some("main"), BadgeStatus::Passing);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.content_type, "image/svg+xml; charset=utf-8");
        assert_eq!(
            resp.headers,
            vec![("Cache-Control", "no-cache, max-age=0".to_owned())]
        );
        let body = String::from_utf8(resp.body).unwrap_or_default();
        assert!(body.contains("<title>OnixResearch/kiln@main: passing</title>"));
    }

    fn fact(
        repo: &str,
        ordinal: u64,
        terminal: bool,
        success: bool,
        check_outcome: &str,
    ) -> CiFact {
        CiFact {
            project: "kiln".to_owned(),
            repository: repo.to_owned(),
            revision: "abc123".to_owned(),
            run_id: format!("run-{ordinal}"),
            ordinal,
            success,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal,
            untrusted: None,
            checks: vec![CiCheck {
                name: "test".to_owned(),
                kind: "test".to_owned(),
                outcome: check_outcome.to_owned(),
                artifact_digest: None,
            }],
        }
    }

    #[test]
    fn status_from_ci_facts_picks_latest_matching_repository() {
        let facts = vec![
            fact(
                "https://github.com/OnixResearch/kiln.git",
                1,
                true,
                false,
                "fail",
            ),
            fact(
                "git@github.com:OnixResearch/kiln.git",
                2,
                true,
                true,
                "pass",
            ),
            fact("OnixResearch/other", 99, true, false, "fail"),
        ];
        assert_eq!(
            status_from_ci_facts("onixresearch", "kiln", &facts),
            BadgeStatus::Passing
        );
        assert_eq!(
            status_from_ci_facts("OnixResearch", "missing", &facts),
            BadgeStatus::Unknown
        );

        let running = vec![fact("OnixResearch/kiln", 3, false, false, "pass")];
        assert_eq!(
            status_from_ci_facts("OnixResearch", "kiln", &running),
            BadgeStatus::Running
        );

        let pending = vec![fact("OnixResearch/kiln", 4, false, false, "unknown")];
        assert_eq!(
            status_from_ci_facts("OnixResearch", "kiln", &pending),
            BadgeStatus::Pending
        );
    }
}
