fn create_cas_change(service: &kiln_fleet::api::Service, loopback: std::net::IpAddr) -> String {
    let created = service.handle(
        loopback,
        &crate::support::harness::request(
            "POST",
            "/v1/cairn/create",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "request": "Initial proposal"
            })),
        ),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    let detail = service.handle(
        loopback,
        &crate::support::harness::request(
            "GET",
            "/v1/cairn/detail?repository=onix/kiln&change=cas-change",
            None,
        ),
    );
    assert_eq!(detail.status, 200, "{}", detail.body);
    let initial_hash = crate::support::harness::text(&detail.body, "/proposal_blake3").to_owned();
    assert_eq!(initial_hash.len(), 64);
    initial_hash
}

fn check_cairn_cas(service: &kiln_fleet::api::Service, loopback: std::net::IpAddr) {
    // 5. Cairn artifact CAS 409 using BLAKE3 digest.
    let initial_hash = create_cas_change(service, loopback);
    let bad_cas = service.handle(
        loopback,
        &crate::support::harness::request(
            "POST",
            "/v1/cairn/artifact",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "artifact": "proposal",
                "content": "# Conflicting write\n",
                "expected_blake3": "0".repeat(64)
            })),
        ),
    );
    assert_eq!(bad_cas.status, 409, "{}", bad_cas.body);
    assert_eq!(
        bad_cas.body.get("code"),
        Some(&serde_json::json!("cairn_cas_conflict"))
    );
    assert_eq!(
        bad_cas.body.get("current_blake3"),
        Some(&serde_json::json!(initial_hash))
    );

    let good_cas = service.handle(
        loopback,
        &crate::support::harness::request(
            "POST",
            "/v1/cairn/artifact",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "cas-change",
                "artifact": "proposal",
                "content": "# Updated proposal\n",
                "expected_blake3": initial_hash
            })),
        ),
    );
    assert_eq!(good_cas.status, 200, "{}", good_cas.body);
    let updated_hash = crate::support::harness::text(&good_cas.body, "/content_blake3").to_owned();
    assert_eq!(
        updated_hash,
        blake3::hash(b"# Updated proposal\n").to_hex().to_string()
    );
}

fn check_fairness(
    service: &kiln_fleet::api::Service,
    loopback: std::net::IpAddr,
) -> crate::support::harness::TestResult {
    // 6. GET /v1/fairness reports queued work for both tenants.
    let fairness = service.handle(
        loopback,
        &crate::support::harness::request("GET", "/v1/fairness", None),
    );
    assert_eq!(fairness.status, 200, "{}", fairness.body);
    let tenants = fairness
        .body
        .get("tenants")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing tenants")?;
    for tenant in ["team-alpha", "team-beta"] {
        assert!(tenants.iter().any(|item| {
            item.get("tenant") == Some(&serde_json::json!(tenant))
                && item.get("queued_work") == Some(&serde_json::json!(1))
        }));
    }
    Ok(())
}

#[test]
fn multi_user_cas_409_fairness_scoped_work_filters_and_etag_304()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    crate::support::harness::write_enrollment(directory.path())?;
    let checkout = directory.path().join("kiln-repo");
    std::fs::create_dir_all(checkout.join(".cairn"))?;
    let mut document = crate::support::harness::config(
        directory.path(),
        crate::support::harness::fake_tailscale()?,
    );
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "cairn_roots".to_owned(),
            serde_json::json!({ "onix/kiln": checkout }),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new_with_wal(cfg, true)?;
    service.clock = || 300_000;

    let loopback: std::net::IpAddr = "127.0.0.1".parse()?;
    let remote_ip: std::net::IpAddr = "203.0.113.88".parse()?;
    let (alice_auth, _) = crate::support::bearer::mint_scoped_token(
        &service,
        "alice",
        "alice@onix.dev",
        "repo_writer",
        &["*"],
    )?;
    let (bob_auth, _) = crate::support::bearer::mint_scoped_token(
        &service,
        "bob",
        "bob@onix.dev",
        "repo_writer",
        &["*"],
    )?;

    let w1_id = super::casefsteps::admit_two_items(&service, remote_ip, &alice_auth, &bob_auth);
    super::casefsteps::check_work_filters_and_etags(&service, loopback, remote_ip, &alice_auth)?;
    super::casefsteps::check_rv_cas(&service, loopback, remote_ip, &alice_auth, &w1_id)?;
    check_cairn_cas(&service, loopback);
    check_fairness(&service, loopback)
}
