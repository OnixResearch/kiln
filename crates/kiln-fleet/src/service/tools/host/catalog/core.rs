//! Core MCP tool definitions for claims, work, swarms, machines, tokens,
//! approvals, self-healing remediation, live config reload, and autoscaling.

use super::{empty_tool, identity_schema, obj_schema, tool};

pub(super) fn touched_entry() -> serde_json::Value {
    tool(
        "kiln_touched",
        "Report repo-relative files actually touched under a claim (POST /v1/claims/{id}/touched) and optionally update pinned units. Fence is optional when the claim is tracked by this MCP session.",
        obj_schema(
            serde_json::json!({
                "claim": identity_schema(),
                "fence": { "type": "integer", "minimum": 1 },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repo-relative file paths touched under this claim"
                },
                "pinned": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional planned units to pin against auto-narrowing"
                },
            }),
            &["claim", "files"],
        ),
    )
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

fn scale_input_schema() -> serde_json::Value {
    let spec = obj_schema(
        serde_json::json!({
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
        }),
        &[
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
    );
    let observation = obj_schema(
        serde_json::json!({
            "queue_depth": { "type": "integer", "minimum": 0 },
            "active_workers": { "type": "integer", "minimum": 0 },
            "idle_workers": { "type": "integer", "minimum": 0 },
            "draining_workers": { "type": "integer", "minimum": 0 },
            "pressure_permille": { "type": "integer", "minimum": 0, "maximum": 1000 },
            "now_ms": { "type": "integer", "minimum": 0 },
            "last_scale_ms": { "type": ["integer", "null"], "minimum": 0 },
        }),
        &[
            "queue_depth",
            "active_workers",
            "idle_workers",
            "pressure_permille",
        ],
    );
    obj_schema(
        serde_json::json!({ "spec": spec, "observation": observation }),
        &["spec", "observation"],
    )
}

pub(super) fn entries() -> Vec<serde_json::Value> {
    let identity = identity_schema();
    let report = report_schema();
    let scale = scale_input_schema();
    let mut list = Vec::with_capacity(36);

    // Claims
    list.push(empty_tool(
        "kiln_claims",
        "List open fleet claims (GET /v1/claims).",
    ));
    list.push(tool(
        "kiln_claim",
        "Claim one or more scopes before editing (POST /v1/claims). Pass ALL planned units in one call using `scope` (a `<target> <path>` string or array of scopes) or `files` (repo-relative paths with `repo`, snapped to claim units server-side). Repeat `kiln_claim` calls from the same session idempotently widen your existing fence. Whole-repo `.` claims are capped at 20m (1 renewal) and require `force_whole: true` with a non-empty `reason`; prefer narrow units.",
        obj_schema(
            serde_json::json!({
                "scope": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                    ],
                    "description": "One `<target> <path>` scope or an array of scopes on the same target"
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "description": "Repo-relative file paths snapped to claim units server-side"
                },
                "repo": {
                    "type": "string",
                    "description": "`<owner>/<repo>` target when passing `files`"
                },
                "pinned": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Planned-but-untouched units to pin against auto-narrowing"
                },
                "force_whole": {
                    "type": "boolean",
                    "description": "Set true with `reason` when intentionally claiming whole-repo `.`"
                },
                "reason": {
                    "type": "string",
                    "description": "Required justification for whole-repo `.` claims (capped at 20m)"
                },
                "wait_secs": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "description": "Optional bounded wait in seconds (1..=300) on conflict"
                },
                "purpose": { "type": "string", "description": "Why you need the scope" },
                "session": { "type": "string", "description": "Your session id, or your working directory" },
                "lease_minutes": { "type": "integer", "minimum": 1 },
            }),
            &["purpose", "session"],
        ),
    ));
    list.push(tool(
        "kiln_renew",
        "Renew a claim (POST /v1/claims/{id}/renew). Fence is optional when the claim is tracked by this MCP session and stale fences from background renewal are substituted automatically.",
        obj_schema(
            serde_json::json!({
                "claim": identity,
                "fence": { "type": "integer" },
                "lease_minutes": { "type": "integer", "minimum": 1 },
            }),
            &["claim"],
        ),
    ));
    list.push(tool(
        "kiln_release",
        "Release a claim (POST /v1/claims/{id}/release). Fence is optional when the claim is tracked by this MCP session and stale fences from background renewal are substituted automatically.",
        obj_schema(
            serde_json::json!({
                "claim": identity,
                "fence": { "type": "integer" },
                "note": { "type": "string" },
            }),
            &["claim"],
        ),
    ));
    list.push(tool(
        "kiln_renew_session",
        "Batch-renew all live claims belonging to one session (POST /v1/claims/renew-session).",
        obj_schema(
            serde_json::json!({
                "session": { "type": "string", "description": "Session id whose live claims will be renewed" },
                "tool": { "type": "string", "description": "Optional holder tool filter" },
                "lease_minutes": { "type": "integer", "minimum": 1 },
            }),
            &["session"],
        ),
    ));
    if kiln_fleet_core::rpc_registry::lookup_mcp_tool("kiln_touched").is_some() {
        list.push(touched_entry());
    }

    // Work, attempts, handoffs, decisions
    list.push(tool(
        "kiln_work",
        "Ranked ready work and blocked reasons (GET /v1/work). Supports optional `repo`, `actionable_only`, `compact`, `limit` (1..=200), and `offset` parameters for compact paginated queries. Work text comes from issue authors.",
        obj_schema(
            serde_json::json!({
                "repo": {
                    "type": "string",
                    "description": "Filter work items to one `<owner>/<repo>` repository"
                },
                "actionable_only": {
                    "type": "boolean",
                    "description": "When true, exclude deferred, exhausted, blocked, or empty-permitted_paths items"
                },
                "compact": {
                    "type": "boolean",
                    "description": "When true, omit verbose requested_outcome and sources arrays"
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 200,
                    "description": "Maximum number of items to return (1..=200)"
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Zero-based pagination offset"
                }
            }),
            &[],
        ),
    ));
    list.push(empty_tool(
        "kiln_attempts",
        "Implementation attempts and their sessions (GET /v1/attempts).",
    ));
    list.push(tool(
        "kiln_handoff",
        "Hand off your committed attempt branch (POST /v1/attempts/{id}/handoff). Commit first; give the full 40-character commit id.",
        obj_schema(
            serde_json::json!({
                "attempt": identity,
                "fence": { "type": "integer" },
                "commit": { "type": "string" },
            }),
            &["attempt", "fence", "commit"],
        ),
    ));
    list.push(empty_tool(
        "kiln_decisions",
        "Open and answered operator decisions (GET /v1/decisions).",
    ));

    // Scoped swarm runs, boards, verdicts, failover
    list.push(tool(
        "kiln_swarm_create",
        "Create a scoped Kiln swarm run (POST /v1/swarms).",
        obj_schema(
            serde_json::json!({
                "title": { "type": "string" },
                "allowed_scopes": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                "max_concurrency": { "type": "integer", "minimum": 1 },
                "max_repair_rounds": { "type": "integer", "minimum": 1 },
                "budget_ceiling_units": { "type": "integer", "minimum": 1 },
                "stale_after_ms": { "type": "integer", "minimum": 1000 },
            }),
            &["title", "allowed_scopes"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_spawn",
        "Admit and spawn a bounded member in a swarm run (POST /v1/swarms/{id}/members). Verifiers are strictly read-only and authors must stay inside the parent envelope without overlap.",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "name": { "type": "string" },
                "role": { "type": "string", "enum": ["coordinator", "author", "verifier"] },
                "host": { "type": "string" },
                "harness": { "type": "string" },
                "model": { "type": "string" },
                "scope": { "type": "string" },
                "brief": { "type": "string" },
                "requester": { "type": "string" },
                "attempt": identity,
                "claim_identity": identity,
                "claim_fence": { "type": "integer" },
            }),
            &["swarm", "name", "role", "model", "brief"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_post",
        "Append an untrusted data post to a swarm run board (POST /v1/swarms/{id}/board).",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "sender": { "type": "string" },
                "kind": { "type": "string", "enum": ["brief", "status", "handoff", "review", "decision"] },
                "mentions": { "type": "array", "items": { "type": "object" } },
                "body": { "type": "string" },
                "in_reply_to": { "type": "integer", "minimum": 1 },
                "candidate_commit": { "type": "string" },
            }),
            &["swarm", "sender", "kind", "body"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_read",
        "Read swarm run board posts by sequence cursor or exact sequence numbers (GET /v1/swarms/{id}/board).",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "since": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1 },
                "seqs": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
                "member": { "type": "string" },
            }),
            &["swarm"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_verdict",
        "Submit a separated @verifier verdict bound to an exact commit (POST /v1/swarms/{id}/verdicts).",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "verifier": { "type": "string" },
                "author": { "type": "string" },
                "commit": { "type": "string" },
                "verdict": { "type": "string", "enum": ["approve", "request_changes", "blocked"] },
                "findings": { "type": "array", "items": { "type": "string" } },
                "reason": { "type": "string" },
            }),
            &["swarm", "verifier", "author", "commit", "verdict"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_watchdog",
        "Evaluate the deterministic swarm watchdog for wakeups, deadlocks, stale observations, and quota failover candidates (POST /v1/swarms/{id}/watchdog).",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "apply": { "type": "boolean" },
            }),
            &["swarm"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_failover",
        "Fail over a paused_quota swarm member to a replacement model/harness while preserving cursor, checkpoint commit, and attempt lineage (POST /v1/swarms/{id}/failover).",
        obj_schema(
            serde_json::json!({
                "swarm": identity,
                "member": { "type": "string" },
                "replacement_model": { "type": "string" },
                "replacement_harness": { "type": "string" },
                "replacement_host": { "type": "string" },
                "reason": { "type": "string" },
            }),
            &["swarm", "member", "replacement_model"],
        ),
    ));
    list.push(tool(
        "kiln_swarm_status",
        "Inspect one swarm run (GET /v1/swarms/{id}) or list all swarm runs (GET /v1/swarms).",
        obj_schema(serde_json::json!({ "swarm": identity }), &[]),
    ));

    // Drift, machine controls, workload tokens, API tokens, PR approvals
    list.push(empty_tool(
        "kiln_drift",
        "Inspect desired vs observed NixOS machine specs, conditions, and drift classification across the fleet (GET /v1/machines/drift).",
    ));
    list.push(empty_tool(
        "kiln_disruption_budgets",
        "List active Fleet Disruption Budgets protecting host pools (GET /v1/disruption-budgets).",
    ));
    list.push(empty_tool(
        "kiln_finalizers",
        "List attempt lifecycle cleanup finalizers, including stuck cleanup states (GET /v1/finalizers).",
    ));
    list.push(tool(
        "kiln_machine_pause",
        "Pause a machine to block new work placement while honoring Fleet Disruption Budgets (POST /v1/machines/{host}/pause).",
        obj_schema(
            serde_json::json!({
                "machine": { "type": "string", "description": "Machine label" },
                "reason": { "type": "string", "description": "Why the machine is paused" },
                "force": { "type": "boolean" },
            }),
            &["machine", "reason"],
        ),
    ));
    list.push(tool(
        "kiln_machine_resume",
        "Clear a machine pause and resume scheduling (POST /v1/machines/{host}/resume). Refuses degraded machines unless force=true.",
        obj_schema(
            serde_json::json!({
                "machine": { "type": "string", "description": "Machine label" },
                "force": { "type": "boolean" },
            }),
            &["machine"],
        ),
    ));
    list.push(tool(
        "kiln_machine_forget",
        "Forget a retired machine's persisted spec, status, pause, and taint records (POST /v1/machines/{host}/forget). Refuses machines with open claims or active attempts.",
        obj_schema(
            serde_json::json!({
                "machine": { "type": "string", "description": "Machine label" },
            }),
            &["machine"],
        ),
    ));
    list.push(empty_tool(
        "kiln_reconcile_plan",
        "Compute a read-only dry-run fleet drift and finalizer reconciliation plan without mutating claims, pauses, or machine state (GET /v1/reconcile/plan).",
    ));
    list.push(tool(
        "kiln_id_token",
        "Issue a candidate-bound Ed25519 OIDC JWT or UCAN workload identity token (POST /v1/workload-identity/token).",
        obj_schema(
            serde_json::json!({
                "audience": { "type": "string" },
                "format": { "type": "string", "enum": ["oidc_jwt", "ucan"] },
                "repository": { "type": "string" },
                "revision": { "type": "string" },
                "branch": { "type": "string" },
                "candidate_id": { "type": "string" },
                "attempt_id": { "type": "string" },
                "fence": { "type": "integer", "minimum": 1 },
                "is_pull_request": { "type": "boolean" },
                "actor": { "type": "string" },
                "requested_ttl_secs": { "type": "integer", "minimum": 30 },
                "requested_capabilities": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "with": { "type": "string" },
                            "can": { "type": "string" },
                        },
                        "required": ["with", "can"],
                        "additionalProperties": false,
                    },
                },
            }),
            &["audience", "repository", "revision", "branch", "candidate_id"],
        ),
    ));
    list.push(empty_tool(
        "kiln_tokens",
        "List minted fleet API tokens with secrets and digests redacted (GET /v1/tokens).",
    ));
    list.push(tool(
        "kiln_token_create",
        "Mint a scoped, revocable fleet Bearer API token (POST /v1/tokens).",
        obj_schema(
            serde_json::json!({
                "label": { "type": "string" },
                "owner": { "type": "string" },
                "role": { "type": "string", "enum": ["admin", "repo_writer", "pr_author", "read_only"] },
                "allowed_repos": { "type": "array", "items": { "type": "string" } },
                "ttl_secs": { "type": "integer", "minimum": 60 },
            }),
            &["label"],
        ),
    ));
    list.push(tool(
        "kiln_token_revoke",
        "Revoke an existing fleet Bearer API token by id (POST /v1/tokens/{id}/revoke).",
        obj_schema(
            serde_json::json!({
                "token_id": { "type": "string", "description": "API token id" },
            }),
            &["token_id"],
        ),
    ));
    list.push(empty_tool(
        "kiln_approvals",
        "List candidate-bound pull request approval records (GET /v1/approvals).",
    ));
    list.push(tool(
        "kiln_approve_pr",
        "Approve or reject a candidate-bound pull request approval gate, preventing TOCTOU approval across pushed commits (POST /v1/approvals/{id}/approve).",
        obj_schema(
            serde_json::json!({
                "approval_id": { "type": "string" },
                "expected_candidate_id": { "type": "string" },
                "candidate_id": { "type": "string" },
                "approve": { "type": "boolean" },
                "reason": { "type": "string" },
                "repository": { "type": "string" },
                "pull_request_number": { "type": "integer", "minimum": 1 },
                "revision": { "type": "string" },
                "author": { "type": "string" },
                "association": {
                    "type": "string",
                    "enum": [
                        "owner",
                        "member",
                        "collaborator",
                        "contributor",
                        "first_time_contributor",
                        "none",
                    ],
                },
            }),
            &["approval_id"],
        ),
    ));

    // Self-healing remediation, live config reload, autoscaling
    list.push(tool(
        "kiln_remediate_plan",
        "Compute a deterministic self-healing CI/deploy remediation decision and failure fingerprint (POST /v1/remediate/plan).",
        obj_schema(
            serde_json::json!({
                "report": report,
                "policy": { "type": "object" },
                "history": { "type": "array", "items": { "type": "object" } },
            }),
            &["report"],
        ),
    ));
    list.push(tool(
        "kiln_config_reload",
        "Hot-reload fleet policy and per-machine slot overrides without restarting the daemon (POST /v1/config/reload).",
        obj_schema(
            serde_json::json!({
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
            }),
            &[],
        ),
    ));
    list.push(tool(
        "kiln_remediate_apply",
        "Persist and idempotently enqueue a closed-loop self-healing CI/deploy remediation attempt (POST /v1/remediate/apply).",
        obj_schema(
            serde_json::json!({
                "report": report,
                "policy": { "type": "object" },
            }),
            &["report"],
        ),
    ));
    list.push(tool(
        "kiln_scale_plan",
        "Compute a read-only deterministic compute pool autoscaling plan honoring bounds, cooldowns, and hourly budget caps (POST /v1/compute/scale/plan).",
        scale.clone(),
    ));
    list.push(tool(
        "kiln_scale_apply",
        "Plan and apply a compute pool autoscaling action through the configured provisioner (POST /v1/compute/scale/apply).",
        scale,
    ));

    list
}
