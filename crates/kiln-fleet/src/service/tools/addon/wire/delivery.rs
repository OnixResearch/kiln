//! Merge train, project enrollment, and Cairn lifecycle routes.

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = merge_and_projects(name, arguments)? {
        return Ok(Some(route));
    }
    if let Some(route) = cairn_reads(name, arguments)? {
        return Ok(Some(route));
    }
    cairn_mutations(name, arguments)
}

fn merge_and_projects(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_merge_train_status" => super::json_get("/v1/merge-train/status".to_owned()),
        "kiln_merge_train_enqueue" => {
            super::super::check::require_u64(arguments, name, "pr_number")?;
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "head_sha")?;
            super::super::check::require_str(arguments, name, "author")?;
            super::json_post("/v1/merge-train/enqueue".to_owned(), arguments.clone())
        }
        "kiln_merge_train_dequeue" => {
            super::super::check::require_u64(arguments, name, "pr_number")?;
            super::json_post("/v1/merge-train/dequeue".to_owned(), arguments.clone())
        }
        "kiln_merge_train_pause" => {
            super::json_post("/v1/merge-train/pause".to_owned(), arguments.clone())
        }
        "kiln_merge_train_resume" => {
            super::json_post("/v1/merge-train/resume".to_owned(), arguments.clone())
        }
        "kiln_merge_train_reorder" => {
            super::super::check::require_u64(arguments, name, "pr_number")?;
            super::super::check::require_u64(arguments, name, "new_position")?;
            super::json_post("/v1/merge-train/reorder".to_owned(), arguments.clone())
        }
        "kiln_merge_train_flush" => {
            super::json_post("/v1/merge-train/flush".to_owned(), arguments.clone())
        }
        "kiln_projects" => super::json_get("/v1/projects".to_owned()),
        "kiln_project_enroll" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::json_post("/v1/projects/enroll".to_owned(), arguments.clone())
        }
        "kiln_project_remove" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::json_post("/v1/projects/remove".to_owned(), arguments.clone())
        }
        "kiln_projects_sync_cairns" => {
            super::json_post("/v1/projects/sync-cairns".to_owned(), arguments.clone())
        }
        _ => Ok(None),
    }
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

fn cairn_mutations(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_cairn_create" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::super::check::require_str(arguments, name, "request")?;
            super::json_post("/v1/cairn/create".to_owned(), arguments.clone())
        }
        "kiln_cairn_artifact" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::super::check::require_str(arguments, name, "artifact")?;
            super::super::check::require_str(arguments, name, "content")?;
            super::json_post("/v1/cairn/artifact".to_owned(), arguments.clone())
        }
        "kiln_cairn_validate" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::json_post("/v1/cairn/validate".to_owned(), arguments.clone())
        }
        "kiln_cairn_depend" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::super::check::require_str(arguments, name, "dependency")?;
            super::super::check::require_str(arguments, name, "action")?;
            super::json_post("/v1/cairn/depend".to_owned(), arguments.clone())
        }
        "kiln_cairn_promote" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::json_post("/v1/cairn/promote".to_owned(), arguments.clone())
        }
        "kiln_cairn_archive" => {
            super::super::check::require_str(arguments, name, "repository")?;
            super::super::check::require_str(arguments, name, "change_id")?;
            super::json_post("/v1/cairn/archive".to_owned(), arguments.clone())
        }
        _ => Ok(None),
    }
}
