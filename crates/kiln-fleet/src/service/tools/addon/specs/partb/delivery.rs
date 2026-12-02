//! Project enrollment and Cairn lifecycle operation schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(12);
    items.extend(projects());
    items.extend(cairn_a());
    items.extend(cairn_b());
    items.extend(cairn_c());
    items
}

fn projects() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_projects",
            "List enrolled Kiln projects and Cairn detection status (GET /v1/projects).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_project_enroll",
            "Enroll a repository in Kiln and auto-import its Cairns (POST /v1/projects/enroll).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "project": { "type": "string" },
                    "checkout": { "type": "string" },
                    "mode": { "type": "string", "enum": ["dispatchable", "observe_only", "paused"] },
                    "expected_rv": { "type": "integer", "minimum": 0 }
                },
                "required": ["repository"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_project_remove",
            "Remove a dynamically enrolled project from Kiln (POST /v1/projects/remove).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "cancel_queued_work": { "type": "boolean" },
                    "expected_rv": { "type": "integer", "minimum": 0 }
                },
                "required": ["repository"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_projects_sync_cairns",
            "Scan and auto-import Cairn changes across enrolled projects (POST /v1/projects/sync-cairns).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "include_incomplete": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
        ),
    ]
}

fn cairn_a() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_cairn_changes",
            "List Cairn changes across enrolled projects or one repository (GET /v1/cairn/changes).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "include_archived": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_cairn_detail",
            "Inspect full Cairn change artifacts (proposal, design, tasks, dependencies) (GET /v1/cairn/detail).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "archived": { "type": "boolean" }
                },
                "required": ["repository", "change_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_cairn_create",
            "Create a new Cairn change package in an enrolled repository (POST /v1/cairn/create).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "request": { "type": "string" },
                    "domain": { "type": "string" }
                },
                "required": ["repository", "change_id", "request"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn cairn_b() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_cairn_artifact",
            "Update proposal, design, or tasks artifact of a Cairn change (POST /v1/cairn/artifact).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "artifact": { "type": "string", "enum": ["proposal", "design", "tasks"] },
                    "content": { "type": "string" },
                    "expected_blake3": { "type": "string" }
                },
                "required": ["repository", "change_id", "artifact", "content"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_cairn_validate",
            "Validate proposal, design, and task gates for a Cairn change (POST /v1/cairn/validate).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" }
                },
                "required": ["repository", "change_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_cairn_depend",
            "Add or remove a DAG dependency edge between Cairn changes (POST /v1/cairn/depend).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "dependency": { "type": "string" },
                    "action": { "type": "string", "enum": ["add", "remove"] }
                },
                "required": ["repository", "change_id", "dependency", "action"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn cairn_c() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_cairn_promote",
            "Promote a validated Cairn change into Kiln's Fleet work queue (POST /v1/cairn/promote).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "priority": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "interactive": { "type": "boolean" },
                    "permitted_paths": { "type": "array", "items": { "type": "string" } },
                    "budget_attempts": { "type": "integer", "minimum": 1 }
                },
                "required": ["repository", "change_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_cairn_archive",
            "Archive a completed Cairn change (POST /v1/cairn/archive).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["repository", "change_id"],
                "additionalProperties": false
            }),
        ),
    ]
}
