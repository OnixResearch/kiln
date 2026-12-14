//! Operational MCP prompt rendering (`prompts/get`).

struct PromptGuide {
    name: &'static str,
    description: &'static str,
    defaults: &'static [(&'static str, &'static str)],
    template: &'static str,
}

const GUIDES: &[PromptGuide] = &[
    PromptGuide {
        name: "kiln_claim_and_work",
        description: "Safe Kiln claim-and-edit workflow",
        defaults: &[
            ("scope", "<owner>/<repo> <path>"),
            ("purpose", "implement requested change"),
        ],
        template: "1. Call `kiln_claims` to inspect open claims.\n\
                   2. Call `kiln_claim` with scope `{scope}` and purpose `{purpose}` (include an absolute RFC 3339 UTC `eta:`).\n\
                   3. Keep edits within the claimed scope; use `kiln_claim_widen` or `kiln_claim_narrow` if scope changes.\n\
                   4. Run tests and verify cleanly, then call `kiln_handoff` (if dispatched) or `kiln_release`.",
    },
    PromptGuide {
        name: "kiln_cairn_dag_slurm",
        description: "Cairn DAG Slurm agent wave workflow",
        defaults: &[
            ("repository", "onixresearch/kiln"),
            ("agent_kind", "omp"),
            ("partition", "batch"),
        ],
        template: "1. Call `kiln_projects_sync_cairns` for `{repository}` to import active Cairn changes.\n\
                   2. Call `kiln_cairn_changes` (`repository: \"{repository}\"`) and `kiln_slurm_status` to verify node capacity.\n\
                   3. Call `kiln_slurm_cairn_dag_launch` with `repository: \"{repository}\"`, `agent_kind: \"{agent_kind}\"`, `partition: \"{partition}\"`, `dry_run: true` to inspect topological waves.\n\
                   4. Re-invoke with `dry_run: false` to submit `sbatch` jobs with `--dependency=afterok`, then monitor via `kiln_slurm_job_get`.",
    },
    PromptGuide {
        name: "kiln_merge_train_triage",
        description: "Merge Train triage workflow",
        defaults: &[("repository", "all repositories")],
        template: "1. Call `kiln_merge_train_status` to inspect queued PRs and conflict groups for {repository}.\n\
                   2. Use `kiln_merge_train_reorder`, `kiln_merge_train_dequeue`, `kiln_merge_train_pause`, or `kiln_merge_train_resume` as needed.\n\
                   3. Verify `kiln_approvals` for any external PRs awaiting candidate-bound approval (`kiln_approve_pr`).",
    },
    PromptGuide {
        name: "kiln_swarm_orchestrate",
        description: "Kiln-governed swarm orchestration workflow",
        defaults: &[
            ("title", "Feature implementation swarm"),
            ("scope", "onixresearch/kiln ."),
        ],
        template: "1. Call `kiln_swarm_create` (`title: \"{title}\"`, `allowed_scopes: [\"{scope}\"]`).\n\
                   2. Spawn author and verifier roles via `kiln_swarm_spawn`.\n\
                   3. Coordinate on the board using `kiln_swarm_post` / `kiln_swarm_read` and inspect lineage via `kiln_swarm_graph`.\n\
                   4. Record verifier outcomes via `kiln_swarm_verdict` and monitor stalls with `kiln_swarm_watchdog`.",
    },
    PromptGuide {
        name: "kiln_reconcile_fleet",
        description: "Fleet drift & finalizer reconciliation workflow",
        defaults: &[("machine", "all hosts")],
        template: "1. Inspect `kiln_drift`, `kiln_finalizers`, and `kiln_reconcile_plan` (focus: {machine}).\n\
                   2. Use `kiln_remediate_plan` before `kiln_remediate_apply` for failing builds or hosts.\n\
                   3. Respect `kiln_disruption_budgets` before calling `kiln_machine_pause`, `kiln_machine_drain`, or `kiln_finalizer_force_clear`.",
    },
    PromptGuide {
        name: "kiln_attempt_handoff",
        description: "Attempt inspection and handoff workflow",
        defaults: &[("attempt", "<64-hex-attempt-id>")],
        template: "1. Call `kiln_attempts` and `kiln_attempt_pane` for attempt `{attempt}`.\n\
                   2. Check `kiln_decisions` and resolve open questions via `kiln_decision_answer`.\n\
                   3. Steer with `kiln_attempt_prompt` or complete via `kiln_handoff` once verified.",
    },
    PromptGuide {
        name: "kiln_placement_move",
        description: "Workload placement & live migration workflow",
        defaults: &[("kind", "guest-move")],
        template: "1. Call `kiln_placement_capabilities` and `kiln_placement_guest_move_overview`.\n\
                   2. Preview `{kind}` using the corresponding `*_plan` tool before submitting with `*_submit`.\n\
                   3. Track execution via `*_status`.",
    },
    PromptGuide {
        name: "kiln_project_onboard",
        description: "Project onboarding workflow",
        defaults: &[
            ("repository", "<owner>/<repo>"),
            ("checkout", "<local-checkout-path>"),
        ],
        template: "1. Call `kiln_project_enroll` with `repository: \"{repository}\"` and `checkout: \"{checkout}\"`.\n\
                   2. Verify Cairn auto-import results or run `kiln_projects_sync_cairns`.\n\
                   3. Inspect imported changes via `kiln_cairn_changes`.",
    },
];

pub(super) fn build(params: &serde_json::Value) -> Result<serde_json::Value, String> {
    let name = params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .ok_or("prompts/get needs a prompt name")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let guide = GUIDES
        .iter()
        .find(|guide| guide.name == name)
        .ok_or_else(|| format!("unknown prompt {name}"))?;

    let mut text = guide.template.to_owned();
    for &(key, default) in guide.defaults {
        let value = arg_or(&args, key, default);
        text = text.replace(&format!("{{{key}}}"), &value);
    }

    Ok(serde_json::json!({
        "description": guide.description,
        "messages": [
            {
                "role": "user",
                "content": {
                    "type": "text",
                    "text": text,
                }
            }
        ]
    }))
}

fn arg_or(args: &serde_json::Value, key: &str, default: &str) -> String {
    args.get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(default)
        .to_owned()
}
