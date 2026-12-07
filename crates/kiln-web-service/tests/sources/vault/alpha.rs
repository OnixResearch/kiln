fn check_full_70_inventory(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    let inv = session.get("/api/sources");
    assert_eq!(inv.status, 200);
    let inv_json = crate::helpers::value(&inv)?;
    assert_eq!(
        inv_json
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );
    let inv_entries = inv_json
        .pointer("/sources/0/view/entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("inv view entries")?;
    assert_eq!(inv_entries.len(), 70);
    assert_eq!(
        crate::guard::session::view_entry(&inv_json, "/sources/0/view/entries", "src/f00.rs")?
            .get("readable")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        crate::guard::session::view_entry(&inv_json, "/sources/0/view/entries", "src/f69.rs")?
            .get("readable")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    Ok(())
}

fn check_full_70_tree_and_files(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    let tree = session.get("/api/sources/kiln/tree?path=src");
    assert_eq!(tree.status, 200);
    let tree_json = crate::helpers::value(&tree)?;
    assert_eq!(
        tree_json
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(70)
    );
    let f69 = crate::guard::session::view_entry(&tree_json, "/view/entries", "src/f69.rs")?;
    assert_eq!(
        f69.get("readable").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let f69_handle = crate::guard::session::view_handle(&tree_json, "src/f69.rs")?;
    assert!(!f69_handle.is_empty());

    let by_handle = session.get(&format!("/api/sources/kiln/file?handle={f69_handle}"));
    assert_eq!(by_handle.status, 200);
    assert_eq!(
        crate::helpers::value(&by_handle)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("pub const F69: usize = 69;\n")
    );
    let by_path = session.get("/api/sources/kiln/file?path=src/f69.rs");
    assert_eq!(by_path.status, 200);
    assert_eq!(
        crate::helpers::value(&by_path)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("pub const F69: usize = 69;\n")
    );
    Ok(())
}

fn check_basalt_full_70(
    browser: &kiln_web_service::sources::Browser,
    adm: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    let fixture = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![
                kiln_review_core::projection::authority::SourceViewOperation::Discover,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            ],
        )],
    );
    let mut session =
        crate::guard::session::SignedClient::with_u64_signer(browser, &fixture, repos, handle_key)?;
    check_full_70_inventory(&mut session)?;
    check_full_70_tree_and_files(&mut session)
}

fn check_basalt_partial_70(
    browser: &kiln_web_service::sources::Browser,
    adm: &kiln_review_core::projection::AdmittedRepository,
    repos: &[kiln_web_service::sources::RestrictedSourceRepo<'_>],
    handle_key: &kiln_review_core::projection::disclosure::HandleKey,
) -> crate::helpers::TestResult {
    let fixture = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
            ),
            (
                crate::guard::setup::path_scope("src/f00.rs", false)?,
                vec![kiln_review_core::projection::authority::SourceViewOperation::ReadContent],
            ),
            (
                crate::guard::setup::path_scope("src/f69.rs", false)?,
                vec![kiln_review_core::projection::authority::SourceViewOperation::ReadContent],
            ),
        ],
    );
    let mut session =
        crate::guard::session::SignedClient::with_u64_signer(browser, &fixture, repos, handle_key)?;

    let partial_tree = session.get("/api/sources/kiln/tree?path=src");
    assert_eq!(partial_tree.status, 200);
    let partial_json = crate::helpers::value(&partial_tree)?;
    let partial_f69 =
        crate::guard::session::view_entry(&partial_json, "/view/entries", "src/f69.rs")?;
    assert_eq!(
        partial_f69
            .get("readable")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let f69_handle = crate::guard::session::view_handle(&partial_json, "src/f69.rs")?;
    let partial_f01 =
        crate::guard::session::view_entry(&partial_json, "/view/entries", "src/f01.rs")?;
    assert_eq!(
        partial_f01
            .get("readable")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let f01_handle = crate::guard::session::view_handle(&partial_json, "src/f01.rs")?;

    let f69_ok = session.get(&format!("/api/sources/kiln/file?handle={f69_handle}"));
    assert_eq!(f69_ok.status, 200);
    assert_eq!(
        crate::helpers::value(&f69_ok)?
            .get("text")
            .and_then(serde_json::Value::as_str),
        Some("pub const F69: usize = 69;\n")
    );
    let f01_denied = session.get(&format!("/api/sources/kiln/file?handle={f01_handle}"));
    crate::guard::session::assert_unavailable(&f01_denied, "f01 denied")
}

#[test]
fn restricted_sources_support_over_64_files_under_local_and_basalt_authorities()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let work = root.path().join("work");
    let repo = git2::Repository::init(&work)?;
    let file_specs: Vec<(String, String)> = (0..70)
        .map(|i| {
            (
                format!("src/f{i:02}.rs"),
                format!("pub const F{i}: usize = {i};\n"),
            )
        })
        .collect();
    let file_refs: Vec<(&str, &str)> = file_specs
        .iter()
        .map(|(path, body)| (path.as_str(), body.as_str()))
        .collect();
    let rev = crate::helpers::commit_nested(&repo, &file_refs, "70 files", None)?;
    let browser =
        crate::helpers::restricted_browser(vec![crate::helpers::policy("kiln", "git", &work)])?;
    let adm = crate::guard::setup::enroll("kiln", &work)?;
    let def = crate::guard::setup::admit_def(
        "over-64",
        &["**"],
        &[],
        crate::guard::setup::default_mounts(),
    )?;
    let byte_refs: Vec<(&str, &[u8])> = file_specs
        .iter()
        .map(|(path, body)| (path.as_str(), body.as_bytes()))
        .collect();
    let facts = crate::guard::setup::make_facts(&adm, rev, b"t-70", &byte_refs)?;
    let cur = crate::guard::setup::make_currentness(facts.exact_revision.clone(), None);
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x42; 32]);
    let repos = [kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm,
        definition: &def,
        facts: &facts,
        current: &cur,
    }];

    check_basalt_full_70(&browser, &adm, &repos, &handle_key)?;
    check_basalt_partial_70(&browser, &adm, &repos, &handle_key)?;
    crate::vault::local::check_local_authority_collapse(&browser, &adm, &repos, &handle_key)
}
