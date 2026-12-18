//! Merge train, project enrollment, and Cairn lifecycle routes.

const DELIVERY_STATIC_ROUTES: &[super::StaticRoute] = &[
    super::StaticRoute::get("kiln_merge_train_status", "/v1/merge-train/status"),
    super::StaticRoute::post(
        "kiln_merge_train_enqueue",
        "/v1/merge-train/enqueue",
        &[
            super::FieldCheck::U64("pr_number"),
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("head_sha"),
            super::FieldCheck::Str("author"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_merge_train_dequeue",
        "/v1/merge-train/dequeue",
        &[super::FieldCheck::U64("pr_number")],
    ),
    super::StaticRoute::post("kiln_merge_train_pause", "/v1/merge-train/pause", &[]),
    super::StaticRoute::post("kiln_merge_train_resume", "/v1/merge-train/resume", &[]),
    super::StaticRoute::post(
        "kiln_merge_train_reorder",
        "/v1/merge-train/reorder",
        &[
            super::FieldCheck::U64("pr_number"),
            super::FieldCheck::U64("new_position"),
        ],
    ),
    super::StaticRoute::post("kiln_merge_train_flush", "/v1/merge-train/flush", &[]),
    super::StaticRoute::post(
        "kiln_merge_train_record_proof",
        "/v1/merge-train/proof",
        &[
            super::FieldCheck::U64("pr_a"),
            super::FieldCheck::U64("pr_b"),
            super::FieldCheck::Str("base_sha"),
            super::FieldCheck::Str("base_tree_blake3"),
            super::FieldCheck::Str("ab_tree_blake3"),
            super::FieldCheck::Str("ba_tree_blake3"),
            super::FieldCheck::Str("proof_blake3"),
        ],
    ),
    super::StaticRoute::get("kiln_projects", "/v1/projects"),
    super::StaticRoute::post(
        "kiln_project_enroll",
        "/v1/projects/enroll",
        &[super::FieldCheck::Str("repository")],
    ),
    super::StaticRoute::post(
        "kiln_project_remove",
        "/v1/projects/remove",
        &[super::FieldCheck::Str("repository")],
    ),
    super::StaticRoute::post("kiln_projects_sync_cairns", "/v1/projects/sync-cairns", &[]),
    super::StaticRoute::post(
        "kiln_cairn_create",
        "/v1/cairn/create",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
            super::FieldCheck::Str("request"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_cairn_artifact",
        "/v1/cairn/artifact",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
            super::FieldCheck::Str("artifact"),
            super::FieldCheck::Str("content"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_cairn_validate",
        "/v1/cairn/validate",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_cairn_depend",
        "/v1/cairn/depend",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
            super::FieldCheck::Str("dependency"),
            super::FieldCheck::Str("action"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_cairn_promote",
        "/v1/cairn/promote",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
        ],
    ),
    super::StaticRoute::post(
        "kiln_cairn_archive",
        "/v1/cairn/archive",
        &[
            super::FieldCheck::Str("repository"),
            super::FieldCheck::Str("change_id"),
        ],
    ),
];

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = super::dispatch_static(name, arguments, DELIVERY_STATIC_ROUTES)? {
        return Ok(Some(route));
    }
    if name == "kiln_merge_train_attach_derivation" {
        super::super::check::require_field(
            arguments,
            name,
            "pr_number",
            "an integer",
            super::super::check::opt_u64,
        )?;
        let derivation = super::super::check::require_object(
            arguments,
            name,
            "derivation",
            "a derivation object",
        )?;
        for key in [
            "derivation_blake3",
            "parent_tree_blake3",
            "output_tree_blake3",
            "op_kind",
        ] {
            super::super::check::require_str(derivation, name, key)?;
        }
        return super::json_post("/v1/merge-train/derivation".to_owned(), arguments.clone());
    }
    cairn_reads(name, arguments)
}

fn cairn_reads(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_cairn_changes" => {
            let mut query = Vec::with_capacity(2);
            if let Some(repo) = super::super::check::opt_str(arguments, "repository") {
                query.push(("repository", repo.to_owned()));
            }
            if let Some(is_including_archived) =
                super::super::check::opt_bool(arguments, "include_archived")
            {
                query.push((
                    "include_archived",
                    super::super::check::bool_query(is_including_archived),
                ));
            }
            super::json_get(super::super::check::append_query(
                "/v1/cairn/changes",
                &query,
            ))
        }
        "kiln_cairn_detail" => {
            let repo = super::super::check::req_str(arguments, name, "repository")?;
            let change = super::super::check::req_str(arguments, name, "change_id")
                .or_else(|_| super::super::check::req_str(arguments, name, "change"))?;
            let mut query = vec![
                ("repository", repo.to_owned()),
                ("change", change.to_owned()),
            ];
            if let Some(is_archived) = super::super::check::opt_bool(arguments, "archived") {
                query.push(("archived", super::super::check::bool_query(is_archived)));
            }
            super::json_get(super::super::check::append_query(
                "/v1/cairn/detail",
                &query,
            ))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::handle;

    #[test]
    fn merge_train_attach_derivation_routes_valid_and_rejects_missing_fields() {
        let digest_a = format!("blake3:{}", "a".repeat(64));
        let digest_b = format!("blake3:{}", "b".repeat(64));
        let digest_c = format!("blake3:{}", "c".repeat(64));
        let args = serde_json::json!({
            "pr_number": 42,
            "actor": "operator@onix.dev",
            "derivation": {
                "derivation_blake3": digest_a,
                "parent_tree_blake3": digest_b,
                "output_tree_blake3": digest_c,
                "op_kind": "rename_symbol",
                "early_cutoff_hit": true,
            }
        });
        let route = handle("kiln_merge_train_attach_derivation", &args);
        assert!(matches!(
            route,
            Ok(Some(super::super::super::DispatchRoute::Json {
                method: "POST",
                ref path,
                body: Some(ref body),
                ..
            })) if path == "/v1/merge-train/derivation" && body == &args
        ));

        for bad in [
            serde_json::json!({ "derivation": { "derivation_blake3": digest_a, "parent_tree_blake3": digest_b, "output_tree_blake3": digest_c, "op_kind": "lint" } }),
            serde_json::json!({ "pr_number": 42 }),
            serde_json::json!({ "pr_number": 42, "derivation": "not-an-object" }),
            serde_json::json!({ "pr_number": 42, "derivation": { "parent_tree_blake3": digest_b, "output_tree_blake3": digest_c, "op_kind": "lint" } }),
        ] {
            assert!(
                handle("kiln_merge_train_attach_derivation", &bad).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn merge_train_record_proof_routes_valid_and_rejects_missing_fields() {
        let d1 = format!("blake3:{}", "1".repeat(64));
        let d2 = format!("blake3:{}", "2".repeat(64));
        let d3 = format!("blake3:{}", "3".repeat(64));
        let args = serde_json::json!({
            "actor": "verifier@onix.dev",
            "pr_a": 101,
            "pr_b": 102,
            "base_sha": "0123456789abcdef0123456789abcdef01234567",
            "base_tree_blake3": d1,
            "ab_tree_blake3": d2,
            "ba_tree_blake3": d2,
            "proof_blake3": d3,
            "disjoint_paths": true,
        });
        let route = handle("kiln_merge_train_record_proof", &args);
        assert!(matches!(
            route,
            Ok(Some(super::super::super::DispatchRoute::Json {
                method: "POST",
                ref path,
                body: Some(ref body),
                ..
            })) if path == "/v1/merge-train/proof" && body == &args
        ));

        for missing in [
            "pr_a",
            "pr_b",
            "base_sha",
            "base_tree_blake3",
            "ab_tree_blake3",
            "ba_tree_blake3",
            "proof_blake3",
        ] {
            let mut incomplete = args.clone();
            if let Some(obj) = incomplete.as_object_mut() {
                obj.remove(missing);
            }
            assert!(
                handle("kiln_merge_train_record_proof", &incomplete).is_err(),
                "expected error when missing {missing}"
            );
        }
    }
}
