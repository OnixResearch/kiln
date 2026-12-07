fn check_root_aliased_mounts(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    let excl = session.get("/api/sources/kiln/tree?path=src/excluded");
    let nonex = session.get("/api/sources/kiln/tree?path=src/nonexistent");
    crate::guard::session::assert_unavailable(&excl, "excluded dir")?;
    assert_eq!(nonex.status, 404);
    assert_eq!(excl.body, nonex.body);

    let mounted = session.get("/api/sources/kiln/tree?path=mounted/src");
    crate::guard::session::assert_unavailable(&mounted, "mounted shadow")?;

    let src = session.get("/api/sources/kiln/tree?path=src");
    assert_eq!(src.status, 200);
    let src_json = crate::helpers::value(&src)?;
    let src_paths = crate::guard::session::entry_paths(&src_json)?;
    assert!(!src_paths.contains(&"src/excluded"), "{src_paths:?}");
    assert!(src_paths.contains(&"src/public"), "{src_paths:?}");

    let pub_tree = session.get("/api/sources/kiln/tree?path=src/public");
    assert_eq!(pub_tree.status, 200);
    let pub_json = crate::helpers::value(&pub_tree)?;
    assert_eq!(
        pub_json
            .pointer("/entries/0/path")
            .and_then(serde_json::Value::as_str),
        Some("src/public/mod.rs")
    );
    let h_mounted = crate::guard::session::view_handle(&pub_json, "mounted/src/public/mod.rs")?;
    let h_alias = crate::guard::session::view_handle(&pub_json, "alias/public/mod.rs")?;
    for handle in [h_mounted, h_alias] {
        let file = session.get(&format!("/api/sources/kiln/file?handle={handle}"));
        assert_eq!(file.status, 200);
        assert_eq!(
            crate::helpers::value(&file)?
                .get("text")
                .and_then(serde_json::Value::as_str),
            Some("pub fn ok() {}\n")
        );
    }
    Ok(())
}

fn check_narrow_sub_ceiling(
    browser: &kiln_web_service::sources::Browser,
    adm: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    let ops = vec![
        kiln_review_core::projection::authority::SourceViewOperation::Discover,
        kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
    ];
    let fixture = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[
            (crate::guard::setup::path_scope("docs", true)?, ops.clone()),
            (crate::guard::setup::path_scope("src/public", true)?, ops),
        ],
    );
    let mut narrow =
        crate::guard::session::SignedClient::from_fixture(browser, &fixture, repos, handle_key);
    let narrow_src = narrow.get("/api/sources/kiln/tree?path=src");
    assert_eq!(narrow_src.status, 200);
    assert_eq!(
        crate::guard::session::entry_paths(&crate::helpers::value(&narrow_src)?)?,
        ["src/public"]
    );
    assert_eq!(
        narrow.get("/api/sources/kiln/tree?path=src/public").status,
        200
    );
    for hidden_path in ["src/private", "src/excluded", "src/nonexistent"] {
        let resp = narrow.get(&format!("/api/sources/kiln/tree?path={hidden_path}"));
        crate::guard::session::assert_unavailable(&resp, hidden_path)?;
    }
    Ok(())
}

fn check_excluded_only_vs_nonexistent(
    browser: &kiln_web_service::sources::Browser,
    adm: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    let call_only = |scope_path: &str| -> crate::helpers::TestResult<(
        kiln_web_service::engine::ApiResponse,
        kiln_web_service::engine::ApiResponse,
    )> {
        let fix = crate::guard::setup::direct_fixture(
            adm.identity(),
            &[(
                crate::guard::setup::path_scope(scope_path, false)?,
                vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
            )],
        );
        let mut session =
            crate::guard::session::SignedClient::from_fixture(browser, &fix, repos, handle_key);
        Ok((
            session.get("/api/sources"),
            session.get("/api/sources/kiln/tree"),
        ))
    };
    let (excl_inv, excl_tree) = call_only("src/excluded/hidden.rs")?;
    let (miss_inv, miss_tree) = call_only("src/nonexistent/file.rs")?;
    assert_eq!(excl_inv.status, 200);
    assert_eq!(
        crate::helpers::value(&excl_inv)?.get("sources"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(excl_inv.body, miss_inv.body);
    crate::guard::session::assert_unavailable(&excl_tree, "excluded-only tree")?;
    assert_eq!(excl_tree.body, miss_tree.body);
    Ok(())
}

fn aliased_mounts() -> Vec<kiln_review_core::projection::Mount> {
    vec![
        kiln_review_core::projection::Mount {
            source_prefix: "docs".into(),
            destination_prefix: "mounted/docs".into(),
        },
        kiln_review_core::projection::Mount {
            source_prefix: "src".into(),
            destination_prefix: "mounted/src".into(),
        },
        kiln_review_core::projection::Mount {
            source_prefix: "src/public".into(),
            destination_prefix: "alias/public".into(),
        },
    ]
}

#[test]
fn restricted_tree_hides_excluded_directories_uniformly_with_aliased_mounts()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let work = root.path().join("work");
    let repo = git2::Repository::init(&work)?;
    let rev = crate::helpers::commit_nested(
        &repo,
        &[
            ("docs/a.md", "doc a\n"),
            ("src/public/mod.rs", "pub fn ok() {}\n"),
            ("src/private/secret.rs", "const S: u8 = 1;\n"),
            ("src/excluded/hidden.rs", "const H: u8 = 2;\n"),
            ("mounted/src/shadow.rs", "const M: u8 = 3;\n"),
        ],
        "excluded-dir-oracle",
        None,
    )?;
    let browser =
        crate::helpers::restricted_browser(vec![crate::helpers::policy("kiln", "git", &work)])?;
    let adm = crate::guard::setup::enroll("kiln", &work)?;
    let def = crate::guard::setup::admit_def(
        "exclude-aliased",
        &["docs/**", "src/**"],
        &["src/excluded/**", "mounted/**"],
        aliased_mounts(),
    )?;
    let facts = crate::guard::setup::make_facts(
        &adm,
        rev,
        b"t-excl",
        &[
            ("docs/a.md", b"doc a\n"),
            ("src/public/mod.rs", b"pub fn ok() {}\n"),
            ("src/private/secret.rs", b"const S: u8 = 1;\n"),
            ("src/excluded/hidden.rs", b"const H: u8 = 2;\n"),
            ("mounted/src/shadow.rs", b"const M: u8 = 3;\n"),
        ],
    )?;
    let cur = crate::guard::setup::make_currentness(facts.exact_revision.clone(), None);
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    let repos = [kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm,
        definition: &def,
        facts: &facts,
        current: &cur,
    }];
    let fixture_root = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            ],
        )],
    );
    let mut root_session = crate::guard::session::SignedClient::from_fixture(
        &browser,
        &fixture_root,
        &repos,
        &handle_key,
    );
    check_root_aliased_mounts(&mut root_session)?;
    check_narrow_sub_ceiling(&browser, &adm, &repos, &handle_key)?;
    check_excluded_only_vs_nonexistent(&browser, &adm, &repos, &handle_key)
}
