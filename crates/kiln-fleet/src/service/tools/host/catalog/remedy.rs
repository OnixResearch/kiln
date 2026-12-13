//! Tool definitions for self-healing remediation, live config reload, and autoscaling.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let mut list = Vec::with_capacity(5);
    list.push(remediate_plan_entry());
    list.push(config_reload_entry());
    list.push(remediate_apply_entry());
    list.extend(scale_entries());
    list
}

fn report_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "repository": { "type": "string" },
            "branch": { "type": "string" },
            "revision": { "type": "string" },
            "candidate_id": { "type": "string" },
            "source": { "type": "object" },
            "error_summary": { "type": "string" },
            "log_tail": { "type": "string" },
            "eval_warnings": { "type": "array", "items": { "type": "string" } },
            "reported_ms": { "type": "integer", "minimum": 0 },
        },
        "required": [
            "repository",
            "branch",
            "revision",
            "candidate_id",
            "source",
            "error_summary",
        ],
    })
}

fn remediate_plan_entry() -> serde_json::Value {
    let untrusted = super::super::UNTRUSTED;
    serde_json::json!({
        "name": "kiln_remediate_plan",
        "description": format!("Compute a deterministic self-healing CI/deploy remediation decision and failure fingerprint (POST /v1/remediate/plan). {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "report": report_schema(),
                "policy": { "type": "object" },
                "history": { "type": "array", "items": { "type": "object" } },
            },
            "required": ["report"],
            "additionalProperties": false,
        },
    })
}

fn config_reload_entry() -> serde_json::Value {
    let untrusted = super::super::UNTRUSTED;
    serde_json::json!({
        "name": "kiln_config_reload",
        "description": format!("Hot-reload fleet policy and per-machine slot overrides without restarting the daemon (POST /v1/config/reload). {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "reload_from_disk": { "type": "boolean" },
                "machine_slots": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "machine": { "type": "string" },
                            "max_slots": { "type": "integer", "minimum": 0 },
                        },
                        "required": ["machine", "max_slots"],
                        "additionalProperties": false,
                    },
                },
                "autonomous_reconcile": { "type": "boolean" },
                "auto_remediate": { "type": "boolean" },
                "autonomous_rollout_enabled": { "type": "boolean" },
                "autonomous_rollout_checkout": { "type": ["string", "null"] },
                "speculative_admission_mode": {
                    "type": "string",
                    "enum": ["dry_run_plan_only", "admit_to_fleet_work"],
                },
                "tick_ms": { "type": "integer", "minimum": 1000 },
                "workload_identity_audiences": {
                    "type": "array",
                    "items": { "type": "string" },
                },
            },
            "additionalProperties": false,
        },
    })
}

fn remediate_apply_entry() -> serde_json::Value {
    let untrusted = super::super::UNTRUSTED;
    serde_json::json!({
        "name": "kiln_remediate_apply",
        "description": format!("Persist and idempotently enqueue a closed-loop self-healing CI/deploy remediation attempt (POST /v1/remediate/apply). {untrusted}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "report": report_schema(),
                "policy": { "type": "object" },
            },
            "required": ["report"],
            "additionalProperties": false,
        },
    })
}

fn scale_spec_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "pool_id": { "type": "string" },
            "provider": {
                "type": "string",
                "enum": ["micro_vm_pool", "cloud_api", "bare_metal_wake", "slurm", "dry_run"],
            },
            "min_workers": { "type": "integer", "minimum": 0 },
            "max_workers": { "type": "integer", "minimum": 0 },
            "target_queue_per_worker": { "type": "integer", "minimum": 1 },
            "scale_up_cooldown_ms": { "type": "integer", "minimum": 10_000 },
            "scale_down_cooldown_ms": { "type": "integer", "minimum": 10_000 },
            "max_scale_step": { "type": "integer", "minimum": 1 },
            "unit_cost_cents_per_hour": { "type": "integer", "minimum": 0 },
            "max_hourly_budget_cents": { "type": "integer", "minimum": 0 },
        },
        "required": [
            "pool_id",
            "provider",
            "min_workers",
            "max_workers",
            "target_queue_per_worker",
            "scale_up_cooldown_ms",
            "scale_down_cooldown_ms",
            "max_scale_step",
            "unit_cost_cents_per_hour",
            "max_hourly_budget_cents",
        ],
        "additionalProperties": false,
    })
}

fn scale_obs_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "queue_depth": { "type": "integer", "minimum": 0 },
            "active_workers": { "type": "integer", "minimum": 0 },
            "idle_workers": { "type": "integer", "minimum": 0 },
            "draining_workers": { "type": "integer", "minimum": 0 },
            "pressure_permille": { "type": "integer", "minimum": 0, "maximum": 1000 },
            "now_ms": { "type": "integer", "minimum": 0 },
            "last_scale_ms": { "type": ["integer", "null"], "minimum": 0 },
        },
        "required": [
            "queue_depth",
            "active_workers",
            "idle_workers",
            "pressure_permille",
        ],
        "additionalProperties": false,
    })
}

fn scale_entries() -> Vec<serde_json::Value> {
    let untrusted = super::super::UNTRUSTED;
    let scale_input_schema = serde_json::json!({
        "type": "object",
        "properties": {
            "spec": scale_spec_schema(),
            "observation": scale_obs_schema(),
        },
        "required": ["spec", "observation"],
        "additionalProperties": false,
    });
    super::json_array_items(serde_json::json!([
        {
            "name": "kiln_scale_plan",
            "description": format!("Compute a read-only deterministic compute pool autoscaling plan honoring bounds, cooldowns, and hourly budget caps (POST /v1/compute/scale/plan). {untrusted}"),
            "inputSchema": scale_input_schema,
        },
        {
            "name": "kiln_scale_apply",
            "description": format!("Plan and apply a compute pool autoscaling action through the configured provisioner (POST /v1/compute/scale/apply). {untrusted}"),
            "inputSchema": scale_input_schema,
        },
    ]))
}
