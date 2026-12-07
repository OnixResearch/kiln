fn check_invalid_query_oracles(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    for (secret_path, missing_path) in [
        (
            "/api/sources/secret/tree?path=../x",
            "/api/sources/nonexistent/tree?path=../x",
        ),
        (
            "/api/sources/secret/file?path=../x",
            "/api/sources/nonexistent/file?path=../x",
        ),
        ("/api/sources/secret/file", "/api/sources/nonexistent/file"),
        (
            "/api/sources/secret/log?limit=0",
            "/api/sources/nonexistent/log?limit=0",
        ),
    ] {
        let r_secret = session.get(secret_path);
        let r_missing = session.get(missing_path);
        assert_eq!(r_secret.status, 404, "{secret_path}");
        assert_eq!(r_missing.status, 404, "{missing_path}");
        assert_eq!(
            r_secret.body, r_missing.body,
            "{secret_path} vs {missing_path}"
        );
    }

    let r_secret_both = session.get(&format!(
        "/api/sources/secret/file?handle={}&path=../x",
        "11".repeat(32)
    ));
    let r_missing_both = session.get(&format!(
        "/api/sources/nonexistent/file?handle={}&path=../x",
        "11".repeat(32)
    ));
    assert_eq!(r_secret_both.status, 400);
    assert_eq!(r_missing_both.status, 400);
    assert_eq!(
        crate::helpers::value(&r_secret_both)?
            .get("code")
            .and_then(serde_json::Value::as_str),
        Some("query_invalid")
    );
    assert_eq!(r_secret_both.body, r_missing_both.body);
    Ok(())
}

#[test]
fn restricted_sources_eliminate_400_vs_404_oracle_on_invalid_queries() -> crate::helpers::TestResult
{
    let root = tempfile::tempdir()?;
    let (_repo_a, _, second_a) = crate::helpers::git_fixture(&root.path().join("a"))?;
    let (_repo_b, _, head_b) = crate::helpers::git_fixture(&root.path().join("b"))?;
    let browser = crate::helpers::restricted_browser(vec![
        crate::helpers::policy("kiln", "git", &root.path().join("a/work")),
        crate::helpers::policy("secret", "git", &root.path().join("b/work")),
    ])?;
    let adm_a = crate::guard::setup::enroll("kiln", &root.path().join("a/work"))?;
    let adm_b = crate::guard::setup::enroll("secret", &root.path().join("b/work"))?;
    let def = crate::guard::setup::admit_def(
        "oracle-def",
        &["src/**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let facts_a = crate::guard::setup::make_facts(
        &adm_a,
        second_a,
        b"t",
        &[("src/main.rs", b"fn main() {}\n")],
    )?;
    let facts_b = crate::guard::setup::make_facts(
        &adm_b,
        head_b,
        b"t",
        &[("src/main.rs", b"fn main() {}\n")],
    )?;
    let cur_a = crate::guard::setup::make_currentness(facts_a.exact_revision.clone(), None);
    let cur_b = crate::guard::setup::make_currentness(facts_b.exact_revision.clone(), None);
    let fixture = crate::guard::setup::direct_fixture(
        adm_a.identity(),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
        )],
    );
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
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
    let mut session =
        crate::guard::session::SignedClient::from_fixture(&browser, &fixture, &repos, &handle_key);
    check_invalid_query_oracles(&mut session)
}

fn check_multi_ceiling_trees(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    let inv = session.get("/api/sources");
    assert_eq!(inv.status, 200);
    let inv_str = String::from_utf8_lossy(&inv.body);
    assert!(inv_str.contains("docs/a.md"), "{inv_str}");
    assert!(inv_str.contains("src/public/mod.rs"), "{inv_str}");
    assert!(!inv_str.contains("src/private"), "{inv_str}");

    let root_tree = session.get("/api/sources/kiln/tree");
    assert_eq!(root_tree.status, 200);
    assert_eq!(
        crate::guard::session::entry_paths(&crate::helpers::value(&root_tree)?)?,
        ["docs", "src"]
    );

    let docs_tree = session.get("/api/sources/kiln/tree?path=docs");
    assert_eq!(docs_tree.status, 200);
    assert_eq!(
        crate::helpers::value(&docs_tree)?
            .pointer("/entries/0/path")
            .and_then(serde_json::Value::as_str),
        Some("docs/a.md")
    );

    let src_tree = session.get("/api/sources/kiln/tree?path=src");
    assert_eq!(src_tree.status, 200);
    assert_eq!(
        crate::guard::session::entry_paths(&crate::helpers::value(&src_tree)?)?,
        ["src/public"]
    );

    let pub_tree = session.get("/api/sources/kiln/tree?path=src/public");
    assert_eq!(pub_tree.status, 200);
    let pub_json = crate::helpers::value(&pub_tree)?;
    assert_eq!(
        pub_json
            .pointer("/entries/0/path")
            .and_then(serde_json::Value::as_str),
        Some("src/public/mod.rs")
    );
    let pub_handle = crate::guard::session::view_handle(&pub_json, "src/public/mod.rs")?;

    let priv_tree = session.get("/api/sources/kiln/tree?path=src/private");
    crate::guard::session::assert_unavailable(&priv_tree, "private tree")?;

    let pub_file = session.get(&format!("/api/sources/kiln/file?handle={pub_handle}"));
    assert_eq!(pub_file.status, 200);
    assert_eq!(
        crate::helpers::value(&pub_file)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("pub fn ok() {}\n")
    );
    Ok(())
}

fn multi_ceiling_fixture(
    adm: &kiln_review_core::projection::AdmittedRepository,
) -> crate::helpers::TestResult<kiln_adapter_basalt::test_support::SourceFixture> {
    let ops = vec![
        kiln_review_core::projection::authority::SourceViewOperation::Discover,
        kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
    ];
    Ok(crate::guard::setup::direct_fixture(
        adm.identity(),
        &[
            (crate::guard::setup::path_scope("docs", true)?, ops.clone()),
            (crate::guard::setup::path_scope("src/public", true)?, ops),
        ],
    ))
}

#[test]
fn restricted_sources_support_multi_ceiling_and_sub_ceiling_discovery_and_handles()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let work = root.path().join("work");
    let repo = git2::Repository::init(&work)?;
    let rev = crate::helpers::commit_nested(
        &repo,
        &[
            ("docs/a.md", "doc a\n"),
            ("src/public/mod.rs", "pub fn ok() {}\n"),
            (
                "src/private/secret.rs",
                "const SECRET: &str = \"hidden\";\n",
            ),
        ],
        "multi",
        None,
    )?;
    let browser =
        crate::helpers::restricted_browser(vec![crate::helpers::policy("kiln", "git", &work)])?;
    let adm = crate::guard::setup::enroll("kiln", &work)?;
    let def = crate::guard::setup::admit_def(
        "multi-ceiling",
        &["docs/**", "src/**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let facts = crate::guard::setup::make_facts(
        &adm,
        rev,
        b"t-multi",
        &[
            ("docs/a.md", b"doc a\n"),
            ("src/public/mod.rs", b"pub fn ok() {}\n"),
            (
                "src/private/secret.rs",
                b"const SECRET: &str = \"hidden\";\n",
            ),
        ],
    )?;
    let cur = crate::guard::setup::make_currentness(facts.exact_revision.clone(), None);
    let fixture = multi_ceiling_fixture(&adm)?;
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    let repos = [kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm,
        definition: &def,
        facts: &facts,
        current: &cur,
    }];
    let mut session =
        crate::guard::session::SignedClient::from_fixture(&browser, &fixture, &repos, &handle_key);
    check_multi_ceiling_trees(&mut session)
}
