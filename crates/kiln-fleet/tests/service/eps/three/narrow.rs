fn make_manifest_checkout(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<std::path::PathBuf> {
    let checkout = root.join("kiln-repo");
    std::fs::create_dir_all(checkout.join(".cairn"))?;
    std::fs::create_dir_all(checkout.join("crates/kiln-fleet/src"))?;
    std::fs::create_dir_all(checkout.join("crates/kiln-core/src"))?;
    std::fs::create_dir_all(checkout.join("docs"))?;
    std::fs::write(
        checkout.join(".cairn/claim-units.ncl"),
        r#"{
  schema_version = 1,
  units = ["crates/*", "docs"],
  generated = ["Cargo.lock", "*.generated.json"],
  shared_append = ["Cargo.toml"],
}
"#,
    )?;
    Ok(checkout)
}

fn enroll_checkout(
    fixture: &crate::support::harness::Fixture,
    checkout: &std::path::Path,
) -> crate::support::harness::TestResult {
    let resp = fixture.call(
        crate::support::harness::COORDINATOR,
        "POST",
        "/v1/projects/enroll",
        Some(serde_json::json!({
            "repository": "onixresearch/kiln",
            "checkout": checkout.display().to_string(),
            "mode": "observed",
        })),
    );
    assert_eq!(resp.status, 201, "{}", resp.body);
    Ok(())
}

#[test]
fn multi_scope_atomic_acquire_and_same_session_widen() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let now = 7_000_000_u64;
    let first = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scopes": [
                    "onixresearch/kiln crates/kiln-fleet",
                    "onixresearch/kiln crates/kiln-core"
                ],
                "tool": "omp",
                "session": "sess-multi",
                "purpose": "multi-unit feature",
                "pinned": ["crates/kiln-fleet"]
            })),
        ),
        now,
    );
    assert_eq!(first.status, 201, "{}", first.body);
    assert_eq!(
        crate::support::harness::text(&first.body, "/outcome"),
        "granted"
    );
    let fence = first
        .body
        .pointer("/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing fence")?;
    let extras = first
        .body
        .pointer("/claim/extra_scopes")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing extra_scopes")?;
    assert_eq!(extras.len(), 1, "{}", first.body);

    let widened = fixture.service.route(
        crate::support::harness::PEER,
        &crate::support::harness::request(
            "POST",
            "/v1/claims",
            Some(serde_json::json!({
                "scope": "onixresearch/kiln docs",
                "tool": "omp",
                "session": "sess-multi",
                "purpose": "also update docs"
            })),
        ),
        now + 1_000,
    );
    assert_eq!(widened.status, 200, "{}", widened.body);
    assert_eq!(
        crate::support::harness::text(&widened.body, "/outcome"),
        "widened"
    );
    assert_eq!(
        widened
            .body
            .pointer("/claim/fence")
            .and_then(serde_json::Value::as_u64),
        Some(fence)
    );
    let extras_after = widened
        .body
        .pointer("/claim/extra_scopes")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing widened extra_scopes")?;
    assert_eq!(extras_after.len(), 2, "{}", widened.body);
    Ok(())
}

#[test]
fn claim_units_files_snapping_and_whole_repo_teaching_refusal()
-> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let checkout = make_manifest_checkout(fixture.directory.path())?;
    enroll_checkout(&fixture, &checkout)?;

    let units_resp = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/claims/units?repo=onixresearch/kiln",
        None,
    );
    assert_eq!(units_resp.status, 200, "{}", units_resp.body);
    assert_eq!(
        crate::support::harness::text(&units_resp.body, "/source"),
        "manifest"
    );
    let units = units_resp
        .body
        .pointer("/units")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing units")?;
    assert!(units.contains(&serde_json::json!("crates/kiln-fleet")));
    assert!(units.contains(&serde_json::json!("crates/kiln-core")));
    assert!(units.contains(&serde_json::json!("docs")));

    let alias_resp = fixture.call(
        crate::support::harness::COORDINATOR,
        "GET",
        "/v1/claims/units?repository=onixresearch/kiln",
        None,
    );
    assert_eq!(alias_resp.status, 200, "{}", alias_resp.body);

    let shared_only = fixture.call(
        crate::support::harness::PEER,
        "POST",
        "/v1/claims",
        Some(serde_json::json!({
            "repo": "onixresearch/kiln",
            "files": ["Cargo.lock", "Cargo.toml"],
            "tool": "omp",
            "session": "sess-snap",
            "purpose": "shared files only"
        })),
    );
    assert_eq!(shared_only.status, 200, "{}", shared_only.body);
    assert_eq!(
        crate::support::harness::text(&shared_only.body, "/outcome"),
        "shared_only"
    );
    assert_eq!(
        shared_only.body.get("generated_paths"),
        Some(&serde_json::json!(["Cargo.lock"]))
    );
    assert_eq!(
        shared_only.body.get("shared_paths"),
        Some(&serde_json::json!(["Cargo.toml"]))
    );

    let snapped = fixture.call(
        crate::support::harness::PEER,
        "POST",
        "/v1/claims",
        Some(serde_json::json!({
            "repo": "onixresearch/kiln",
            "files": ["crates/kiln-fleet/src/lib.rs", "Cargo.lock"],
            "tool": "omp",
            "session": "sess-snap",
            "purpose": "edit fleet"
        })),
    );
    assert_eq!(snapped.status, 201, "{}", snapped.body);
    assert_eq!(
        snapped.body.pointer("/claim/scope/path"),
        Some(&serde_json::json!({ "path": "crates/kiln-fleet" })),
        "{}",
        snapped.body
    );
    assert_eq!(
        snapped.body.get("generated_paths"),
        Some(&serde_json::json!(["Cargo.lock"]))
    );

    let no_reason = fixture.call(
        crate::support::harness::COORDINATOR,
        "POST",
        "/v1/claims",
        Some(serde_json::json!({
            "scope": "onixresearch/kiln .",
            "tool": "codex",
            "session": "sess-whole",
            "purpose": "try whole without reason"
        })),
    );
    assert_eq!(no_reason.status, 409, "{}", no_reason.body);
    assert_eq!(
        crate::support::harness::text(&no_reason.body, "/code"),
        "fleet_claim_whole_reason"
    );
    assert!(
        no_reason
            .body
            .pointer("/suggested_units")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|arr| arr.contains(&serde_json::json!("crates/kiln-core")))
    );
    assert_eq!(
        no_reason
            .body
            .pointer("/open_neighbors")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let unforced = fixture.call(
        crate::support::harness::COORDINATOR,
        "POST",
        "/v1/claims",
        Some(serde_json::json!({
            "scope": "onixresearch/kiln .",
            "tool": "codex",
            "session": "sess-whole",
            "purpose": "try whole without force_whole",
            "reason": "tree-wide refactor"
        })),
    );
    assert_eq!(unforced.status, 409, "{}", unforced.body);
    assert_eq!(
        crate::support::harness::text(&unforced.body, "/code"),
        "fleet_claim_whole_refused"
    );

    let over_cap = fixture.call(
        crate::support::harness::COORDINATOR,
        "POST",
        "/v1/claims",
        Some(serde_json::json!({
            "scope": "onixresearch/kiln .",
            "tool": "codex",
            "session": "sess-whole",
            "purpose": "whole over 20m cap",
            "force_whole": true,
            "reason": "workspace migration",
            "lease_minutes": 25
        })),
    );
    assert_eq!(over_cap.status, 400, "{}", over_cap.body);
    assert_eq!(
        crate::support::harness::text(&over_cap.body, "/code"),
        "fleet_claim_lease"
    );
    Ok(())
}
