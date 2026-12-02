//! Tests for `kiln-fleet guard`, cache fast-paths, 409 exit-2 formatting,
//! and session cache removal.

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MINI_MANIFEST: &str = r#"{
  units = ["crates/*", "docs"],
  generated = ["Cargo.lock", "*.generated.toml"],
  shared_append = ["Cargo.toml", "crates/*/src/lib.rs"],
}"#;

#[test]
fn fast_paths_generated_and_shared_append_with_zero_network_calls() -> TestResult {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".cairn"))?;
    std::fs::write(dir.path().join(".cairn/claim-units.ncl"), MINI_MANIFEST)?;

    for exempt in [
        "Cargo.lock",
        "crates/a/schema.generated.toml",
        "Cargo.toml",
        "crates/kiln-fleet/src/lib.rs",
    ] {
        let mut network_calls = 0usize;
        let ctx = super::super::super::guard::hook::Context {
            repo_root: dir.path().to_path_buf(),
            rel_path: exempt.to_owned(),
            repo: "onixresearch/kiln".to_owned(),
            session: "sess-fast".to_owned(),
            tool: "claude-code".to_owned(),
            purpose: "edit".to_owned(),
            cache_path: Some(dir.path().join("cache.json")),
            now_ms: 1_000_000,
        };
        let outcome = super::super::super::guard::hook::evaluate(&ctx, &mut |_| {
            network_calls = network_calls.saturating_add(1);
            Err("should not call network".to_owned())
        });
        assert_eq!(
            outcome,
            super::super::super::guard::hook::Outcome::AllowFastPath,
            "expected exempt fast path for {exempt}"
        );
        assert_eq!(network_calls, 0);
    }
    Ok(())
}

#[test]
fn caches_claim_hits_zero_rtt_and_rechecks_after_ttl() -> TestResult {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".cairn"))?;
    std::fs::write(dir.path().join(".cairn/claim-units.ncl"), MINI_MANIFEST)?;
    let cache_path = dir.path().join("guard-cache/sess-cache.json");
    let claim_id = "d".repeat(64);
    let mut calls = Vec::new();

    let first_ctx = super::super::super::guard::hook::Context {
        repo_root: dir.path().to_path_buf(),
        rel_path: "crates/kiln-fleet/src/service/cmd/mod.rs".to_owned(),
        repo: "onixresearch/kiln".to_owned(),
        session: "sess-cache".to_owned(),
        tool: "omp".to_owned(),
        purpose: "guard edit".to_owned(),
        cache_path: Some(cache_path.clone()),
        now_ms: 1_000_000,
    };
    let first = super::super::super::guard::hook::evaluate(&first_ctx, &mut |body| {
        calls.push(body.clone());
        Ok((
            201,
            serde_json::json!({
                "outcome": "granted",
                "claim": {
                    "identity": claim_id,
                    "fence": 7,
                    "expires_ms": 5_000_000u64,
                }
            }),
        ))
    });
    assert_eq!(
        first,
        super::super::super::guard::hook::Outcome::AllowClaimed
    );
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls.first().and_then(|v| v.get("scope")),
        Some(&serde_json::json!("onixresearch/kiln crates/kiln-fleet"))
    );

    let second_ctx = super::super::super::guard::hook::Context {
        rel_path: "crates/kiln-fleet/src/service/cmd/args.rs".to_owned(),
        now_ms: 1_000_000 + 300_000,
        ..first_ctx.clone()
    };
    let second = super::super::super::guard::hook::evaluate(&second_ctx, &mut |body| {
        calls.push(body.clone());
        Err("unexpected network call on cache hit".to_owned())
    });
    assert_eq!(
        second,
        super::super::super::guard::hook::Outcome::AllowFastPath
    );
    assert_eq!(calls.len(), 1);

    let expired_ctx = super::super::super::guard::hook::Context {
        now_ms: 1_000_000 + super::super::super::guard::cache::GUARD_CACHE_TTL_MS + 1,
        ..first_ctx
    };
    let third = super::super::super::guard::hook::evaluate(&expired_ctx, &mut |body| {
        calls.push(body.clone());
        Ok((
            200,
            serde_json::json!({
                "outcome": "existing",
                "claim": { "identity": claim_id, "fence": 8, "expires_ms": 9_000_000u64 }
            }),
        ))
    });
    assert_eq!(
        third,
        super::super::super::guard::hook::Outcome::AllowClaimed
    );
    assert_eq!(calls.len(), 2);

    assert!(cache_path.exists());
    super::super::super::guard::cache::remove_at(&cache_path);
    assert!(!cache_path.exists());
    Ok(())
}

#[test]
fn conflict_409_formats_holder_touched_carve_and_suggested_units() -> TestResult {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join(".cairn"))?;
    std::fs::write(dir.path().join(".cairn/claim-units.ncl"), MINI_MANIFEST)?;

    let ctx = super::super::super::guard::hook::Context {
        repo_root: dir.path().to_path_buf(),
        rel_path: "crates/kiln-fleet/src/service/cmd/mod.rs".to_owned(),
        repo: "onixresearch/kiln".to_owned(),
        session: "sess-waiter".to_owned(),
        tool: "claude-code".to_owned(),
        purpose: "edit".to_owned(),
        cache_path: None,
        now_ms: 2_000_000,
    };
    let outcome = super::super::super::guard::hook::evaluate(&ctx, &mut |_| {
        Ok((
            409,
            serde_json::json!({
                "error": "scope overlaps existing claim",
                "conflict": {
                    "scope": "onixresearch/kiln crates/kiln-fleet",
                    "holder": {
                        "tool": "omp",
                        "machine": "britton-desktop",
                        "session": "sess-owner",
                    },
                    "touched": ["crates/kiln-fleet/src/service/endpoints/mod.rs"],
                    "carved_units": ["crates/kiln-cli"],
                    "can_carve": false,
                    "waiter_count": 1,
                },
                "suggested_units": ["crates/kiln-core", "docs"],
            }),
        ))
    });
    assert_eq!(super::super::super::guard::hook::EXIT_CONFLICT, 2);
    let super::super::super::guard::hook::Outcome::Conflict(msg) = outcome else {
        return Err("expected Conflict".into());
    };
    assert!(msg.contains("onixresearch/kiln crates/kiln-fleet"));
    assert!(msg.contains("omp on britton-desktop, session sess-owner"));
    assert!(msg.contains("crates/kiln-fleet/src/service/endpoints/mod.rs"));
    assert!(msg.contains("carved=[crates/kiln-cli]"));
    assert!(msg.contains("waiters=1"));
    assert!(msg.contains("crates/kiln-core, docs"));
    Ok(())
}

#[test]
fn parses_cli_flags_and_rejects_invalid() -> TestResult {
    let parsed = super::super::super::guard::hook::parse_options(&super::super::args(&[
        "crates/kiln-fleet/src/lib.rs",
        "--session",
        "s1",
        "--tool",
        "omp",
        "--repo",
        "onixresearch/kiln",
        "--purpose",
        "guard",
    ]))
    .map_err(|err| err.0)?;
    assert_eq!(parsed.file, "crates/kiln-fleet/src/lib.rs");
    assert_eq!(parsed.session.as_deref(), Some("s1"));
    assert!(super::super::super::guard::hook::parse_options(&super::super::args(&[])).is_err());
    assert!(
        super::super::super::guard::hook::parse_options(&super::super::args(&["a.rs", "b.rs"]))
            .is_err()
    );
    Ok(())
}
