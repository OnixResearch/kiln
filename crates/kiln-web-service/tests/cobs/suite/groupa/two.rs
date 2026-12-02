const MAX_PAGED_ITEMS: usize = 32;

fn assert_cursor_filters(
    browser: &kiln_web_service::cobs::Browser,
    first: &serde_json::Value,
    cursor: &str,
    object: &crate::store::ObjectFixture,
) -> crate::helpers::TestResult {
    for filter in [
        "repository=onix".to_owned(),
        format!("type={}", object.type_name),
        "q=Object".to_owned(),
        "limit=3".to_owned(),
    ] {
        let target = if filter.starts_with("limit=") {
            format!("/api/cobs?{filter}&cursor={cursor}")
        } else {
            format!("/api/cobs?limit=2&{filter}&cursor={cursor}")
        };
        crate::helpers::rejects(browser, &target, 409, "cob_snapshot_changed")?;
    }
    let snapshot = crate::helpers::member(first, "snapshot")?
        .as_str()
        .ok_or("fixture snapshot absent")?;
    for offset in ["0", "1", "6", "not-a-number"] {
        crate::helpers::rejects(
            browser,
            &format!("/api/cobs?limit=2&cursor={snapshot}:{offset}"),
            400,
            "cursor_invalid",
        )?;
    }
    Ok(())
}

fn assert_search_queries(
    browser: &kiln_web_service::cobs::Browser,
    complete: &serde_json::Value,
    object: &crate::store::ObjectFixture,
) -> crate::helpers::TestResult {
    let by_title = crate::helpers::get(browser, "/api/cobs?q=oBjEcT+0")?;
    let by_id = crate::helpers::get(browser, &format!("/api/cobs?q={}", object.root))?;
    let by_type = crate::helpers::get(browser, &format!("/api/cobs?type={}", object.type_name))?;
    assert_eq!(
        *crate::helpers::member(&by_title, "objects")?,
        *crate::helpers::member(&by_id, "objects")?
    );
    assert_eq!(
        *crate::helpers::member(&by_title, "objects")?,
        *crate::helpers::member(&by_type, "objects")?
    );
    assert_eq!(*crate::helpers::member(&by_title, "total")?, 1);
    assert_eq!(
        *crate::helpers::member(
            &crate::helpers::get(browser, "/api/cobs?q=ONIX+ONIX")?,
            "objects"
        )?,
        *crate::helpers::member(complete, "objects")?
    );
    assert_eq!(
        *crate::helpers::member(
            &crate::helpers::get(
                browser,
                &format!("/api/cobs?q={}", crate::helpers::NATIVE_ID)
            )?,
            "objects"
        )?,
        *crate::helpers::member(complete, "objects")?
    );
    assert_eq!(
        *crate::helpers::member(
            &crate::helpers::get(browser, "/api/cobs?q=never-present")?,
            "total"
        )?,
        0
    );
    Ok(())
}

fn assert_three_pages_match(
    browser: &kiln_web_service::cobs::Browser,
    complete: &serde_json::Value,
) -> crate::helpers::TestResult<(serde_json::Value, String)> {
    let first = crate::helpers::get(browser, "/api/cobs?limit=2")?;
    let cursor = crate::helpers::member(&first, "next_cursor")?
        .as_str()
        .ok_or("fixture next_cursor absent")?
        .to_owned();
    let second = crate::helpers::get(browser, &format!("/api/cobs?limit=2&cursor={cursor}"))?;
    let second_cursor = crate::helpers::member(&second, "next_cursor")?
        .as_str()
        .ok_or("fixture second cursor absent")?;
    let third = crate::helpers::get(
        browser,
        &format!("/api/cobs?limit=2&cursor={second_cursor}"),
    )?;
    let mut paged = Vec::with_capacity(8);
    for page in [&first, &second, &third] {
        for item in crate::helpers::member(page, "objects")?
            .as_array()
            .ok_or("fixture page objects absent")?
        {
            if paged.len() >= MAX_PAGED_ITEMS {
                return Err("paged objects limit exceeded".into());
            }
            paged.push(item.clone());
        }
    }
    assert_eq!(
        paged,
        *crate::helpers::member(complete, "objects")?
            .as_array()
            .ok_or("fixture complete objects absent")?
    );
    assert_eq!(
        *crate::helpers::member(&first, "snapshot")?,
        *crate::helpers::member(&second, "snapshot")?
    );
    assert_eq!(
        *crate::helpers::member(&second, "snapshot")?,
        *crate::helpers::member(&third, "snapshot")?
    );
    assert_eq!(
        *crate::helpers::member(&third, "next_cursor")?,
        serde_json::Value::Null
    );
    assert_eq!(first, crate::helpers::get(browser, "/api/cobs?limit=2")?);
    Ok((first, cursor))
}

// r[verify kiln.dashboard.cobs.read.scenario.unavailable]
#[test]
fn paging_search_and_cursor_identity_follow_filters_and_observed_ref_tips()
-> crate::helpers::TestResult {
    let fixture = crate::store::Fixture::new()?;
    let browser = fixture.browser()?;
    let complete = crate::helpers::get(&browser, "/api/cobs")?;
    let (first, cursor) = assert_three_pages_match(&browser, &complete)?;
    let object = fixture.objects.first().ok_or("fixture object absent")?;
    assert_cursor_filters(&browser, &first, &cursor, object)?;
    assert_search_queries(&browser, &complete, object)?;
    let name = format!("refs/cobs/{}/{}", object.type_name, object.root);
    crate::helpers::create_reference(
        &fixture.repository,
        &name,
        object.right,
        true,
        "move fixture tip",
    )?;
    let after_move = crate::helpers::repository_files(fixture.repository.path())?;
    let after_refs = crate::helpers::refs(&fixture.repository)?;
    crate::helpers::rejects(
        &browser,
        &format!("/api/cobs?limit=2&cursor={cursor}"),
        409,
        "cob_snapshot_changed",
    )?;
    let fresh = crate::helpers::get(&browser, "/api/cobs?limit=2")?;
    assert_ne!(
        *crate::helpers::member(&fresh, "snapshot")?,
        *crate::helpers::member(&first, "snapshot")?
    );
    assert_eq!(
        *crate::helpers::member(&fresh, "total")?,
        *crate::helpers::member(&first, "total")?
    );
    assert_eq!(crate::helpers::refs(&fixture.repository)?, after_refs);
    assert_eq!(
        crate::helpers::repository_files(fixture.repository.path())?,
        after_move
    );
    Ok(())
}
