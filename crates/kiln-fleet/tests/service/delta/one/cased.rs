fn check_pr_author_rbac(
    service: &kiln_fleet::api::Service,
    remote: std::net::IpAddr,
    pr_auth: &str,
) {
    // 4. PrAuthor CAN write Cairn changes in onix/kiln, CANNOT admit work.
    let cairn_ok = service.handle(
        remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/cairn/create",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "bob-draft",
                "request": "Draft proposal by PR author"
            })),
            Some(pr_auth),
        ),
    );
    assert_eq!(cairn_ok.status, 201, "{}", cairn_ok.body);

    let pr_work_denied = service.handle(
        remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/work/admit",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "title": "denied",
                "requested_outcome": "pr author cannot mutate work"
            })),
            Some(pr_auth),
        ),
    );
    assert_eq!(pr_work_denied.status, 403, "{}", pr_work_denied.body);
}

fn check_readonly_and_revocation(
    service: &kiln_fleet::api::Service,
    addrs: &super::casedsteps::Addrs,
    ro_auth: &str,
    writer_auth: &str,
    writer_id: &str,
) {
    // 5. ReadOnly CAN post viewer presence heartbeats, CANNOT write Cairn.
    let ro_presence = service.handle(
        addrs.remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/presence",
            Some(serde_json::json!({
                "view": "cairn",
                "repository": "onix/kiln",
                "change_id": "bob-draft"
            })),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_presence.status, 200, "{}", ro_presence.body);
    assert_eq!(
        ro_presence.body.get("principal"),
        Some(&serde_json::json!("carol@onix.dev"))
    );

    let ro_cairn_denied = service.handle(
        addrs.remote,
        &crate::support::bearer::authed_request(
            "POST",
            "/v1/cairn/create",
            Some(serde_json::json!({
                "repository": "onix/kiln",
                "change_id": "carol-denied",
                "request": "must fail"
            })),
            Some(ro_auth),
        ),
    );
    assert_eq!(ro_cairn_denied.status, 403, "{}", ro_cairn_denied.body);

    // 6. Revoking a token immediately returns 401 Unauthorized.
    let revoked = service.handle(
        addrs.loopback,
        &crate::support::harness::request("POST", &format!("/v1/tokens/{writer_id}/revoke"), None),
    );
    assert_eq!(revoked.status, 200, "{}", revoked.body);
    let after_revoke = service.handle(
        addrs.remote,
        &crate::support::bearer::authed_request("GET", "/v1/whoami", None, Some(writer_auth)),
    );
    assert_eq!(after_revoke.status, 401, "{}", after_revoke.body);
}

fn build_rbac_service(
    root: &std::path::Path,
    loopback: std::net::IpAddr,
) -> crate::support::harness::TestResult<kiln_fleet::api::Service> {
    crate::support::harness::write_enrollment(root)?;
    let checkout_a = root.join("kiln-repo");
    let checkout_b = root.join("other-repo");
    std::fs::create_dir_all(checkout_a.join(".cairn"))?;
    std::fs::create_dir_all(checkout_b.join(".cairn"))?;

    let mut document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "cairn_roots".to_owned(),
            serde_json::json!({
                "onix/kiln": checkout_a,
                "onix/other": checkout_b,
            }),
        );
    }
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = kiln_fleet::api::Service::new_with_wal(cfg, true)?;
    service.clock = || 200_000;

    let enrolled = service.handle(
        loopback,
        &crate::support::harness::request(
            "POST",
            "/v1/projects/enroll",
            Some(serde_json::json!({
                "repository": "onix/other",
                "project": "other",
                "checkout": checkout_b,
                "mode": "dispatchable"
            })),
        ),
    );
    assert_eq!(enrolled.status, 201, "{}", enrolled.body);
    Ok(service)
}

#[test]
fn multi_user_whoami_rbac_repo_scoping_and_401_on_invalid_or_revoked_tokens()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let addrs = super::casedsteps::Addrs {
        loopback: "127.0.0.1".parse()?,
        remote: "203.0.113.55".parse()?,
    };
    let service = build_rbac_service(directory.path(), addrs.loopback)?;

    let (writer_auth, writer_id) = crate::support::bearer::mint_scoped_token(
        &service,
        "alice-rw",
        "alice@onix.dev",
        "repo_writer",
        &["onix/kiln"],
    )?;
    let (pr_auth, _) = crate::support::bearer::mint_scoped_token(
        &service,
        "bob-pr",
        "bob@onix.dev",
        "pr_author",
        &["onix/kiln"],
    )?;
    let (ro_auth, _) = crate::support::bearer::mint_scoped_token(
        &service,
        "carol-ro",
        "carol@onix.dev",
        "read_only",
        &["*"],
    )?;

    super::casedsteps::check_whoami_roles(&service, &addrs, &writer_auth, &ro_auth);
    super::casedsteps::check_writer_rbac(&service, addrs.remote, &writer_auth);
    check_pr_author_rbac(&service, addrs.remote, &pr_auth);
    check_readonly_and_revocation(&service, &addrs, &ro_auth, &writer_auth, &writer_id);
    Ok(())
}
