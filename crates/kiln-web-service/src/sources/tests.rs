//! Unit tests for source view parsing helpers.

#[test]
fn rfc3339_conversion_rejects_non_utc_and_malformed_values() {
    assert_eq!(
        super::util::parse_rfc3339_ms("1970-01-01T00:00:00Z"),
        Some(0)
    );
    assert_eq!(
        super::util::parse_rfc3339_ms("2025-12-31T19:10:02.401924062Z"),
        Some(1_767_208_202_000)
    );
    for invalid in [
        "2025-12-31T19:10:02+01:00",
        "2025-12-31 19:10:02Z",
        "2025-13-31T19:10:02Z",
        "2025-12-31T19:10:02",
        "",
    ] {
        assert!(
            super::util::parse_rfc3339_ms(invalid).is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn path_components_reject_traversal_and_absolute_forms() {
    assert_eq!(super::util::components(""), Ok(Vec::new()));
    assert_eq!(super::util::components("a/b"), Ok(vec!["a", "b"]));
    for invalid in ["/etc/passwd", "../x", "a//b", "a/./b", "a\\b"] {
        assert!(super::util::components(invalid).is_err(), "{invalid}");
    }
}
