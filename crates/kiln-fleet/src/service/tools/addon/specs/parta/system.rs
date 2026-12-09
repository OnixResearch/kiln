//! Observability, machine lifecycle, disruption budget, finalizer, and claim schemas.

pub(super) fn all() -> Vec<serde_json::Value> {
    let mut items = Vec::with_capacity(19);
    items.extend(observability());
    items.extend(machines_a());
    items.extend(machines_b());
    items.extend(budgets_and_finalizers());
    items.extend(claims());
    items
}

fn observability() -> Vec<serde_json::Value> {
    let empty = super::super::empty_schema();
    vec![
        super::super::entry(
            "kiln_health",
            "Health check of the Kiln Fleet coordinator (GET /v1/health).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_snapshot",
            "Fetch complete Kiln Fleet state snapshot (GET /v1/snapshot).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_watch",
            "Fetch monotonic Fleet watch events since a resource version (GET /v1/watch).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "since": { "type": "integer", "minimum": 0 },
                    "wait_ms": { "type": "integer", "minimum": 0 },
                    "repository": { "type": "string" }
                },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_version",
            "Inspect coordinator version and repository metadata (GET /v1/version).",
            serde_json::json!({
                "type": "object",
                "properties": { "repository": { "type": "string" } },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_metrics",
            "Fetch Prometheus exposition metrics from the coordinator (GET /v1/metrics).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_whoami",
            "Inspect caller identity, role, allowed repositories, and capabilities (GET /v1/whoami).",
            empty.clone(),
        ),
        super::super::entry(
            "kiln_repositories",
            "List repositories known to the Fleet coordinator (GET /v1/repositories).",
            empty,
        ),
    ]
}

fn machines_a() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_machines",
            "List Fleet machines with occupancy, health, and pause state (GET /v1/machines).",
            super::super::empty_schema(),
        ),
        super::super::entry(
            "kiln_machine_spec",
            "Update desired NixOS revision/flake spec for a machine (POST /v1/machines/{name}/spec).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "target_rev": { "type": "string" },
                    "target_flake_ref": { "type": "string" },
                    "expected_generation": { "type": "integer", "minimum": 0 },
                    "expected_resource_version": { "type": "integer", "minimum": 0 }
                },
                "required": ["machine", "target_rev", "target_flake_ref"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_status",
            "Report observed machine generation, revision, and conditions (POST /v1/machines/{name}/status).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "observed_rev": { "type": "string" },
                    "observed_generation": { "type": "integer", "minimum": 0 },
                    "system_path": { "type": "string" },
                    "conditions": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["machine", "observed_generation"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn machines_b() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_machine_taints",
            "Set scheduling taints on a machine (POST /v1/machines/{name}/taints).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "taints": { "type": "array", "items": { "type": "object" } },
                    "expected_resource_version": { "type": "integer", "minimum": 0 }
                },
                "required": ["machine", "taints"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_machine_drain",
            "Enable or disable machine draining for new dispatches (POST /v1/machines/{name}/drain).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "machine": { "type": "string" },
                    "draining": { "type": "boolean" },
                    "reason": { "type": "string" },
                    "request_id": { "type": "string" }
                },
                "required": ["machine", "draining"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn budgets_and_finalizers() -> Vec<serde_json::Value> {
    vec![
        super::super::entry(
            "kiln_disruption_budgets_set",
            "Replace Fleet disruption budgets (POST /v1/disruption-budgets).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "disruption_budgets": { "type": "array", "items": { "type": "object" } },
                    "expected_resource_version": { "type": "integer", "minimum": 0 }
                },
                "required": ["disruption_budgets"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_finalizer_confirm",
            "Confirm completion of an attempt cleanup finalizer (POST /v1/finalizers/{id}/confirm).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt_id": { "type": "string" },
                    "key": { "type": "string" }
                },
                "required": ["attempt_id", "key"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_finalizer_force_clear",
            "Force-clear a stuck attempt cleanup finalizer (POST /v1/finalizers/{id}/force-clear).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "attempt_id": { "type": "string" },
                    "key": { "type": "string" },
                    "reason": { "type": "string" }
                },
                "required": ["attempt_id", "key", "reason"],
                "additionalProperties": false
            }),
        ),
    ]
}

fn claims() -> Vec<serde_json::Value> {
    let hex = super::super::hex_schema();
    vec![
        super::super::entry(
            "kiln_claim_widen",
            "Atomically widen an existing claim to a broader scope (POST /v1/claims/{id}/widen).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "claim": hex,
                    "fence": { "type": "integer", "minimum": 0 },
                    "scope": { "type": "string", "description": "New wider `<target> <path>` scope" },
                    "lease_minutes": { "type": "integer", "minimum": 1 },
                    "request_id": { "type": "string" }
                },
                "required": ["claim", "scope"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_claim_narrow",
            "Atomically narrow an existing claim to a tighter scope (POST /v1/claims/{id}/narrow).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "claim": hex,
                    "fence": { "type": "integer", "minimum": 0 },
                    "scope": { "type": "string", "description": "New narrower `<target> <path>` scope" },
                    "request_id": { "type": "string" }
                },
                "required": ["claim", "scope"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_claim_units",
            "Resolve narrow claim units, generated exclusions, and shared-append paths for a repository (GET /v1/claims/units).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "repo": { "type": "string", "description": "Repository `<owner>/<repo>`" },
                    "repository": { "type": "string", "description": "Alias for `repo`" }
                },
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_release_session",
            "Release all live claims belonging to one agent session (POST /v1/claims/release-session).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "Agent session identifier" },
                    "tool": { "type": "string", "description": "Optional tool name filter" },
                    "note": { "type": "string", "description": "Optional release note" },
                    "request_id": { "type": "string" }
                },
                "required": ["session"],
                "additionalProperties": false
            }),
        ),
        super::super::entry(
            "kiln_claims_liveness",
            "Report live PIDs and Rex block IDs on a host to mark or reap orphaned claims (POST /v1/claims/liveness).",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Host name whose live processes/blocks are reported" },
                    "live_pids": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
                    "live_rex_blocks": { "type": "array", "items": { "type": "string" } },
                    "grace_ms": { "type": "integer", "minimum": 0 },
                    "now_ms": { "type": "integer", "minimum": 0 },
                    "request_id": { "type": "string" }
                },
                "additionalProperties": false
            }),
        ),
    ]
}
