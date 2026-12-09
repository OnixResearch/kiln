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
) -> kiln_review_core::change_review::CiFact {
    kiln_review_core::change_review::CiFact {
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
        checks: vec![kiln_review_core::change_review::CiCheck {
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

fn projects(
    visibility: kiln_ci_core::forge_projection::RepoVisibility,
) -> Vec<super::ProjectVisibility> {
    vec![super::ProjectVisibility {
        project_id: "kiln".to_owned(),
        repository: "/srv/git/OnixResearch/kiln".to_owned(),
        visibility,
    }]
}

fn request<'a>(
    viewer: kiln_ci_core::forge_projection::ViewerAccess,
    projects: &'a [super::ProjectVisibility],
    facts: &'a [kiln_review_core::change_review::CiFact],
    repo: &'a str,
) -> super::BadgeRequest<'a> {
    super::BadgeRequest {
        owner: "OnixResearch",
        repo,
        branch: None,
        viewer,
        projects,
        facts,
    }
}

fn cache_control(resp: &crate::engine::ApiResponse) -> Option<&str> {
    resp.headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
        .map(|(_, value)| value.as_str())
}

#[test]
fn parses_canonical_badge_targets_only_under_the_api_prefix() {
    assert_eq!(
        super::parse_canonical_badge_target("/api/v1/ci/badge/OnixResearch/kiln.svg?branch=main"),
        Some((
            "OnixResearch".to_owned(),
            "kiln".to_owned(),
            Some("main".to_owned())
        ))
    );
    for invalid in [
        "/badges/OnixResearch/kiln.svg",
        "/api/v1/ci/badge/OnixResearch/kiln",
        "/api/v1/ci/badge/../kiln.svg",
        "/api/v1/ci/badge/OnixResearch/kiln.svg/extra",
    ] {
        assert_eq!(
            super::parse_canonical_badge_target(invalid),
            None,
            "{invalid}"
        );
    }
}

// r[verify kiln.ci.forge.badges.scenario]
#[test]
fn canonical_badge_denies_unauthenticated_private_repository_without_leaking_status() {
    use kiln_ci_core::forge_projection::{RepoVisibility, ViewerAccess};
    let facts = vec![fact("OnixResearch/kiln", 7, true, false, "fail")];
    let private = projects(RepoVisibility::Private);
    for viewer in [ViewerAccess::Anonymous, ViewerAccess::InvalidCredentials] {
        let resp = super::canonical_badge_response(&request(viewer, &private, &facts, "kiln"));
        assert!(matches!(resp.status, 401 | 404), "{viewer:?}");
        assert_eq!(cache_control(&resp), Some("no-store"));
        assert_eq!(resp.content_type, "application/json");
        let body = String::from_utf8(resp.body).unwrap_or_default();
        assert!(
            !body.contains("failing") && !body.contains("<svg"),
            "{body}"
        );
    }
    // Anonymous private and unknown repositories are indistinguishable.
    let anonymous_private = super::canonical_badge_response(&request(
        ViewerAccess::Anonymous,
        &private,
        &facts,
        "kiln",
    ));
    let unknown = super::canonical_badge_response(&request(
        ViewerAccess::Anonymous,
        &private,
        &facts,
        "missing",
    ));
    assert_eq!(anonymous_private.status, 404);
    assert_eq!(anonymous_private.status, unknown.status);
    assert_eq!(anonymous_private.body, unknown.body);
    assert_eq!(anonymous_private.headers, unknown.headers);
    assert_eq!(
        super::canonical_badge_response(&request(
            ViewerAccess::InvalidCredentials,
            &private,
            &facts,
            "kiln"
        ))
        .status,
        401
    );
    // Authorized principals see the private status, never cached publicly.
    let authorized = super::canonical_badge_response(&request(
        ViewerAccess::Authorized,
        &private,
        &facts,
        "kiln",
    ));
    assert_eq!(authorized.status, 200);
    assert_eq!(cache_control(&authorized), Some("private, no-store"));
    assert!(
        String::from_utf8(authorized.body)
            .unwrap_or_default()
            .contains(": failing</title>")
    );
    // Public repositories render for anonymous readers.
    let public = projects(RepoVisibility::Public);
    let anonymous_public =
        super::canonical_badge_response(&request(ViewerAccess::Anonymous, &public, &facts, "kiln"));
    assert_eq!(anonymous_public.status, 200);
    assert_eq!(
        cache_control(&anonymous_public),
        Some("no-cache, max-age=0")
    );

    // Local git runs store a 64-hex repository digest on `CiFact::repository`;
    // badge projection resolves it through the enrolled project's canonical path.
    let digest_facts = vec![kiln_review_core::change_review::CiFact {
        project: "kiln-self-ci".to_owned(),
        repository: "0f39cf5b4a1d841b012ec9cdec4db64cf65c1c9e0d76740269a2b2131eb8ecf7".to_owned(),
        revision: "b".repeat(40),
        run_id: "run-digest-pass".to_owned(),
        ordinal: 99,
        success: true,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal: true,
        untrusted: None,
        checks: vec![],
    }];
    let digest_projects = vec![super::ProjectVisibility {
        project_id: "kiln-self-ci".to_owned(),
        repository: "/home/brittonr/git/OnixResearch/kiln".to_owned(),
        visibility: RepoVisibility::Public,
    }];
    let digest_badge = super::canonical_badge_response(&request(
        ViewerAccess::Anonymous,
        &digest_projects,
        &digest_facts,
        "kiln",
    ));
    assert_eq!(digest_badge.status, 200);
    assert!(
        String::from_utf8(digest_badge.body)
            .unwrap_or_default()
            .contains(": passing</title>")
    );
}

#[test]
fn legacy_badge_route_never_reveals_non_public_status() {
    use kiln_ci_core::forge_projection::{RepoVisibility, ViewerAccess};
    let facts = vec![fact("OnixResearch/kiln", 7, true, true, "pass")];
    let private = projects(RepoVisibility::Private);
    for viewer in [ViewerAccess::Anonymous, ViewerAccess::InvalidCredentials] {
        let resp = super::legacy_badge_response(&request(viewer, &private, &facts, "kiln"));
        assert_eq!(resp.status, 200);
        assert_eq!(cache_control(&resp), Some("no-store"));
        let body = String::from_utf8(resp.body).unwrap_or_default();
        assert!(body.contains(": unknown</title>") && !body.contains("passing"));
    }
    let unknown =
        super::legacy_badge_response(&request(ViewerAccess::Anonymous, &private, &facts, "other"));
    assert!(
        String::from_utf8(unknown.body)
            .unwrap_or_default()
            .contains(": unknown</title>")
    );
    let public = projects(RepoVisibility::Public);
    let shown =
        super::legacy_badge_response(&request(ViewerAccess::Anonymous, &public, &facts, "kiln"));
    assert!(
        String::from_utf8(shown.body)
            .unwrap_or_default()
            .contains(": passing</title>")
    );
}

#[test]
fn repository_visibility_fails_closed_for_orphan_facts_and_mixed_projects() {
    use kiln_ci_core::forge_projection::RepoVisibility;
    let facts = vec![fact("OnixResearch/kiln", 1, true, true, "pass")];
    let public = projects(RepoVisibility::Public);
    assert_eq!(
        super::repository_visibility(&public, &facts, "onixresearch", "KILN"),
        Some(RepoVisibility::Public)
    );
    assert_eq!(
        super::repository_visibility(&public, &facts, "OnixResearch", "x"),
        None
    );
    let mut mixed = public.clone();
    mixed.push(super::ProjectVisibility {
        project_id: "kiln-private".to_owned(),
        repository: "/other/OnixResearch/kiln".to_owned(),
        visibility: RepoVisibility::Private,
    });
    assert_eq!(
        super::repository_visibility(&mixed, &facts, "OnixResearch", "kiln"),
        Some(RepoVisibility::Private)
    );
    let mut orphan = fact("OnixResearch/kiln", 2, true, true, "pass");
    orphan.project = "undeclared".to_owned();
    assert_eq!(
        super::repository_visibility(&public, &[orphan], "OnixResearch", "kiln"),
        Some(RepoVisibility::Private)
    );
    let operator = crate::access::Principal {
        id: "operator".into(),
        label: "Operator".into(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let worker = crate::access::Principal {
        role: crate::engine::Role::Worker,
        ..operator.clone()
    };
    assert_eq!(
        super::viewer_access(Some(&operator), true),
        kiln_ci_core::forge_projection::ViewerAccess::Authorized
    );
    assert_eq!(
        super::viewer_access(Some(&worker), true),
        kiln_ci_core::forge_projection::ViewerAccess::Anonymous
    );
    assert_eq!(
        super::viewer_access(None, true),
        kiln_ci_core::forge_projection::ViewerAccess::InvalidCredentials
    );
    assert_eq!(
        super::viewer_access(None, false),
        kiln_ci_core::forge_projection::ViewerAccess::Anonymous
    );
}
