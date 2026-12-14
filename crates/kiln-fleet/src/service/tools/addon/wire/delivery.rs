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
