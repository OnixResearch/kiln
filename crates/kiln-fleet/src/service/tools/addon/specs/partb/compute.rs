//! Presence, fairness, Slurm batch/DAG, and Herdr connection schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(11);
    items.extend(presence_and_fairness());
    items.extend(slurm_a());
    items.extend(slurm_b());
    items.extend(herdr());
    items
}

fn presence_and_fairness() -> Vec<serde_json::Value> {
    let empty = super::super::empty_schema();
    vec![
        super::super::entry(
            "kiln_presence",
            "List active operators and views connected to the cockpit (GET /v1/presence).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_presence_heartbeat",
            "Post operator presence heartbeat (POST /v1/presence).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "view": { "type": "string" },
                    "machine": { "type": "string" },
                    "pane_id": { "type": "string" },
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" }
                },
                "required": ["view"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_fairness",
            "Inspect DRF tenant fairness and slot allocation status (GET /v1/fairness).",
            empty,
        ),
    ]
}

fn slurm_a() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_slurm_status",
            "Inspect live Slurm cluster partitions, node capacity, and active jobs (GET /v1/slurm/status).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_slurm_submit",
            "Submit a Slurm batch job through Kiln (POST /v1/slurm/submit).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "partition": { "type": "string" },
                    "cpus": { "type": "integer", "minimum": 1 },
                    "memory_mb": { "type": "integer", "minimum": 64 },
                    "gpus": { "type": "integer", "minimum": 0 },
                    "time_limit_minutes": { "type": "integer", "minimum": 1 },
                    "command": { "type": "array", "items": { "type": "string" } },
                    "work_id": hex,
                    "tenant": { "type": "string" },
                    "job_label": { "type": "string" },
                    "expected_rv": { "type": "integer", "minimum": 0 },
                    "depends_on_job_ids": { "type": "array", "items": { "type": "string" } },
                    "working_dir": { "type": "string" },
                    "repository": { "type": "string" },
                    "change_id": { "type": "string" }
                },
                "required": ["partition", "cpus", "memory_mb", "time_limit_minutes", "command"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn slurm_b() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_slurm_job_get",
            "Inspect a Slurm job and tail its stdout/stderr logs (GET /v1/slurm/jobs/{id}).",
            serde_json::json!({
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_slurm_job_cancel",
            "Cancel a Slurm job submitted by Kiln (POST /v1/slurm/jobs/{id}/cancel).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["job_id"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_slurm_cairn_dag_launch",
            "Preview or launch coding agents across a repository's Cairn DAG via Slurm with --dependency=afterok (POST /v1/slurm/cairn-dag/launch).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repository": { "type": "string" },
                    "root_change_id": { "type": "string" },
                    "agent_kind": { "type": "string", "enum": ["omp", "claude", "codex", "agy"] },
                    "partition": { "type": "string" },
                    "cpus": { "type": "integer", "minimum": 1 },
                    "memory_mb": { "type": "integer", "minimum": 256 },
                    "time_limit_minutes": { "type": "integer", "minimum": 1 },
                    "dry_run": { "type": "boolean" }
                },
                "required": ["repository"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn herdr() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_hc_connections",
            "List registered Herdr (hc) terminal connections (GET /v1/hc/connections).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_hc_connection_register",
            "Register a per-user or shared Herdr (hc) connection profile (POST /v1/hc/connections/register).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "label": { "type": "string" },
                    "owner": { "type": "string" },
                    "machine": { "type": "string" },
                    "socket_path": { "type": "string" },
                    "herdr_machine": { "type": "string" },
                    "expected_rv": { "type": "integer", "minimum": 0 }
                },
                "required": ["label"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_hc_connection_remove",
            "Remove a registered Herdr (hc) connection profile (POST /v1/hc/connections/remove).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "expected_rv": { "type": "integer", "minimum": 0 }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        ),
    ]
}
