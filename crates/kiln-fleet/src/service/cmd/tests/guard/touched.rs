//! Tests for `kiln-fleet touched` debouncing, `GET /v1/claims` fallback, and flag parsing.

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn debounces_and_falls_back_to_claims_list() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cache_path = dir.path().join("guard-cache/sess-touch.json");
    let claim_id = "e".repeat(64);
    let mut requests = Vec::new();

    let ctx = super::super::super::guard::touched::Context {
        session: Some("sess-touch".to_owned()),
        claim: None,
        fence: None,
        repo: Some("onixresearch/kiln".to_owned()),
        files: vec!["crates/kiln-fleet/src/service/cmd/mod.rs".to_owned()],
        pinned: vec!["crates/kiln-cli".to_owned()],
        debounce_secs: 15,
        cache_path: Some(cache_path),
        now_ms: 10_000_000,
    };

    let first = super::super::super::guard::touched::evaluate(&ctx, &mut |method, path, body| {
        requests.push((method.to_owned(), path.to_owned(), body.cloned()));
        if method == "GET" {
            Ok((
                200,
                serde_json::json!({
                    "claims": [{
                        "identity": claim_id,
                        "fence": 14,
                        "scope": "onixresearch/kiln crates/kiln-fleet",
                        "holder": { "session": "sess-touch", "tool": "omp" },
                    }]
                }),
            ))
        } else {
            Ok((
                200,
                serde_json::json!({
                    "outcome": "touched",
                    "claim": { "identity": claim_id, "fence": 14 }
                }),
            ))
        }
    });
    assert!(matches!(
        first,
        super::super::super::guard::touched::Outcome::Reported(_)
    ));
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests.get(1).map(|(m, p, _)| (m.as_str(), p.as_str())),
        Some(("POST", format!("/v1/claims/{claim_id}/touched").as_str()))
    );

    let debounced_ctx = super::super::super::guard::touched::Context {
        now_ms: 10_005_000,
        ..ctx.clone()
    };
    let second = super::super::super::guard::touched::evaluate(&debounced_ctx, &mut |_, _, _| {
        Err("should be debounced".to_owned())
    });
    assert_eq!(
        second,
        super::super::super::guard::touched::Outcome::Debounced
    );

    let later_ctx = super::super::super::guard::touched::Context {
        claim: Some(claim_id),
        fence: Some(14),
        now_ms: 10_016_000,
        ..ctx
    };
    let third =
        super::super::super::guard::touched::evaluate(&later_ctx, &mut |method, path, body| {
            requests.push((method.to_owned(), path.to_owned(), body.cloned()));
            Ok((200, serde_json::json!({ "outcome": "touched" })))
        });
    assert!(matches!(
        third,
        super::super::super::guard::touched::Outcome::Reported(_)
    ));
    assert_eq!(requests.len(), 3);
    Ok(())
}

#[test]
fn parses_cli_flags_and_rejects_invalid() -> TestResult {
    let parsed = super::super::super::guard::touched::parse_options(&super::super::args(&[
        "--session",
        "s1",
        "--files",
        "a.rs,b.rs",
        "--pin",
        "crates/kiln-cli",
        "--debounce-secs",
        "30",
    ]))
    .map_err(|err| err.0)?;
    assert_eq!(parsed.files, vec!["a.rs", "b.rs"]);
    assert_eq!(parsed.pinned, vec!["crates/kiln-cli"]);
    assert_eq!(parsed.debounce_secs, 30);
    assert!(
        super::super::super::guard::touched::parse_options(&super::super::args(&[
            "--claim", "bad"
        ]))
        .is_err()
    );
    Ok(())
}
