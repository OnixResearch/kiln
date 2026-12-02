//! Query parsing and validation tests for fleet guards.

#[test]
fn claims_query_accepts_only_foreign_and_expired() {
    assert_eq!(
        super::super::parse_claims_query(None),
        Ok(super::super::ClaimsInclude::default())
    );
    assert_eq!(
        super::super::parse_claims_query(Some("include=foreign")),
        Ok(super::super::ClaimsInclude {
            foreign: true,
            expired: false,
        })
    );
    assert_eq!(
        super::super::parse_claims_query(Some("include=expired")),
        Ok(super::super::ClaimsInclude {
            foreign: false,
            expired: true,
        })
    );
    assert_eq!(
        super::super::parse_claims_query(Some("include=foreign,expired")),
        Ok(super::super::ClaimsInclude {
            foreign: true,
            expired: true,
        })
    );
    assert_eq!(
        super::super::parse_claims_query(Some("include=expired,foreign")),
        Ok(super::super::ClaimsInclude {
            foreign: true,
            expired: true,
        })
    );
    for bad in [
        "",
        "include",
        "include=",
        "include=all",
        "include=foreign,bogus",
        "include=foreign,foreign",
        "include=foreign,",
        "other=foreign",
        "include=foreign&other=1",
    ] {
        assert!(
            super::super::parse_claims_query(Some(bad)).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn pane_lines_query_bounds_are_enforced() {
    assert_eq!(
        super::super::parse_pane_lines_query(None),
        Ok(super::super::DEFAULT_PANE_LINES)
    );
    assert_eq!(super::super::parse_pane_lines_query(Some("lines=1")), Ok(1));
    assert_eq!(
        super::super::parse_pane_lines_query(Some("lines=200")),
        Ok(200)
    );
    assert_eq!(
        super::super::parse_pane_lines_query(Some("lines=1000")),
        Ok(1000)
    );
    for bad in [
        "",
        "lines",
        "lines=",
        "lines=0",
        "lines=1001",
        "lines=-5",
        "lines=abc",
        "lines=10&extra=1",
        "foo=200",
    ] {
        assert!(
            super::super::parse_pane_lines_query(Some(bad)).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn window_capture_query_admits_only_explicit_visible_ansi() {
    let text = |lines| super::super::WindowCaptureQuery {
        lines,
        format: super::super::WindowCaptureFormat::Text,
    };
    let ansi = |lines| super::super::WindowCaptureQuery {
        lines,
        format: super::super::WindowCaptureFormat::Ansi,
    };
    assert_eq!(
        super::super::parse_window_capture_query(None),
        Ok(text(super::super::DEFAULT_PANE_LINES))
    );
    assert_eq!(
        super::super::parse_window_capture_query(Some("lines=2")),
        Ok(text(2))
    );
    assert_eq!(
        super::super::parse_window_capture_query(Some("format=text&lines=3")),
        Ok(text(3))
    );
    assert_eq!(
        super::super::parse_window_capture_query(Some("source=visible&format=ansi")),
        Ok(ansi(super::super::DEFAULT_PANE_LINES))
    );
    assert_eq!(
        super::super::parse_window_capture_query(Some("lines=40&format=ansi&source=visible")),
        Ok(ansi(40))
    );
    for bad in [
        "",
        "format=ansi",
        "source=visible",
        "format=text&source=visible",
        "format=ansi&source=recent",
        "format=html&source=visible",
        "format=ansi&format=ansi&source=visible",
        "format=ansi&source=visible&source=visible",
        "lines=1&lines=2",
        "lines=1001&format=ansi&source=visible",
        "format=ansi&source=visible&raw=1",
        "format=ansi&source=visible&",
        "format",
    ] {
        assert!(
            super::super::parse_window_capture_query(Some(bad)).is_err(),
            "{bad}"
        );
    }
}
