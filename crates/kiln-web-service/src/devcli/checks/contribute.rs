//! Review-submit body and authorship declaration tests.

fn build_review_options(pairs: &[(&'static str, &[&str])]) -> Result<serde_json::Value, String> {
    let options: std::collections::BTreeMap<&str, Vec<String>> = pairs
        .iter()
        .map(|(key, values)| (*key, values.iter().map(|v| (*v).to_owned()).collect()))
        .collect();
    super::super::ops::intake::review_submit_body(&options)
}

// r[verify kiln.review.jj_intake.surface]
#[test]
fn review_submit_builds_change_id_and_branch_intake() {
    const A: &str = "wnloytsvxwxwxtpqyuwxutmotlmslszv";
    const B: &str = "kvpqzqvnyrywpssxpqtmuvqxuvvkpqnt";
    let single = build_review_options(&[("--request-id", &["r1"]), ("--jj-change", &[A])]);
    assert_eq!(
        single
            .ok()
            .and_then(|body| body.pointer("/action").cloned()),
        Some(
            serde_json::json!({"type":"jj_contribute","change_ids":[A],"stack":false,"wip":false})
        )
    );
    let stack = build_review_options(&[
        ("--request-id", &["r2"]),
        ("--jj-change", &[A, B]),
        ("--stack", &["true"]),
    ]);
    assert_eq!(
        stack
            .ok()
            .and_then(|body| body.pointer("/action/change_ids").cloned()),
        Some(serde_json::json!([A, B]))
    );
    let header = build_review_options(&[
        ("--request-id", &["r3"]),
        ("--source-ref", &["refs/heads/review/x"]),
        ("--change-id-header", &["true"]),
        ("--stack", &["true"]),
    ]);
    assert_eq!(
        header
            .ok()
            .and_then(|body| body.pointer("/action/source_ref").cloned()),
        Some(serde_json::json!("refs/heads/review/x"))
    );
    let branch = build_review_options(&[
        ("--request-id", &["r4"]),
        ("--source-ref", &["refs/heads/review/x"]),
        ("--title", &["T"]),
    ]);
    assert_eq!(
        branch
            .ok()
            .and_then(|body| body.pointer("/action/type").cloned()),
        Some(serde_json::json!("contribute"))
    );
}

// r[verify kiln.review.jj_intake.surface]
#[test]
fn review_submit_rejects_change_id_misuse() {
    const A: &str = "wnloytsvxwxwxtpqyuwxutmotlmslszv";
    const B: &str = "kvpqzqvnyrywpssxpqtmuvqxuvvkpqnt";
    for bad in [
        build_review_options(&[("--request-id", &["r"]), ("--jj-change", &["wnloyt"])]),
        build_review_options(&[("--request-id", &["r"]), ("--jj-change", &["@-"])]),
        build_review_options(&[("--request-id", &["r"]), ("--jj-change", &[A, B])]),
        build_review_options(&[
            ("--request-id", &["r"]),
            ("--jj-change", &[A]),
            ("--title", &["T"]),
        ]),
        build_review_options(&[
            ("--request-id", &["r"]),
            ("--jj-change", &[A]),
            ("--source-ref", &["refs/heads/review/x"]),
        ]),
        build_review_options(&[("--request-id", &["r"]), ("--change-id-header", &["true"])]),
        build_review_options(&[
            ("--request-id", &["r"]),
            ("--source-ref", &["refs/heads/review/x"]),
            ("--title", &["T"]),
            ("--stack", &["true"]),
        ]),
    ] {
        assert!(bad.is_err());
    }
}

// r[verify kiln.review.authorship.scenario.declared]
// r[verify kiln.review.authorship.scenario.invalid]
#[test]
fn review_authorship_flags_build_declarations_and_reject_misuse() {
    let parse = |kind, harness, model| super::super::review_authorship(kind, harness, model);
    assert_eq!(
        parse(None, None, None),
        Ok(kiln_review_core::change_review::Authorship::Undeclared)
    );
    assert_eq!(
        parse(Some("undeclared"), None, None),
        Ok(kiln_review_core::change_review::Authorship::Undeclared)
    );
    assert_eq!(
        parse(Some("human"), None, None),
        Ok(kiln_review_core::change_review::Authorship::Human)
    );
    assert_eq!(
        parse(Some("mixed"), None, None),
        Ok(kiln_review_core::change_review::Authorship::Mixed)
    );
    assert_eq!(
        parse(Some("agent"), Some("omp"), Some("claude")),
        Ok(kiln_review_core::change_review::Authorship::Agent {
            harness: "omp".into(),
            model: Some("claude".into()),
        })
    );
    assert_eq!(
        parse(Some("agent"), Some("omp"), None),
        Ok(kiln_review_core::change_review::Authorship::Agent {
            harness: "omp".into(),
            model: None,
        })
    );
    let oversized = "h".repeat(kiln_review_core::change_review::MAX_AUTHORSHIP_TEXT_BYTES + 1);
    for (kind, harness, model) in [
        (Some("agent"), None, None),
        (Some("agent"), None, Some("claude")),
        (Some("human"), Some("omp"), None),
        (None, None, Some("claude")),
        (Some("mixed"), Some("omp"), Some("claude")),
        (Some("robot"), None, None),
        (Some("Agent"), Some("omp"), None),
        (Some("agent"), Some(" omp"), None),
        (Some("agent"), Some("om\u{7}p"), None),
        (Some("agent"), Some(oversized.as_str()), None),
        (Some("agent"), Some("omp"), Some(oversized.as_str())),
    ] {
        assert!(parse(kind, harness, model).is_err(), "{kind:?} {harness:?}");
    }
}
