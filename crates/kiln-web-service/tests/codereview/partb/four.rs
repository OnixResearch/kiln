fn create_rust_diff_route(
    fixture: &crate::codereview::env::Fixture,
    workspace: &kiln_web_service::code_review::Workspace,
) -> crate::codereview::env::TestResult<String> {
    let repository = git2::Repository::open_bare(&fixture.profile.provider.repository_path)?;
    let patch = crate::codereview::env::commit(
        &repository,
        Some(git2::Oid::from_str(&fixture.base)?),
        "rust",
        &[
            ("file.txt", "one\ntwo\n"),
            ("lib.rs", "// é😀\nfn main() { let s = \"x\"; }\n"),
        ],
    )?;
    let created = crate::codereview::rpc::accepted(crate::codereview::rpc::post(
        workspace,
        &crate::codereview::rpc::global(
            "create-rust",
            serde_json::json!({
                "type": "create",
                "commit": patch.to_string(),
                "target_ref": crate::codereview::env::MAIN,
                "title": "Rust",
                "description": "",
                "wip": false
            }),
        ),
        crate::codereview::env::ALICE,
        &[],
    )?)?;
    Ok(format!(
        "/api/code-review/changes/{}/diff",
        crate::codereview::rpc::text(&created, "/change/id")?
    ))
}

fn assert_highlight_tokens(highlighted: &serde_json::Value) -> crate::codereview::env::TestResult {
    assert_eq!(
        crate::codereview::rpc::field(highlighted, "/highlight/schema")?,
        &serde_json::json!("kiln.highlight.v1")
    );
    assert_eq!(
        crate::codereview::rpc::field(highlighted, "/highlight/status")?,
        &serde_json::json!("highlighted")
    );
    let rows: Vec<&serde_json::Value> = crate::codereview::rpc::field(highlighted, "/files")?
        .as_array()
        .ok_or("files")?
        .iter()
        .filter_map(|file| file.get("hunks").and_then(serde_json::Value::as_array))
        .flatten()
        .filter_map(|hunk| hunk.get("lines").and_then(serde_json::Value::as_array))
        .flatten()
        .collect();
    let lines = crate::codereview::rpc::field(highlighted, "/highlight/lines")?
        .as_array()
        .ok_or("lines")?;
    assert_eq!(lines.len(), rows.len());
    let texts: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.get("text").and_then(serde_json::Value::as_str))
        .collect();
    let comment = texts
        .iter()
        .position(|text| text.starts_with("// é😀"))
        .ok_or("comment row")?;
    // "// é😀" is six UTF-16 units; offsets are relative to the unprefixed text.
    assert_eq!(
        crate::codereview::rpc::field(highlighted, &format!("/highlight/lines/{comment}"))?,
        &serde_json::json!([[0, 6, "comment"]])
    );
    let code = texts
        .iter()
        .position(|text| text.starts_with("fn main"))
        .ok_or("code row")?;
    assert_eq!(
        crate::codereview::rpc::field(highlighted, &format!("/highlight/lines/{code}/0"))?,
        &serde_json::json!([0, 2, "keyword"])
    );
    Ok(())
}

// r[verify kiln.highlight.api]
#[test]
fn review_diff_highlighting_is_opt_in_row_aligned_and_rejects_other_values()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let route = create_rust_diff_route(&fixture, &workspace)?;
    let plain = crate::codereview::rpc::get(&workspace, &route, crate::codereview::env::BOB, &[]);
    let plain_value = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        &workspace,
        &route,
        crate::codereview::env::BOB,
        &[],
    ))?;
    assert_eq!(plain_value.get("highlight"), None);
    let highlighted = crate::codereview::rpc::accepted(crate::codereview::rpc::get(
        &workspace,
        &format!("{route}?highlight=1"),
        crate::codereview::env::BOB,
        &[],
    ))?;
    let mut stripped = highlighted.clone();
    if let Some(object) = stripped.as_object_mut() {
        object.remove("highlight");
    }
    assert_eq!(stripped, plain_value);
    assert_eq!(serde_json::to_vec(&stripped)?, plain.body);
    assert_highlight_tokens(&highlighted)?;
    for bad in ["2", "true", "", "yes"] {
        let response = crate::codereview::rpc::get(
            &workspace,
            &format!("{route}?highlight={bad}"),
            crate::codereview::env::BOB,
            &[],
        );
        assert_eq!(response.status, 400, "{bad}");
        assert_eq!(
            crate::codereview::rpc::field(&crate::codereview::rpc::value(&response)?, "/code")?,
            &serde_json::json!("review_query_invalid")
        );
    }
    Ok(())
}
