//! End-to-end HTTP tests for commutative merge-train derivation attachment and proof recording.

const BASE_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const STALE_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn hex_digest(byte: char) -> String {
    let hex: String = std::iter::repeat_n(byte, 64).collect();
    format!("blake3:{hex}")
}

fn setup_commutative_service(
    root: &std::path::Path,
) -> crate::support::harness::TestResult<(kiln_fleet::api::Service, std::path::PathBuf)> {
    crate::support::harness::write_enrollment(root)?;
    let document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let fleet_db = cfg.implementer.database.clone();
    let mut service = kiln_fleet::api::Service::new(cfg)?;
    service.clock = || 600_000;
    Ok((service, fleet_db))
}

fn sample_derivation_json(tag: char, op_kind: &str, early_cutoff_hit: bool) -> serde_json::Value {
    serde_json::json!({
        "derivation_blake3": hex_digest(tag),
        "parent_tree_blake3": hex_digest('1'),
        "output_tree_blake3": hex_digest('2'),
        "op_kind": op_kind,
        "early_cutoff_hit": early_cutoff_hit,
    })
}

fn verify_inline_enqueue_derivation(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    // Invalid inline derivation rolls back enqueue atomically.
    let bad_enqueue = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 700,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "7000000000000000000000000000000000000000",
                "author": "alice",
                "actor": "operator@onix.dev",
                "reviewed": true,
                "last_green_ms": 599_000,
                "touched_paths": ["crates/a/src/lib.rs"],
                "derivation": {
                    "derivation_blake3": "not-a-blake3-digest",
                    "parent_tree_blake3": hex_digest('1'),
                    "output_tree_blake3": hex_digest('2'),
                    "op_kind": "rename_symbol",
                    "early_cutoff_hit": true,
                }
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(bad_enqueue.status, 400, "{}", bad_enqueue.body);
    assert_eq!(
        bad_enqueue.body.get("code"),
        Some(&serde_json::json!("merge_train_invalid_input"))
    );

    let after_bad = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/status",
            None,
            Some(ro_auth),
        ),
    );
    assert_eq!(after_bad.status, 200, "{}", after_bad.body);
    assert_eq!(after_bad.body.get("queue"), Some(&serde_json::json!([])));

    // Valid inline derivation attaches atomically during enqueue.
    let enq1 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 701,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "7010000000000000000000000000000000000000",
                "author": "alice",
                "actor": "operator@onix.dev",
                "reviewed": true,
                "last_green_ms": 599_000,
                "touched_paths": ["crates/shared/src/lib.rs"],
                "derivation": sample_derivation_json('a', "rename_symbol", true),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq1.status, 200, "{}", enq1.body);
    assert_eq!(
        enq1.body
            .pointer("/status/queue/0/entry/derivation/derivation_blake3"),
        Some(&serde_json::json!(hex_digest('a')))
    );
    assert_eq!(
        enq1.body
            .pointer("/status/queue/0/entry/derivation/early_cutoff_hit"),
        Some(&serde_json::json!(true))
    );

    // Enqueue second PR without inline derivation so we can attach via POST /v1/merge-train/derivation.
    let enq2 = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/enqueue",
            Some(serde_json::json!({
                "pr_number": 702,
                "repository": "OnixResearch/kiln",
                "target_branch": "dev",
                "head_sha": "7020000000000000000000000000000000000000",
                "author": "bob",
                "actor": "operator@onix.dev",
                "reviewed": true,
                "last_green_ms": 599_000,
                "touched_paths": ["crates/shared/src/lib.rs"],
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(enq2.status, 200, "{}", enq2.body);
}

fn verify_derivation_endpoint(
    service: &kiln_fleet::api::Service,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) {
    let valid_body = serde_json::json!({
        "pr_number": 702,
        "actor": "operator@onix.dev",
        "derivation": sample_derivation_json('b', "vein_extract", false),
    });

    let ro_denied = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(valid_body.clone()),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403, "{}", ro_denied.body);

    let wrong_method = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/derivation",
            None,
            Some(admin_auth),
        ),
    );
    assert_eq!(wrong_method.status, 405, "{}", wrong_method.body);

    let anon = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(serde_json::json!({
                "pr_number": 702,
                "actor": "anonymous",
                "derivation": sample_derivation_json('b', "vein_extract", false),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(anon.status, 400, "{}", anon.body);
    assert_eq!(
        anon.body.get("code"),
        Some(&serde_json::json!("merge_train_empty_actor"))
    );

    let unknown_field = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(serde_json::json!({
                "pr_number": 702,
                "actor": "operator@onix.dev",
                "unexpected": true,
                "derivation": sample_derivation_json('b', "vein_extract", false),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(unknown_field.status, 400, "{}", unknown_field.body);

    let bad_digest = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(serde_json::json!({
                "pr_number": 702,
                "actor": "operator@onix.dev",
                "derivation": {
                    "derivation_blake3": "UPPERCASE_INVALID",
                    "parent_tree_blake3": hex_digest('1'),
                    "output_tree_blake3": hex_digest('2'),
                    "op_kind": "vein_extract",
                },
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(bad_digest.status, 400, "{}", bad_digest.body);
    assert_eq!(
        bad_digest.body.get("code"),
        Some(&serde_json::json!("merge_train_invalid_input"))
    );

    let missing_pr = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(serde_json::json!({
                "pr_number": 999,
                "actor": "operator@onix.dev",
                "derivation": sample_derivation_json('b', "vein_extract", false),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(missing_pr.status, 404, "{}", missing_pr.body);

    let attached = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/derivation",
            Some(valid_body),
            Some(admin_auth),
        ),
    );
    assert_eq!(attached.status, 200, "{}", attached.body);
    assert_eq!(
        attached
            .body
            .pointer("/status/queue/1/entry/derivation/derivation_blake3"),
        Some(&serde_json::json!(hex_digest('b')))
    );
    assert_eq!(
        attached
            .body
            .pointer("/status/queue/1/entry/derivation/op_kind"),
        Some(&serde_json::json!("vein_extract"))
    );
}

fn verify_proof_endpoint_and_flush(
    service: &kiln_fleet::api::Service,
    fleet_db: &std::path::Path,
    remote_ip: std::net::IpAddr,
    admin_auth: &str,
    ro_auth: &str,
) -> crate::support::harness::TestResult {
    let valid_proof = serde_json::json!({
        "actor": "verifier@onix.dev",
        "pr_a": 701,
        "pr_b": 702,
        "base_sha": BASE_SHA,
        "base_tree_blake3": hex_digest('1'),
        "ab_tree_blake3": hex_digest('9'),
        "ba_tree_blake3": hex_digest('9'),
        "proof_blake3": hex_digest('f'),
        "disjoint_paths": false,
    });

    // Rejects before target_base_sha is known.
    let no_base = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(valid_proof.clone()),
            Some(admin_auth),
        ),
    );
    assert_eq!(no_base.status, 400, "{}", no_base.body);

    let mt_store = kiln_fleet::merge_train::MergeTrainStore::open(fleet_db)?;
    let policy = kiln_review_core::merge_train::MergeTrainPolicy {
        grouping_mode: kiln_review_core::merge_train::BatchGroupingMode::CommutativeParallel,
        ..kiln_review_core::merge_train::MergeTrainPolicy::default()
    };
    mt_store
        .update_policy(policy, 600_050)
        .map_err(|error| error.to_string())?;
    mt_store
        .apply(
            kiln_review_core::merge_train::MergeTrainCommand::TargetMoved {
                target_branch: "dev".to_owned(),
                new_base_sha: BASE_SHA.to_owned(),
                observed_at_ms: 600_100,
            },
            600_100,
        )
        .map_err(|error| error.to_string())?;

    let ro_denied = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(valid_proof.clone()),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_denied.status, 403, "{}", ro_denied.body);

    let wrong_method = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "GET",
            "/v1/merge-train/proof",
            None,
            Some(admin_auth),
        ),
    );
    assert_eq!(wrong_method.status, 405, "{}", wrong_method.body);

    let anon = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(serde_json::json!({
                "actor": "anonymous",
                "pr_a": 701,
                "pr_b": 702,
                "base_sha": BASE_SHA,
                "base_tree_blake3": hex_digest('1'),
                "ab_tree_blake3": hex_digest('9'),
                "ba_tree_blake3": hex_digest('9'),
                "proof_blake3": hex_digest('f'),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(anon.status, 400, "{}", anon.body);
    assert_eq!(
        anon.body.get("code"),
        Some(&serde_json::json!("merge_train_empty_actor"))
    );

    let unknown_field = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(serde_json::json!({
                "actor": "verifier@onix.dev",
                "pr_a": 701,
                "pr_b": 702,
                "base_sha": BASE_SHA,
                "base_tree_blake3": hex_digest('1'),
                "ab_tree_blake3": hex_digest('9'),
                "ba_tree_blake3": hex_digest('9'),
                "proof_blake3": hex_digest('f'),
                "extra": 1,
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(unknown_field.status, 400, "{}", unknown_field.body);

    let bad_digest = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(serde_json::json!({
                "actor": "verifier@onix.dev",
                "pr_a": 701,
                "pr_b": 702,
                "base_sha": BASE_SHA,
                "base_tree_blake3": "bad",
                "ab_tree_blake3": hex_digest('9'),
                "ba_tree_blake3": hex_digest('9'),
                "proof_blake3": hex_digest('f'),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(bad_digest.status, 400, "{}", bad_digest.body);
    assert_eq!(
        bad_digest.body.get("code"),
        Some(&serde_json::json!("merge_train_invalid_input"))
    );

    let stale_base = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(serde_json::json!({
                "actor": "verifier@onix.dev",
                "pr_a": 701,
                "pr_b": 702,
                "base_sha": STALE_SHA,
                "base_tree_blake3": hex_digest('1'),
                "ab_tree_blake3": hex_digest('9'),
                "ba_tree_blake3": hex_digest('9'),
                "proof_blake3": hex_digest('f'),
            })),
            Some(admin_auth),
        ),
    );
    assert_eq!(stale_base.status, 409, "{}", stale_base.body);
    assert_eq!(
        stale_base.body.get("code"),
        Some(&serde_json::json!("merge_train_stale_batch_base"))
    );

    let recorded = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/proof",
            Some(valid_proof),
            Some(admin_auth),
        ),
    );
    assert_eq!(recorded.status, 200, "{}", recorded.body);
    assert_eq!(
        recorded.body.get("actor"),
        Some(&serde_json::json!("verifier@onix.dev"))
    );

    // Flushing the proven-commutative overlapping pair produces a verified commutative batch!
    let flushed = service.handle(
        remote_ip,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/merge-train/flush",
            Some(serde_json::json!({ "actor": "operator@onix.dev" })),
            Some(admin_auth),
        ),
    );
    assert_eq!(flushed.status, 200, "{}", flushed.body);
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/commutative_batch_verified"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/0/pr_number"),
        Some(&serde_json::json!(701))
    );
    assert_eq!(
        flushed
            .body
            .pointer("/outcome/planned_batch/entries/1/pr_number"),
        Some(&serde_json::json!(702))
    );
    Ok(())
}

#[test]
fn merge_train_commutative_derivation_and_proof_http_lifecycle()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let (service, fleet_db) = setup_commutative_service(directory.path())?;
    let remote_ip: std::net::IpAddr = "203.0.113.88".parse()?;
    let admin_auth =
        crate::support::bearer::mint_token(&service, "herdr-zulip", "herdr-zulip", "admin")?;
    let ro_auth =
        crate::support::bearer::mint_token(&service, "observer", "observer", "read_only")?;

    verify_inline_enqueue_derivation(&service, remote_ip, &admin_auth, &ro_auth);
    verify_derivation_endpoint(&service, remote_ip, &admin_auth, &ro_auth);
    verify_proof_endpoint_and_flush(&service, &fleet_db, remote_ip, &admin_auth, &ro_auth)
}
