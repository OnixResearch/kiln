//! Workload split/move/guest-move, swarm, and merge train schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(20);
    items.extend(split_and_move());
    items.extend(guest_and_swarms());
    items.extend(merge_train_a());
    items.extend(merge_train_b());
    items
}

fn split_and_move() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    let open = super::super::open_schema();
    vec![
        super::super::entry(
            "kiln_placement_capabilities",
            "Inspect placement split/move/guest-move capabilities (GET /v1/placement/capabilities).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_placement_split_plan",
            "Preview a workload split placement plan (POST /v1/placement/split/plan).",
            open.clone(),
        ),
        super::super::entry(
            "kiln_placement_split_submit",
            "Submit a workload split placement (POST /v1/placement/split).",
            open.clone(),
        ),
        super::super::entry(
            "kiln_placement_split_status",
            "Inspect status of a workload split placement (GET /v1/placement/split/{id}).",
            serde_json::json!({
                "type": "object",
                "properties": { "placement": hex },
                "required": ["placement"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_placement_move_plan",
            "Preview a queued workload move plan (POST /v1/placement/move/plan).",
            open.clone(),
        ),
        super::super::entry(
            "kiln_placement_move_submit",
            "Submit a queued workload move (POST /v1/placement/move).",
            open,
        ),
        super::super::entry(
            "kiln_placement_move_status",
            "Inspect status of a queued workload move (GET /v1/placement/move/{id}).",
            serde_json::json!({
                "type": "object",
                "properties": { "move_id": hex },
                "required": ["move_id"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn guest_and_swarms() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    let empty = super::super::empty_schema();
    let open = super::super::open_schema();
    vec![
        super::super::entry(
            "kiln_placement_guest_move_overview",
            "Inspect Cloud Hypervisor live guest-move prerequisites and moves (GET /v1/placement/guest-move).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_placement_guest_move_plan",
            "Preview a live guest-move checkpoint migration plan (POST /v1/placement/guest-move/plan).",
            open.clone(),
        ),
        super::super::entry(
            "kiln_placement_guest_move_submit",
            "Submit a live guest-move checkpoint migration (POST /v1/placement/guest-move).",
            open,
        ),
        super::super::entry(
            "kiln_placement_guest_move_status",
            "Inspect status of a live guest-move migration (GET /v1/placement/guest-move/{id}).",
            serde_json::json!({
                "type": "object",
                "properties": { "move_id": hex },
                "required": ["move_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_swarms",
            "List all Kiln-governed swarm runs (GET /v1/swarms).",
            empty,
        ),
        super::super::entry(
            "kiln_swarm_graph",
            "Inspect swarm mention and lineage graph (GET /v1/swarms/{id}/graph).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "swarm": hex,
                    "format": { "type": "string", "enum": ["json", "dot", "mermaid"] }
                },
                "required": ["swarm"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn merge_train_a() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_merge_train_status",
            "Inspect Merge Train queue, conflict groups, and pause state (GET /v1/merge-train/status).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_merge_train_enqueue",
            "Enqueue a PR candidate onto the Merge Train (POST /v1/merge-train/enqueue).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "pr_number": { "type": "integer", "minimum": 1 },
                    "repository": { "type": "string" },
                    "target_branch": { "type": "string" },
                    "head_sha": { "type": "string" },
                    "change_id": { "type": "string" },
                    "author": { "type": "string" },
                    "actor": { "type": "string" },
                    "reviewed": { "type": "boolean" },
                    "last_green_ms": { "type": "integer", "minimum": 0 },
                    "touched_paths": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["pr_number", "repository", "head_sha", "author"],
                "additionalProperties": true
            }),
        ),
        super::super::entry(
            "kiln_merge_train_dequeue",
            "Remove a PR from the Merge Train (POST /v1/merge-train/dequeue).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "pr_number": { "type": "integer", "minimum": 1 },
                    "actor": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["pr_number"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn merge_train_b() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_merge_train_pause",
            "Pause Merge Train batch evaluation (POST /v1/merge-train/pause).",
            serde_json::json!({
                "type": "object",
                "properties": { "actor": { "type": "string" }, "reason": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_merge_train_resume",
            "Resume Merge Train batch evaluation (POST /v1/merge-train/resume).",
            serde_json::json!({
                "type": "object",
                "properties": { "actor": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_merge_train_reorder",
            "Reorder a PR to a new queue position in the Merge Train (POST /v1/merge-train/reorder).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "pr_number": { "type": "integer", "minimum": 1 },
                    "new_position": { "type": "integer", "minimum": 0 },
                    "actor": { "type": "string" }
                },
                "required": ["pr_number", "new_position"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_merge_train_flush",
            "Flush all queued entries from the Merge Train (POST /v1/merge-train/flush).",
            serde_json::json!({
                "type": "object",
                "properties": { "actor": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
    ]
}
