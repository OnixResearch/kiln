//! Operational MCP prompt metadata (`prompts/list`, 8 prompts).

pub(super) fn all() -> serde_json::Value {
    let mut list = Vec::with_capacity(8);
    list.extend(batch_a());
    list.extend(batch_b());
    serde_json::Value::Array(list)
}

fn batch_a() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "name": "kiln_claim_and_work",
            "description": "Coordinate safely on a shared repository using Kiln claims, verification, and release/handoff.",
            "arguments": [
                { "name": "scope", "description": "`<owner>/<repo> <path>` scope to claim", "required": true },
                { "name": "purpose", "description": "Short description of the planned edit", "required": true }
            ]
        }),
        serde_json::json!({
            "name": "kiln_cairn_dag_slurm",
            "description": "Sync enrolled Cairn changes, preview the topological DAG, and launch Slurm coding-agent waves.",
            "arguments": [
                { "name": "repository", "description": "Target `<owner>/<repo>`", "required": true },
                { "name": "agent_kind", "description": "Coding agent (`omp`, `claude`, `codex`, `agy`)", "required": false },
                { "name": "partition", "description": "Slurm partition (`batch` or `compute`)", "required": false }
            ]
        }),
        serde_json::json!({
            "name": "kiln_merge_train_triage",
            "description": "Inspect the Merge Train, resolve conflict groups, and manage pause/reorder/flush operations.",
            "arguments": [
                { "name": "repository", "description": "Optional `<owner>/<repo>` focus", "required": false }
            ]
        }),
        serde_json::json!({
            "name": "kiln_swarm_orchestrate",
            "description": "Create and run a Kiln-governed multi-agent swarm with board coordination and verdicts.",
            "arguments": [
                { "name": "title", "description": "Swarm title", "required": true },
                { "name": "scope", "description": "Allowed repository scope", "required": true }
            ]
        }),
    ]
}

fn batch_b() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "name": "kiln_reconcile_fleet",
            "description": "Inspect machine drift, stuck finalizers, and dry-run reconciliation plans before applying remediation.",
            "arguments": [
                { "name": "machine", "description": "Optional target machine label", "required": false }
            ]
        }),
        serde_json::json!({
            "name": "kiln_attempt_handoff",
            "description": "Inspect an active Fleet attempt pane, answer open decisions, and hand off a verified commit.",
            "arguments": [
                { "name": "attempt", "description": "64-hex attempt identity", "required": true }
            ]
        }),
        serde_json::json!({
            "name": "kiln_placement_move",
            "description": "Evaluate placement capabilities and preview/submit workload split, move, or live Cloud Hypervisor guest moves.",
            "arguments": [
                { "name": "kind", "description": "`split`, `move`, or `guest-move`", "required": false }
            ]
        }),
        serde_json::json!({
            "name": "kiln_project_onboard",
            "description": "Enroll a project in Kiln, verify Cairn detection, and run initial Cairn sync.",
            "arguments": [
                { "name": "repository", "description": "Repository `<owner>/<repo>`", "required": true },
                { "name": "checkout", "description": "Local checkout path on the coordinator", "required": false }
            ]
        }),
    ]
}
