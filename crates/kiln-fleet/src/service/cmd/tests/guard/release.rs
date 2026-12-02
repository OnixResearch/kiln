//! Tests for `kiln-fleet release` (single-claim and `--session` modes) and CLI `USAGE`.

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn parses_single_and_session_modes_and_usage_docs() -> TestResult {
    let claim_id = "c".repeat(64);
    let single = super::super::super::guard::parse_release(&super::super::args(&[
        "--claim", &claim_id, "--fence", "9", "--note", "done",
    ]))
    .map_err(|err| err.0)?;
    assert_eq!(
        super::super::super::guard::release_to_request(&single),
        super::super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: format!("/v1/claims/{claim_id}/release"),
            body: Some(serde_json::json!({ "fence": 9, "note": "done" })),
        }
    );

    let by_session = super::super::super::guard::parse_release(&super::super::args(&[
        "--session",
        "sess-stop-1",
        "--tool",
        "claude-code",
        "--note",
        "session stop",
    ]))
    .map_err(|err| err.0)?;
    assert_eq!(
        super::super::super::guard::release_to_request(&by_session),
        super::super::super::args::ParsedRequest {
            server: None,
            method: "POST",
            path: "/v1/claims/release-session".to_owned(),
            body: Some(serde_json::json!({
                "session": "sess-stop-1",
                "tool": "claude-code",
                "note": "session stop",
            })),
        }
    );

    for bad in [
        &["--session", "s1", "--claim", &claim_id][..],
        &["--session", "s1", "--fence", "4"],
        &["--claim", &claim_id, "--fence", "4", "--tool", "omp"],
        &["--session", "   "],
    ] {
        assert!(
            super::super::super::guard::parse_release(&super::super::args(bad)).is_err(),
            "expected error for {bad:?}"
        );
    }

    for token in [
        "guard FILE",
        "touched",
        "release --session",
        "--from-diff",
        "--from-cairn",
        "--wait-secs",
    ] {
        assert!(
            super::super::super::USAGE.contains(token),
            "USAGE missing {token}"
        );
    }
    Ok(())
}
