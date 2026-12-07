const MAX_INVALID_PROFILES: usize = 32;

fn assert_unconfigured_store() -> crate::helpers::TestResult {
    let unconfigured = kiln_web_service::cobs::Browser::new(None)?;
    let absent = crate::helpers::get(&unconfigured, "/api/cobs")?;
    assert_eq!(*crate::helpers::member(&absent, "configured")?, false);
    assert_eq!(*crate::helpers::member(&absent, "complete")?, true);
    assert_eq!(
        *crate::helpers::member(&absent, "sources")?,
        serde_json::json!([])
    );
    assert_eq!(
        *crate::helpers::member(&absent, "objects")?,
        serde_json::json!([])
    );
    assert_eq!(*crate::helpers::member(&absent, "total")?, 0);
    crate::helpers::rejects(
        &unconfigured,
        "/api/cobs?repository=onix",
        404,
        "cob_repository_missing",
    )?;
    Ok(())
}

fn assert_missing_and_empty_selections(
    browser: &kiln_web_service::cobs::Browser,
    all: &serde_json::Value,
    sources: &serde_json::Value,
    root: &std::path::Path,
) -> crate::helpers::TestResult {
    let selected = crate::helpers::get(browser, "/api/cobs?repository=empty")?;
    assert_eq!(*crate::helpers::member(&selected, "complete")?, true);
    assert_eq!(
        *crate::helpers::member(&selected, "repositories")?,
        *crate::helpers::member(all, "repositories")?
    );
    assert_eq!(
        *crate::helpers::member(&selected, "sources")?,
        serde_json::json!([crate::helpers::member(sources, 0)?])
    );
    crate::helpers::rejects(
        browser,
        "/api/cobs?repository=not-admitted",
        404,
        "cob_repository_missing",
    )?;
    let oid = "0123456789012345678901234567890123456789";
    let kind = kiln_review_core::cob::INITIAL_CAIRN_TYPES
        .first()
        .copied()
        .ok_or("fixture type absent")?;
    crate::helpers::rejects(
        browser,
        &format!("/api/cobs/object?repository=empty&type={kind}&object={oid}"),
        404,
        "cob_object_missing",
    )?;
    crate::helpers::rejects(
        browser,
        &format!("/api/cobs/object?repository=missing&type={kind}&object={oid}"),
        503,
        "cob_store_unavailable",
    )?;
    let root_str = root.to_str().ok_or("root path not utf-8")?;
    assert!(!serde_json::to_string(all)?.contains(root_str));
    Ok(())
}

// r[verify kiln.dashboard.cobs.operated.scenario.empty]
#[test]
fn unconfigured_empty_missing_and_unavailable_stores_are_distinct() -> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    assert_unconfigured_store()?;
    let empty = git2::Repository::init_bare(root.path().join("empty.git"))?;
    let nongit = root.path().join("nongit");
    std::fs::create_dir(&nongit)?;
    let browser = crate::helpers::browser(vec![
        crate::helpers::policy("empty", "native-empty", empty.path()),
        crate::helpers::policy(
            "missing",
            "native-missing",
            &root.path().join("missing.git"),
        ),
        crate::helpers::policy("nongit", "native-nongit", &nongit),
    ])?;
    let all = crate::helpers::get(&browser, "/api/cobs")?;
    assert_eq!(*crate::helpers::member(&all, "configured")?, true);
    assert_eq!(*crate::helpers::member(&all, "complete")?, false);
    assert_eq!(*crate::helpers::member(&all, "total")?, 0);
    let sources = crate::helpers::member(&all, "sources")?;
    assert_eq!(
        *crate::helpers::member(crate::helpers::member(sources, 0)?, "status")?,
        "available"
    );
    assert_eq!(
        *crate::helpers::member(crate::helpers::member(sources, 0)?, "objects")?,
        0
    );
    for index in [1, 2] {
        let entry = crate::helpers::member(sources, index)?;
        assert_eq!(*crate::helpers::member(entry, "status")?, "unavailable");
        assert_eq!(
            *crate::helpers::member(entry, "objects")?,
            serde_json::Value::Null
        );
    }
    assert_missing_and_empty_selections(&browser, &all, sources, root.path())
}

fn build_invalid_profiles(
    root: &std::path::Path,
    valid: &serde_json::Value,
) -> crate::helpers::TestResult<Vec<serde_json::Value>> {
    let mut invalid = Vec::with_capacity(16);
    for field in ["id", "repository_id", "git_directory"] {
        if invalid.len() >= MAX_INVALID_PROFILES {
            return Err("invalid profile limit exceeded".into());
        }
        let mut duplicate = valid.clone();
        let original = valid
            .pointer(&format!("/repositories/0/{field}"))
            .ok_or("fixture member absent")?
            .clone();
        crate::helpers::insert(&mut duplicate, "/repositories/1", field, original)?;
        invalid.push(duplicate);
    }
    for (field, value) in [
        ("id", serde_json::json!("../onix")),
        ("repository_id", serde_json::json!("")),
        ("repository_id", serde_json::json!("native\ncredential")),
        ("label", serde_json::json!("")),
        ("git_directory", serde_json::json!("relative/store.git")),
        (
            "git_directory",
            serde_json::json!(root.join("nested/../outside.git")),
        ),
    ] {
        if invalid.len() >= MAX_INVALID_PROFILES {
            return Err("invalid profile limit exceeded".into());
        }
        let mut profile = valid.clone();
        crate::helpers::insert(&mut profile, "/repositories/0", field, value)?;
        invalid.push(profile);
    }
    let mut schema = valid.clone();
    crate::helpers::insert(&mut schema, "", "schema", serde_json::json!("unknown.v1"))?;
    invalid.push(schema);
    let mut too_many = valid.clone();
    let repositories = serde_json::json!(
        (0..65)
            .map(|index| serde_json::json!({
                "id": format!("store-{index}"),
                "label": "Store",
                "repository_id": format!("native-{index}"),
                "git_directory": root.join(format!("store-{index}.git")),
            }))
            .collect::<Vec<_>>()
    );
    crate::helpers::insert(&mut too_many, "", "repositories", repositories)?;
    invalid.push(too_many);
    Ok(invalid)
}

#[test]
fn policy_rejects_ambiguous_identity_paths_unknown_fields_and_excess_repositories()
-> crate::helpers::TestResult {
    let root = tempfile::tempdir()?;
    let valid = serde_json::json!({"schema":"kiln.web-cobs.v1","repositories":[
        {"id":"onix","label":"Onix","repository_id":crate::helpers::NATIVE_ID,"git_directory":root.path().join("onix.git")},
        {"id":"other","label":"Other","repository_id":"native-other","git_directory":root.path().join("other.git")},
    ]});
    let admitted: kiln_web_service::cobs::Profile = serde_json::from_value(valid.clone())?;
    admitted.admit()?;
    let path = root.path().join("policy.json");
    std::fs::write(&path, serde_json::to_vec(&valid)?)?;
    let _loaded = kiln_web_service::cobs::Profile::load(&path)?;
    for candidate in build_invalid_profiles(root.path(), &valid)? {
        let parsed: kiln_web_service::cobs::Profile = serde_json::from_value(candidate.clone())?;
        assert!(parsed.admit().is_err(), "{candidate}");
        assert!(
            kiln_web_service::cobs::Browser::new(Some(parsed)).is_err(),
            "{candidate}"
        );
    }
    for is_nested in [false, true] {
        let mut candidate = valid.clone();
        if is_nested {
            crate::helpers::insert(
                &mut candidate,
                "/repositories/0",
                "credentials",
                serde_json::json!("not-admitted"),
            )?;
        } else {
            crate::helpers::insert(&mut candidate, "", "discover", serde_json::json!(true))?;
        }
        assert!(
            serde_json::from_value::<kiln_web_service::cobs::Profile>(candidate.clone()).is_err()
        );
        std::fs::write(&path, serde_json::to_vec(&candidate)?)?;
        assert!(kiln_web_service::cobs::Profile::load(&path).is_err());
    }
    std::fs::write(&path, b"{not-json")?;
    assert!(kiln_web_service::cobs::Profile::load(&path).is_err());
    assert!(kiln_web_service::cobs::Profile::load(&root.path().join("absent.json")).is_err());
    Ok(())
}
