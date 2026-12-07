fn check_redacted_trees(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult {
    let root_tree = session.get("/api/sources/kiln/tree");
    assert_eq!(root_tree.status, 200);
    let root_json = crate::helpers::value(&root_tree)?;
    let root_entries = root_json
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or("entries")?;
    assert_eq!(root_entries.len(), 1);
    let first_root = root_entries.first().ok_or("first root entry")?;
    assert_eq!(
        first_root.get("path").and_then(serde_json::Value::as_str),
        Some("src")
    );
    assert_eq!(first_root.get("oid"), Some(&serde_json::Value::Null));

    let disc_tree = session.get("/api/sources/kiln/tree?path=src/discover_only");
    assert_eq!(disc_tree.status, 200);
    let disc_json = crate::helpers::value(&disc_tree)?;
    let disc_entry = disc_json
        .pointer("/entries/0")
        .ok_or("missing discover_only entry")?;
    assert_eq!(
        disc_entry.get("path").and_then(serde_json::Value::as_str),
        Some("src/discover_only/namesake.rs")
    );
    assert_eq!(disc_entry.get("oid"), Some(&serde_json::Value::Null));
    assert_eq!(disc_entry.get("bytes"), Some(&serde_json::Value::Null));
    Ok(())
}

fn check_search_and_cursor(
    session: &mut crate::guard::session::SignedClient<'_>,
) -> crate::helpers::TestResult<(String, String)> {
    let search_secret = session.get("/api/sources/kiln/search?q=secret_token_in_discover_only");
    assert_eq!(search_secret.status, 200);
    let secret_json = crate::helpers::value(&search_secret)?;
    assert_eq!(
        secret_json
            .get("total_matches")
            .and_then(serde_json::Value::as_u64),
        Some(0)
    );
    assert_eq!(
        secret_json
            .get("matches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0)
    );

    let search_p1 = session.get("/api/sources/kiln/search?q=needle&limit=1");
    assert_eq!(search_p1.status, 200);
    let p1_json = crate::helpers::value(&search_p1)?;
    assert_eq!(
        p1_json
            .get("total_matches")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    let cursor = p1_json
        .get("next_cursor")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("next_cursor in {p1_json}"))?
        .to_owned();
    let first_match = p1_json.pointer("/matches/0").ok_or("first search match")?;
    assert_eq!(
        first_match.get("path").and_then(serde_json::Value::as_str),
        Some("src/public/alpha.rs")
    );
    let alpha_handle = first_match
        .get("handle")
        .and_then(serde_json::Value::as_str)
        .ok_or("alpha handle")?
        .to_owned();

    let search_p2 = session.get(&format!(
        "/api/sources/kiln/search?q=needle&limit=1&cursor={cursor}"
    ));
    assert_eq!(search_p2.status, 200);
    let p2_json = crate::helpers::value(&search_p2)?;
    assert_eq!(
        p2_json
            .pointer("/matches/0/path")
            .and_then(serde_json::Value::as_str),
        Some("src/public/beta.rs")
    );
    assert_eq!(p2_json.get("next_cursor"), Some(&serde_json::Value::Null));

    let wrong_query = session.get(&format!("/api/sources/kiln/search?q=other&cursor={cursor}"));
    crate::guard::session::assert_unavailable(&wrong_query, "wrong query cursor")?;
    Ok((cursor, alpha_handle))
}

fn check_cursor_replay_and_downloads(
    broad: &mut crate::guard::session::SignedClient<'_>,
    narrow: &mut crate::guard::session::SignedClient<'_>,
    cursor: &str,
    alpha_handle: &str,
) -> crate::helpers::TestResult {
    let replay_cursor = narrow.get(&format!(
        "/api/sources/kiln/search?q=needle&cursor={cursor}"
    ));
    crate::guard::session::assert_unavailable(&replay_cursor, "replayed cursor")?;

    let hidden_search = broad.get("/api/sources/hidden_repo/search?q=needle");
    let bad_q_hidden = broad.get("/api/sources/hidden_repo/search?q=");
    let bad_q_real = broad.get("/api/sources/kiln/search?q=");
    assert_eq!(hidden_search.status, 404);
    assert_eq!(bad_q_hidden.status, 404);
    assert_eq!(bad_q_real.status, 404);
    assert_eq!(hidden_search.body, bad_q_hidden.body);

    let dl_handle = broad.get(&format!("/api/sources/kiln/download?handle={alpha_handle}"));
    assert_eq!(dl_handle.status, 200);
    assert_eq!(dl_handle.content_type, "application/octet-stream");
    assert_eq!(dl_handle.download_name.as_deref(), Some("alpha.rs"));
    assert_eq!(dl_handle.body, b"pub fn needle_alpha() -> u32 { 1 }\n");

    let dl_path = broad.get("/api/sources/kiln/download?path=src/public/alpha.rs");
    assert_eq!(dl_path.status, 200);
    assert_eq!(dl_path.body, b"pub fn needle_alpha() -> u32 { 1 }\n");

    for denied in [
        "/api/sources/kiln/download?path=src/discover_only/namesake.rs",
        "/api/sources/kiln/download?path=src/private/secret.rs",
        "/api/sources/kiln/download?path=../../etc/passwd",
        "/api/sources/kiln/download?path=src/missing.rs",
        "/api/sources/hidden/download?path=src/public/alpha.rs",
    ] {
        let resp = broad.get(denied);
        crate::guard::session::assert_unavailable(&resp, denied)?;
    }
    Ok(())
}

fn build_s5_files() -> Vec<(String, String)> {
    [
        (
            "src/public/alpha.rs".to_owned(),
            "pub fn needle_alpha() -> u32 { 1 }\n".to_owned(),
        ),
        (
            "src/public/beta.rs".to_owned(),
            "pub fn needle_beta() -> u32 { 2 }\n".to_owned(),
        ),
        (
            "src/discover_only/namesake.rs".to_owned(),
            "pub fn secret_token_in_discover_only() {}\n".to_owned(),
        ),
        (
            "src/private/secret.rs".to_owned(),
            "pub fn needle_hidden_secret() {}\n".to_owned(),
        ),
    ]
    .into_iter()
    .chain((0..520_usize).map(|i| {
        (
            format!("hidden_bulk_{i:04}.txt"),
            format!("hidden needle_{i}\n"),
        )
    }))
    .collect()
}

fn make_s5_fixtures(
    adm: &kiln_review_core::projection::AdmittedRepository,
) -> crate::helpers::TestResult<(
    kiln_adapter_basalt::test_support::SourceFixture,
    kiln_adapter_basalt::test_support::SourceFixture,
)> {
    let read_ops = vec![
        kiln_review_core::projection::authority::SourceViewOperation::Discover,
        kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
    ];
    let broad = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[
            (
                crate::guard::setup::path_scope("src/public", true)?,
                read_ops.clone(),
            ),
            (
                crate::guard::setup::path_scope("src/discover_only", true)?,
                vec![kiln_review_core::projection::authority::SourceViewOperation::Discover],
            ),
        ],
    );
    let narrow = crate::guard::setup::direct_fixture(
        adm.identity(),
        &[(
            crate::guard::setup::path_scope("src/public/alpha.rs", false)?,
            read_ops,
        )],
    );
    Ok((broad, narrow))
}

#[test]
fn restricted_search_download_and_tree_redaction_close_s5_oracles_and_cursor_replay()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let work = root.path().join("work");
    let repo = git2::Repository::init(&work)?;
    let files = build_s5_files();
    let file_refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_str()))
        .collect();
    let rev = crate::helpers::commit_nested(&repo, &file_refs, "s5-search-download", None)?;
    let browser =
        crate::helpers::restricted_browser(vec![crate::helpers::policy("kiln", "git", &work)])?;
    let adm = crate::guard::setup::enroll("kiln", &work)?;
    let def = crate::guard::setup::admit_def(
        "s5-def",
        &["src/**"],
        &["src/private/**"],
        crate::guard::setup::default_mounts(),
    )?;
    let byte_refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_bytes()))
        .collect();
    let facts = crate::guard::setup::make_facts(&adm, rev, b"t-s5", &byte_refs)?;
    let cur = crate::guard::setup::make_currentness(facts.exact_revision.clone(), None);
    let handle_key = kiln_review_core::projection::disclosure::HandleKey::from_bytes([0x55; 32]);
    let repos = [kiln_web_service::sources::RestrictedSourceRepo {
        policy_id: "kiln",
        admitted: &adm,
        definition: &def,
        facts: &facts,
        current: &cur,
    }];
    let (broad_fix, narrow_fix) = make_s5_fixtures(&adm)?;
    let mut broad = crate::guard::session::SignedClient::from_fixture(
        &browser,
        &broad_fix,
        &repos,
        &handle_key,
    );
    let mut narrow = crate::guard::session::SignedClient::from_fixture(
        &browser,
        &narrow_fix,
        &repos,
        &handle_key,
    );

    check_redacted_trees(&mut broad)?;
    let (cursor, alpha_handle) = check_search_and_cursor(&mut broad)?;
    check_cursor_replay_and_downloads(&mut broad, &mut narrow, &cursor, &alpha_handle)
}
