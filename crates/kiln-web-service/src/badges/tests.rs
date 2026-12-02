#[test]
fn parses_valid_badge_targets_with_and_without_branch() {
    assert_eq!(
        super::parse_badge_target("/badges/OnixResearch/kiln.svg"),
        Some(("OnixResearch".to_owned(), "kiln".to_owned(), None))
    );
    assert_eq!(
        super::parse_badge_target("/badges/org_1/repo-2.v1.svg?branch=main"),
        Some((
            "org_1".to_owned(),
            "repo-2.v1".to_owned(),
            Some("main".to_owned()),
        ))
    );
    assert_eq!(
        super::parse_badge_target("/badges/OnixResearch/kiln.svg?branch=feat%2Fbadges"),
        Some((
            "OnixResearch".to_owned(),
            "kiln".to_owned(),
            Some("feat/badges".to_owned()),
        ))
    );
}

#[test]
fn rejects_invalid_segments_traversal_and_malformed_queries() {
    let long_seg = "a".repeat(super::MAX_SEGMENT_BYTES + 1);
    let long_branch = "b".repeat(super::MAX_BRANCH_BYTES + 1);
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
            super::parse_badge_target(invalid),
            None,
            "expected rejection for {invalid}"
        );
    }
}

#[test]
fn renders_deterministic_svg_with_xml_escaping_and_bounded_label() {
    let escaped = super::render_svg_badge(
        "<script>alert(\"x\" & 'y')</script>",
        super::BadgeStatus::Failing,
    );
    assert!(escaped.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
    assert!(escaped.contains("role=\"img\""));
    assert!(escaped.contains(
        "<title>&lt;script&gt;alert(&quot;x&quot; &amp; &apos;y&apos;)&lt;/script&gt;: failing</title>"
    ));
    assert!(!escaped.contains("<script>"));

    let overlong = "x".repeat(super::MAX_LABEL_CHARS + 20);
    let bounded = super::render_svg_badge(&overlong, super::BadgeStatus::Passing);
    assert!(bounded.contains(&format!(
        "<title>{}: passing</title>",
        "x".repeat(super::MAX_LABEL_CHARS)
    )));

    for status in [
        super::BadgeStatus::Passing,
        super::BadgeStatus::Failing,
        super::BadgeStatus::Pending,
        super::BadgeStatus::Running,
        super::BadgeStatus::Unknown,
    ] {
        let first = super::render_svg_badge("OnixResearch/kiln", status);
        let second = super::render_svg_badge("OnixResearch/kiln", status);
        assert_eq!(first, second);
        assert!(first.contains(&format!(": {}</title>", status.as_str())));
        assert!(first.contains(&format!("fill=\"{}\"", status.color())));
    }
}

#[test]
fn badge_response_sets_svg_content_type_and_no_cache_header() {
    let resp = super::badge_response(
        "OnixResearch",
        "kiln",
        Some("main"),
        super::BadgeStatus::Passing,
    );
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
    is_terminal: bool,
    is_success: bool,
    check_outcome: &str,
) -> kiln_core::change_review::CiFact {
    kiln_core::change_review::CiFact {
        project: "kiln".to_owned(),
        repository: repo.to_owned(),
        revision: "abc123".to_owned(),
        run_id: format!("run-{ordinal}"),
        ordinal,
        success: is_success,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal: is_terminal,
        untrusted: None,
        checks: vec![kiln_core::change_review::CiCheck {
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
        super::status_from_ci_facts("onixresearch", "kiln", &facts),
        super::BadgeStatus::Passing
    );
    assert_eq!(
        super::status_from_ci_facts("OnixResearch", "missing", &facts),
        super::BadgeStatus::Unknown
    );

    let running = vec![fact("OnixResearch/kiln", 3, false, false, "pass")];
    assert_eq!(
        super::status_from_ci_facts("OnixResearch", "kiln", &running),
        super::BadgeStatus::Running
    );

    let pending = vec![fact("OnixResearch/kiln", 4, false, false, "unknown")];
    assert_eq!(
        super::status_from_ci_facts("OnixResearch", "kiln", &pending),
        super::BadgeStatus::Pending
    );
}
