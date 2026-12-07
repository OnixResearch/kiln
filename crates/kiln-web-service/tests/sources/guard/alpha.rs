fn check_unscoped_fail_closed(
    browser: &kiln_web_service::sources::Browser,
) -> crate::helpers::TestResult {
    assert_eq!(
        browser.mode(),
        kiln_web_service::sources::BrowserMode::RestrictedProjection
    );
    let unscoped = browser.response(
        "GET",
        "/api/sources",
        &[],
        kiln_web_service::engine::Role::Viewer,
    );
    crate::guard::session::assert_unavailable(&unscoped, "unscoped")?;
    assert_eq!(
        browser
            .response(
                "GET",
                "/api/sources",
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
                "/api/sources",
                &[],
                kiln_web_service::engine::Role::Viewer
            )
            .status,
        405
    );
    Ok(())
}

fn check_inventory_and_hidden_oracles(
    session: &mut crate::guard::session::SignedClient<'_>,
    head_b: git2::Oid,
) -> crate::helpers::TestResult {
    assert_eq!(
        session
            .call(
                "/api/sources",
                kiln_web_service::engine::Role::Worker,
                kiln_adapter_basalt::test_support::VERIFY_AT_S,
            )
            .status,
        403
    );

    let inv = session.get("/api/sources");
    assert_eq!(inv.status, 200);
    let inv_json = crate::helpers::value(&inv)?;
    let listed = inv_json
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .ok_or("sources array")?;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed
            .first()
            .and_then(|source| source.get("id"))
            .and_then(serde_json::Value::as_str),
        Some("kiln")
    );

    let lookup_b = session.get(&format!("/api/sources/lookup?revision={head_b}"));
    assert_eq!(lookup_b.status, 200);
    assert_eq!(
        crate::helpers::value(&lookup_b)?
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    for route in [
        "/api/sources/secret/tree",
        "/api/sources/secret/file?path=src/lib.rs",
        "/api/sources/secret/log",
        "/api/sources/secret/diff",
        "/api/sources/nonexistent/tree",
        "/api/sources/nonexistent/file?path=src/lib.rs",
        "/api/sources/kiln/file?path=secret.txt",
        "/api/sources/kiln/file?path=README.md",
        "/api/sources/kiln/file?path=missing.txt",
    ] {
        let resp = session.get(route);
        crate::guard::session::assert_unavailable(&resp, route)?;
    }
    Ok(())
}

fn check_handles_expiry_and_revocation(
    session: &mut crate::guard::session::SignedClient<'_>,
    fixture: &kiln_adapter_basalt::test_support::SourceFixture,
) -> crate::helpers::TestResult {
    let tree_resp = session.get("/api/sources/kiln/tree");
    assert_eq!(tree_resp.status, 200);
    let handle_hex =
        crate::guard::session::view_handle(&crate::helpers::value(&tree_resp)?, "src/main.rs")?;
    let by_handle = session.get(&format!("/api/sources/kiln/file?handle={handle_hex}"));
    assert_eq!(by_handle.status, 200);
    assert_eq!(
        crate::helpers::value(&by_handle)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("fn main() { println!(); }\n")
    );

    let forged = kiln_review_core::projection::disclosure::OpaqueHandle::from_hex(&"11".repeat(32))
        .ok_or("forged handle")?
        .to_hex();
    let forged_resp = session.get(&format!("/api/sources/kiln/file?handle={forged}"));
    crate::guard::session::assert_unavailable(&forged_resp, "forged handle")?;

    let expired = session.call(
        "/api/sources/kiln/tree",
        kiln_web_service::engine::Role::Viewer,
        kiln_adapter_basalt::test_support::EXPIRED_AT_S,
    );
    crate::guard::session::assert_unavailable(&expired, "expired")?;

    fixture.revocations.revoke(&fixture.token);
    let revoked_file = session.get("/api/sources/kiln/file?path=src/main.rs");
    crate::guard::session::assert_unavailable(&revoked_file, "revoked file")?;
    let revoked_inv = session.get("/api/sources");
    assert_eq!(
        crate::helpers::value(&revoked_inv)?
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );
    Ok(())
}

fn init_two_repo_commits(
    root: &std::path::Path,
) -> crate::helpers::TestResult<(git2::Oid, git2::Oid)> {
    let (_repo_a, _first_a, second_a) = crate::helpers::git_fixture(&root.join("a"))?;
    let repo_b = git2::Repository::init(root.join("b").join("work"))?;
    let head_b = crate::helpers::commit(
        &repo_b,
        &[("secret.md", "hidden\n"), ("src/lib.rs", "pub fn x() {}\n")],
        "Secret commit",
        None,
    )?;
    crate::helpers::set_main_head(&repo_b, head_b)?;
    Ok((second_a, head_b))
}

fn run_two_repo_checks(
    browser: &kiln_web_service::sources::Browser,
    adm_a: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    head_b: git2::Oid,
) -> crate::helpers::TestResult {
    let fixture = crate::guard::setup::direct_fixture(
        adm_a.identity(),
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
            ),
            (
                crate::guard::setup::path_scope("src/main.rs", false)?,
                vec![kiln_review_core::projection::authority::SourceViewOperation::ReadContent],
            ),
        ],
    );
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    let mut session =
        crate::guard::session::SignedClient::from_fixture(browser, &fixture, repos, &handle_key);
    check_inventory_and_hidden_oracles(&mut session, head_b)?;
    check_handles_expiry_and_revocation(&mut session, &fixture)
}

// r[verify kiln.source.projection.disclosure.restricted]
// r[verify kiln.source.projection.disclosure.handles]
// r[verify kiln.source.projection.disclosure.unavailable]
#[test]
fn restricted_projection_sources_enforce_basalt_authority_handles_and_unavailable_oracles()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let (second_a, head_b) = init_two_repo_commits(root.path())?;
    let browser = crate::helpers::restricted_browser(vec![
        crate::helpers::policy("kiln", "git", &root.path().join("a/work")),
        crate::helpers::policy("secret", "git", &root.path().join("b/work")),
    ])?;
    check_unscoped_fail_closed(&browser)?;

    let adm_a = crate::guard::setup::enroll("kiln", &root.path().join("a/work"))?;
    let adm_b = crate::guard::setup::enroll("secret", &root.path().join("b/work"))?;
    let def = crate::guard::setup::admit_def(
        "restricted-browser",
        &["src/**", "README.md"],
        &["secret.txt"],
        crate::guard::setup::default_mounts(),
    )?;
    let facts_a = crate::guard::setup::make_facts(
        &adm_a,
        second_a,
        b"tree",
        &[
            ("README.md", b"# fixture v2\n"),
            ("secret.txt", b"excluded"),
            ("src/main.rs", b"fn main() { println!(); }\n"),
        ],
    )?;
    let facts_b = crate::guard::setup::make_facts(
        &adm_b,
        head_b,
        b"tree",
        &[("src/lib.rs", b"pub fn x() {}\n")],
    )?;
    let cur_a = crate::guard::setup::make_currentness(
        facts_a.exact_revision.clone(),
        Some("refs/heads/main"),
    );
    let cur_b = crate::guard::setup::make_currentness(
        facts_b.exact_revision.clone(),
        Some("refs/heads/main"),
    );
    let repos = [
        kiln_web_service::sources::RestrictedSourceRepo {
            policy_id: "kiln",
            admitted: &adm_a,
            definition: &def,
            facts: &facts_a,
            current: &cur_a,
        },
        kiln_web_service::sources::RestrictedSourceRepo {
            policy_id: "secret",
            admitted: &adm_b,
            definition: &def,
            facts: &facts_b,
            current: &cur_b,
        },
    ];
    run_two_repo_checks(&browser, &adm_a, &repos, head_b)
}
