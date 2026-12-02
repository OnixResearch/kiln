//! Unit tests for bounded numeric, slug, change-id, and pane-handle newtypes.

#[test]
fn work_priority_validates_bounds_and_deserialization() {
    assert_eq!(
        crate::surface::frames::WorkPriority::new(1).map(crate::surface::frames::WorkPriority::get),
        Ok(1)
    );
    assert_eq!(
        crate::surface::frames::WorkPriority::new(255)
            .map(crate::surface::frames::WorkPriority::get),
        Ok(255)
    );
    assert!(crate::surface::frames::WorkPriority::new(0).is_err());
    assert!(crate::surface::frames::WorkPriority::from_u16(0).is_err());
    assert!(crate::surface::frames::WorkPriority::from_u16(256).is_err());
    assert_eq!(
        crate::surface::frames::WorkPriority::parse("42")
            .map(crate::surface::frames::WorkPriority::get),
        Ok(42)
    );
    assert!(crate::surface::frames::WorkPriority::parse("0").is_err());
    assert!(crate::surface::frames::WorkPriority::parse("256").is_err());
    assert!(crate::surface::frames::WorkPriority::parse("abc").is_err());

    let parsed: Result<crate::surface::frames::WorkPriority, _> = serde_json::from_str("90");
    assert_eq!(
        parsed.map(crate::surface::frames::WorkPriority::get).ok(),
        Some(90)
    );
    assert!(serde_json::from_str::<crate::surface::frames::WorkPriority>("0").is_err());
    assert!(serde_json::from_str::<crate::surface::frames::WorkPriority>("256").is_err());
    assert!(serde_json::from_str::<crate::surface::frames::WorkPriority>("-1").is_err());
}

#[test]
fn attempt_budget_validates_bounds_and_deserialization() {
    assert_eq!(
        crate::surface::frames::AttemptBudget::new(1)
            .map(crate::surface::frames::AttemptBudget::get),
        Ok(1)
    );
    assert_eq!(
        crate::surface::frames::AttemptBudget::new(10)
            .map(crate::surface::frames::AttemptBudget::get),
        Ok(10)
    );
    assert!(crate::surface::frames::AttemptBudget::new(0).is_err());
    assert!(crate::surface::frames::AttemptBudget::new(11).is_err());
    assert_eq!(
        crate::surface::frames::AttemptBudget::parse("3")
            .map(crate::surface::frames::AttemptBudget::get),
        Ok(3)
    );
    assert!(crate::surface::frames::AttemptBudget::parse("0").is_err());
    assert!(crate::surface::frames::AttemptBudget::parse("11").is_err());

    let parsed: Result<crate::surface::frames::AttemptBudget, _> = serde_json::from_str("5");
    assert_eq!(
        parsed.map(crate::surface::frames::AttemptBudget::get).ok(),
        Some(5)
    );
    assert!(serde_json::from_str::<crate::surface::frames::AttemptBudget>("0").is_err());
    assert!(serde_json::from_str::<crate::surface::frames::AttemptBudget>("11").is_err());
    assert!(serde_json::from_str::<crate::surface::frames::AttemptBudget>("-2").is_err());
}

#[test]
fn repo_slug_canonicalizes_and_rejects_malformed() {
    let slug = crate::surface::frames::RepoSlug::parse("OnixResearch/Kiln");
    assert_eq!(
        slug.as_ref().map(crate::surface::frames::RepoSlug::as_str),
        Ok("onixresearch/kiln")
    );
    assert_eq!(
        crate::surface::frames::RepoSlug::parse("onix/my.repo_1-a")
            .as_ref()
            .map(crate::surface::frames::RepoSlug::as_str),
        Ok("onix/my.repo_1-a")
    );

    let oversized = alloc::format!(
        "owner/{}",
        "a".repeat(crate::surface::frames::RepoSlug::MAX_BYTES)
    );
    for bad in [
        "",
        "no-slash",
        "a/b/c",
        "../escape",
        "owner/..repo",
        ".hidden/repo",
        "owner/.hidden",
        "owner/repo.",
        "owner/re po",
        "owner/re\npo",
        "owner\\repo",
        "owner/\0repo",
        oversized.as_str(),
    ] {
        assert!(
            crate::surface::frames::RepoSlug::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
        let json = super::to_json(&bad);
        assert!(
            serde_json::from_str::<crate::surface::frames::RepoSlug>(&json).is_err(),
            "expected serde reject for `{bad:?}`"
        );
    }
}

#[test]
fn cairn_change_id_rejects_traversal_uppercase_and_control() {
    assert_eq!(
        crate::surface::frames::CairnChangeId::parse("add-router-2")
            .as_ref()
            .map(crate::surface::frames::CairnChangeId::as_str),
        Ok("add-router-2")
    );
    let max_valid = "a".repeat(crate::surface::frames::CairnChangeId::MAX_BYTES);
    assert!(crate::surface::frames::CairnChangeId::parse(&max_valid).is_ok());
    let too_long = "a".repeat(crate::surface::frames::CairnChangeId::MAX_BYTES + 1);
    for bad in [
        "",
        "-leading-dash",
        "BadUpper",
        "a/b",
        "a\\b",
        "..",
        "a..b",
        "a_b",
        "a b",
        "a\nb",
        "a\0b",
        too_long.as_str(),
    ] {
        assert!(
            crate::surface::frames::CairnChangeId::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
    }
}

#[test]
fn pane_handle_accepts_legacy_and_hc_and_rejects_unsafe() {
    assert_eq!(
        crate::surface::frames::PaneHandle::parse("w1:p1")
            .as_ref()
            .map(crate::surface::frames::PaneHandle::as_str),
        Ok("w1:p1")
    );
    assert_eq!(
        crate::surface::frames::PaneHandle::parse("ws_01-a:p99")
            .as_ref()
            .map(crate::surface::frames::PaneHandle::as_str),
        Ok("ws_01-a:p99")
    );
    assert_eq!(
        crate::surface::frames::PaneHandle::parse("t2p")
            .as_ref()
            .map(crate::surface::frames::PaneHandle::as_str),
        Ok("t2p")
    );
    let too_long = "t".repeat(crate::surface::frames::PaneHandle::MAX_BYTES + 1);
    for bad in [
        "",
        "-help",
        "--flag",
        "w1/p1",
        "w1\\p1",
        "w1..p1",
        "w1:p",
        ":p1",
        "w1:p1:p2",
        "t2 p",
        "t2\np",
        "t2\0p",
        too_long.as_str(),
    ] {
        assert!(
            crate::surface::frames::PaneHandle::parse(bad).is_err(),
            "expected reject for `{bad:?}`"
        );
    }
}
