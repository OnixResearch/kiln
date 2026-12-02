fn parse_ip(text: &str) -> crate::support::harness::TestResult<std::net::IpAddr> {
    Ok(text.parse()?)
}

fn assert_census_negatives(
    service: &kiln_fleet::api::Service,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    assert_eq!(
        service
            .handle(
                parse_ip("100.100.1.2")?,
                &crate::support::harness::request("GET", "/v1/repositories", None),
            )
            .status,
        403
    );
    assert_eq!(
        service
            .route(
                coord,
                &crate::support::harness::request("POST", "/v1/repositories", None),
                5_000,
            )
            .status,
        405
    );
    assert_eq!(
        service
            .route(
                coord,
                &crate::support::harness::request(
                    "GET",
                    "/v1/repositories?machine=britton-desktop",
                    None,
                ),
                5_000,
            )
            .status,
        400
    );
    assert_eq!(
        service
            .route(
                coord,
                &crate::support::harness::request("GET", "/v1/repositories?", None),
                5_000,
            )
            .status,
        400
    );
    Ok(())
}

fn assert_census_hosts(body: &serde_json::Value) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    let hosts = body
        .get("hosts")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing hosts array")?;
    let host_row = |name: &str| -> Option<&serde_json::Value> {
        hosts
            .iter()
            .find(|entry| entry.get("machine") == Some(&serde_json::json!(name)))
    };
    let coord_host = host_row(coord).ok_or("missing coordinator host")?;
    assert_eq!(
        coord_host.get("health"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(coord_host.get("copy_count"), Some(&serde_json::json!(3)));

    let aspen3_host = host_row(peer).ok_or("missing aspen3 host")?;
    assert_eq!(
        aspen3_host.get("health"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        aspen3_host
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty()),
        "aspen3 error diagnostic must be non-empty"
    );
    assert_eq!(aspen3_host.get("copy_count"), Some(&serde_json::json!(1)));

    let aspen1_host = host_row("aspen1").ok_or("missing aspen1 host")?;
    assert_eq!(
        aspen1_host.get("health"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        aspen1_host
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty())
    );
    Ok(())
}

fn assert_local_copies(
    copies: &[serde_json::Value],
    git_repo: &std::path::Path,
    jj_repo: &std::path::Path,
    expected_git_head: &str,
) -> crate::support::harness::TestResult {
    let coord = crate::support::harness::COORDINATOR;
    assert!(
        !copies.iter().any(|c| {
            c.get("path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|p| p.contains("too-deep") || p.contains(".hidden-repo"))
        }),
        "depth-3 and hidden repos must not be scanned: {copies:?}"
    );

    let git_path = git_repo.to_string_lossy();
    let git_copy = copies
        .iter()
        .find(|c| c.get("path").and_then(serde_json::Value::as_str) == Some(git_path.as_ref()))
        .ok_or("missing git copy")?;
    assert_eq!(git_copy.get("machine"), Some(&serde_json::json!(coord)));
    assert_eq!(git_copy.get("vcs"), Some(&serde_json::json!("git")));
    assert_eq!(
        git_copy.get("head_commit"),
        Some(&serde_json::json!(expected_git_head))
    );
    assert_eq!(
        git_copy.get("branch_or_bookmark"),
        Some(&serde_json::json!("main"))
    );
    assert_eq!(git_copy.get("dirty"), Some(&serde_json::json!(true)));
    assert_eq!(git_copy.get("cairn_count"), Some(&serde_json::json!(2)));
    assert_eq!(
        git_copy.get("health"),
        Some(&serde_json::json!("available"))
    );
    assert_eq!(
        git_copy.get("remotes"),
        Some(&serde_json::json!([
            "https://github.com/OnixResearch/kiln.git"
        ]))
    );
    assert!(!git_repo.join(".git").join("index.lock").exists());

    let jj_path = jj_repo.to_string_lossy();
    let jj_copy = copies
        .iter()
        .find(|c| c.get("path").and_then(serde_json::Value::as_str) == Some(jj_path.as_ref()))
        .ok_or("missing jj copy")?;
    assert_eq!(jj_copy.get("machine"), Some(&serde_json::json!(coord)));
    assert_eq!(jj_copy.get("vcs"), Some(&serde_json::json!("jj")));
    assert_eq!(jj_copy.get("cairn_count"), Some(&serde_json::json!(1)));
    assert_eq!(jj_copy.get("health"), Some(&serde_json::json!("available")));
    assert_eq!(
        jj_copy.get("remotes"),
        Some(&serde_json::json!(["rad://z2wsvXm5S2sJGvuV1k5JHiwi1PbKE"]))
    );
    assert!(
        jj_copy
            .get("head_commit")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| s.len() == 40)
    );
    Ok(())
}

fn assert_missing_and_remote_copies(
    copies: &[serde_json::Value],
    missing_repo: &std::path::Path,
) -> crate::support::harness::TestResult {
    let missing_path = missing_repo.to_string_lossy();
    let missing_copy = copies
        .iter()
        .find(|c| c.get("path").and_then(serde_json::Value::as_str) == Some(missing_path.as_ref()))
        .ok_or("missing unavailable local checkout entry")?;
    assert_eq!(
        missing_copy.get("health"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        missing_copy
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty())
    );

    let peer = crate::support::harness::PEER;
    let remote_copy = copies
        .iter()
        .find(|c| c.get("machine") == Some(&serde_json::json!(peer)))
        .ok_or("missing remote host configured copy")?;
    assert_eq!(
        remote_copy.get("path"),
        Some(&serde_json::json!("/home/brittonr/git/kiln"))
    );
    assert_eq!(
        remote_copy.get("health"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        remote_copy
            .get("dirty")
            .is_some_and(serde_json::Value::is_null)
    );
    assert!(
        remote_copy
            .get("head_commit")
            .is_some_and(serde_json::Value::is_null)
    );
    assert!(
        remote_copy
            .get("error")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| !s.is_empty())
    );
    Ok(())
}

pub(super) fn assert_census_response(
    service: &kiln_fleet::api::Service,
    git_repo: &std::path::Path,
    jj_repo: &std::path::Path,
    missing_repo: &std::path::Path,
    expected_git_head: &str,
) -> crate::support::harness::TestResult {
    assert_census_negatives(service)?;
    let response = service.handle(
        parse_ip("100.100.1.1")?,
        &crate::support::harness::request("GET", "/v1/repositories", None),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        response.body.get("schema"),
        Some(&serde_json::json!("kiln.fleet-repositories.v1"))
    );
    assert_eq!(response.body.get("bounded"), Some(&serde_json::json!(true)));
    assert_eq!(
        response.body.get("truncated"),
        Some(&serde_json::json!(false))
    );
    assert_census_hosts(&response.body)?;
    let copies = response
        .body
        .get("copies")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing copies array")?;
    assert_local_copies(copies, git_repo, jj_repo, expected_git_head)?;
    assert_missing_and_remote_copies(copies, missing_repo)
}
