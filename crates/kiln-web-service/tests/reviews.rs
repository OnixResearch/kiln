type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn receipt(decision: &str) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.patchgate.review.v1",
        "request_identity": "1".repeat(64),
        "observation": {
            "contract_version": 1,
            "effect_id": "review-fixture",
            "idempotency_key": "2".repeat(64),
            "candidate_id": "candidate-fixture",
            "candidate_root": "3".repeat(64),
            "pipeline_revision": "pipeline-fixture",
            "policy_identity": "4".repeat(64),
            "provider_profile": "patchgate-fixture",
            "native_binding_identity": "5".repeat(64),
            "report_identity": "6".repeat(64),
            "isolated": true,
            "authorizes_acceptance": false,
            "reviews": [
                {"change": {"contract_version":1,"provider_namespace":"pijul","native_kind":"change","native_id":"AAA"},"decision": decision}
            ]
        },
        "native_report": "{\n  \"dry_run\": true\n}\n"
    })
}

fn profile(directory: &std::path::Path) -> kiln_web_service::reviews::Profile {
    kiln_web_service::reviews::Profile {
        schema: "kiln.web-reviews.v1".into(),
        label: "Fixture receipts".into(),
        directory: directory.to_owned(),
    }
}

fn parse_body(response: &kiln_web_service::engine::ApiResponse) -> TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

fn get(
    browser: &kiln_web_service::reviews::Browser,
    target: &str,
) -> kiln_web_service::engine::ApiResponse {
    browser.response("GET", target, &[], kiln_web_service::engine::Role::Viewer)
}

fn write_json(dir: &std::path::Path, name: &str, document: &serde_json::Value) -> TestResult {
    std::fs::write(dir.join(name), serde_json::to_vec(document)?)?;
    Ok(())
}

fn assert_first_receipt(first: &serde_json::Value) {
    assert_eq!(
        first.get("name").and_then(serde_json::Value::as_str),
        Some("review-a.json")
    );
    assert_eq!(
        first
            .get("candidate_id")
            .and_then(serde_json::Value::as_str),
        Some("candidate-fixture")
    );
    assert_eq!(
        first
            .get("decision_counts")
            .and_then(|counts| counts.get("accepted"))
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert_eq!(
        first
            .get("authorizes_acceptance")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        first
            .get("native_report_bytes")
            .and_then(serde_json::Value::as_u64),
        u64::try_from("{\n  \"dry_run\": true\n}\n".len()).ok()
    );
}

// r[verify kiln.dashboard.reviews.view.scenario.retained]
#[test]
fn retained_receipts_are_listed_with_exact_identities_and_decisions() -> TestResult {
    let root = tempfile::tempdir()?;
    write_json(root.path(), "review-a.json", &receipt("accepted"))?;
    write_json(root.path(), "review-b.json", &receipt("escalated"))?;
    std::fs::write(root.path().join("notes.txt"), b"ignored")?;
    std::fs::write(root.path().join("broken.json"), b"{\"schema\":\"other\"}")?;
    std::os::unix::fs::symlink(
        root.path().join("review-a.json"),
        root.path().join("linked.json"),
    )?;
    let browser = kiln_web_service::reviews::Browser::new(Some(profile(root.path())))?;

    let inventory = parse_body(&get(&browser, "/api/reviews"))?;
    assert_eq!(
        inventory
            .get("configured")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let receipts = inventory
        .get("receipts")
        .and_then(serde_json::Value::as_array)
        .ok_or("receipts array missing")?;
    assert_eq!(receipts.len(), 2);
    assert_first_receipt(receipts.first().ok_or("first receipt missing")?);
    let skipped = inventory
        .get("skipped")
        .and_then(serde_json::Value::as_array)
        .ok_or("skipped array missing")?;
    let names: Vec<_> = skipped
        .iter()
        .filter_map(|row| row.get("name").and_then(serde_json::Value::as_str))
        .collect();
    assert!(names.contains(&"notes.txt"));
    assert!(names.contains(&"broken.json"));
    assert!(names.contains(&"linked.json"));

    let detail = parse_body(&get(&browser, "/api/reviews/review-b.json"))?;
    assert_eq!(
        detail
            .pointer("/document/observation/reviews/0/decision")
            .and_then(serde_json::Value::as_str),
        Some("escalated")
    );
    let expected_bytes = std::fs::metadata(root.path().join("review-b.json"))?.len();
    assert_eq!(
        detail.get("bytes").and_then(serde_json::Value::as_u64),
        Some(expected_bytes)
    );
    Ok(())
}

// r[verify kiln.dashboard.reviews.view.scenario.absent]
#[test]
fn unconfigured_and_unsafe_receipt_requests_stay_explicit() -> TestResult {
    let unconfigured = kiln_web_service::reviews::Browser::new(None)?;
    let inventory = parse_body(&get(&unconfigured, "/api/reviews"))?;
    assert_eq!(
        inventory
            .get("configured")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(get(&unconfigured, "/api/reviews/x.json").status, 404);

    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("nested"))?;
    let browser = kiln_web_service::reviews::Browser::new(Some(profile(root.path())))?;
    for (target, status) in [
        ("/api/reviews/..%2Fsecret.json", 400),
        ("/api/reviews/secret.txt", 400),
        ("/api/reviews/missing.json", 404),
        ("/api/reviews?path=x", 400),
    ] {
        assert_eq!(get(&browser, target).status, status, "{target}");
    }
    assert_eq!(
        browser
            .response(
                "GET",
                "/api/reviews",
                &[],
                kiln_web_service::engine::Role::Worker
            )
            .status,
        403
    );
    assert_eq!(
        browser
            .response(
                "POST",
                "/api/reviews",
                b"{}",
                kiln_web_service::engine::Role::Operator
            )
            .status,
        405
    );
    assert_eq!(
        browser
            .response(
                "GET",
                "/api/reviews",
                b"{}",
                kiln_web_service::engine::Role::Viewer
            )
            .status,
        400
    );

    let missing_directory =
        kiln_web_service::reviews::Browser::new(Some(profile(&root.path().join("absent"))))?;
    assert_eq!(get(&missing_directory, "/api/reviews").status, 503);
    Ok(())
}

fn receipt_with(first_change: &str, native_report: &str) -> serde_json::Value {
    let mut document = receipt("accepted");
    if let Some(change) = document.pointer_mut("/observation/reviews/0/change/native_id") {
        *change = serde_json::json!(first_change);
    }
    if let Some(native) = document.get_mut("native_report") {
        *native = serde_json::json!(native_report);
    }
    document
}

fn list_facts(
    browser: &kiln_web_service::reviews::Browser,
    name: &str,
) -> TestResult<(serde_json::Value, serde_json::Value)> {
    let inventory = parse_body(&get(browser, "/api/reviews"))?;
    let row = inventory
        .get("receipts")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("name").and_then(serde_json::Value::as_str) == Some(name))
        })
        .cloned()
        .ok_or_else(|| format!("receipt {name} missing"))?;
    Ok((
        row.get("first_change_message")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        row.get("latest_decision_at_ms")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    ))
}

fn seed_find_receipts(root: &std::path::Path) -> TestResult {
    let native = serde_json::json!({
        "items": [
            {"hash": "BBB", "message": "Another change"},
            {"hash": "AAA", "message": "Clarify the\tguide\nSecond line of the message"}
        ],
        "records": [
            {"hash": "AAA", "at": "2026-10-28T12:21:25+00:00"},
            {"hash": "BBB", "at": "2026-10-28T14:00:00+02:00"},
            {"hash": "CCC", "at": "yesterday"},
            {"hash": "DDD", "at": 5}
        ]
    });
    write_json(root, "full.json", &receipt_with("AAA", &native.to_string()))?;
    let long = "x".repeat(200);
    let long_report = serde_json::json!({"items": [{"hash": "AAA", "message": long}]}).to_string();
    write_json(root, "long.json", &receipt_with("AAA", &long_report))?;
    let other_report =
        serde_json::json!({"items": [{"hash": "BBB", "message": "Not this one"}], "records": []})
            .to_string();
    write_json(root, "other.json", &receipt_with("AAA", &other_report))?;
    let blank_report =
        serde_json::json!({"items": [{"hash": "AAA", "message": "\nSecond line only"}]})
            .to_string();
    write_json(root, "blank.json", &receipt_with("AAA", &blank_report))?;
    write_json(
        root,
        "text.json",
        &receipt_with("AAA", "patchgate 0.4\nreview: accepted\n"),
    )?;
    write_json(root, "bare.json", &receipt("accepted"))?;
    Ok(())
}

// r[verify kiln.dashboard.reviews.view.scenario.find]
#[test]
fn list_facts_name_a_receipt_by_its_first_change_and_order_it_by_its_latest_decision() -> TestResult
{
    let root = tempfile::tempdir()?;
    seed_find_receipts(root.path())?;
    let browser = kiln_web_service::reviews::Browser::new(Some(profile(root.path())))?;

    assert_eq!(
        list_facts(&browser, "full.json")?,
        (
            serde_json::json!("Clarify the guide"),
            serde_json::json!(1_793_190_085_000_i64)
        )
    );
    let (message, latest) = list_facts(&browser, "long.json")?;
    let bounded = message.as_str().ok_or("bounded message missing")?;
    assert_eq!(bounded.chars().count(), 160);
    assert!(bounded.ends_with('…'));
    assert_eq!(latest, serde_json::Value::Null);
    for name in ["other.json", "blank.json", "text.json", "bare.json"] {
        assert_eq!(
            list_facts(&browser, name)?,
            (serde_json::Value::Null, serde_json::Value::Null),
            "{name}"
        );
    }
    Ok(())
}
