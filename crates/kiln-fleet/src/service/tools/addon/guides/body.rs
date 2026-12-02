//! Operational MCP prompt rendering (`prompts/get`).

pub(super) fn build(params: &serde_json::Value) -> Result<serde_json::Value, String> {
    let name = params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .ok_or("prompts/get needs a prompt name")?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));

    let (description, text) = workflow_a(name, &args)
        .or_else(|| workflow_b(name, &args))
        .ok_or_else(|| format!("unknown prompt {name}"))?;

    Ok(serde_json::json!({
        "description": description,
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

fn workflow_a(name: &str, args: &serde_json::Value) -> Option<(&'static str, String)> {
    match name {
        "kiln_claim_and_work" => {
            let scope = arg_or(args, "scope", "<owner>/<repo> <path>");
            let purpose = arg_or(args, "purpose", "implement requested change");
            Some((
                "Safe Kiln claim-and-edit workflow",
                format!(
                    "1. Call `kiln_claims` to inspect open claims.\n\
                     2. Call `kiln_claim` with scope `{scope}` and purpose `{purpose}` (include an absolute RFC 3339 UTC `eta:`).\n\
                     3. Keep edits within the claimed scope; use `kiln_claim_widen` or `kiln_claim_narrow` if scope changes.\n\
                     4. Run tests and verify cleanly, then call `kiln_handoff` (if dispatched) or `kiln_release`."
                ),
            ))
        }
        "kiln_cairn_dag_slurm" => {
            let repo = arg_or(args, "repository", "onixresearch/kiln");
            let agent = arg_or(args, "agent_kind", "omp");
            let partition = arg_or(args, "partition", "batch");
            Some((
                "Cairn DAG Slurm agent wave workflow",
                format!(
                    "1. Call `kiln_projects_sync_cairns` for `{repo}` to import active Cairn changes.\n\
                     2. Call `kiln_cairn_changes` (`repository: \"{repo}\"`) and `kiln_slurm_status` to verify node capacity.\n\
                     3. Call `kiln_slurm_cairn_dag_launch` with `repository: \"{repo}\"`, `agent_kind: \"{agent}\"`, `partition: \"{partition}\"`, `dry_run: true` to inspect topological waves.\n\
                     4. Re-invoke with `dry_run: false` to submit `sbatch` jobs with `--dependency=afterok`, then monitor via `kiln_slurm_job_get`."
                ),
            ))
        }
        "kiln_merge_train_triage" => {
            let repo = arg_or(args, "repository", "all repositories");
            Some((
                "Merge Train triage workflow",
                format!(
                    "1. Call `kiln_merge_train_status` to inspect queued PRs and conflict groups for {repo}.\n\
                     2. Use `kiln_merge_train_reorder`, `kiln_merge_train_dequeue`, `kiln_merge_train_pause`, or `kiln_merge_train_resume` as needed.\n\
                     3. Verify `kiln_approvals` for any external PRs awaiting candidate-bound approval (`kiln_approve_pr`)."
                ),
            ))
        }
        "kiln_swarm_orchestrate" => {
            let title = arg_or(args, "title", "Feature implementation swarm");
            let scope = arg_or(args, "scope", "onixresearch/kiln .");
            Some((
                "Kiln-governed swarm orchestration workflow",
                format!(
                    "1. Call `kiln_swarm_create` (`title: \"{title}\"`, `allowed_scopes: [\"{scope}\"]`).\n\
                     2. Spawn author and verifier roles via `kiln_swarm_spawn`.\n\
                     3. Coordinate on the board using `kiln_swarm_post` / `kiln_swarm_read` and inspect lineage via `kiln_swarm_graph`.\n\
                     4. Record verifier outcomes via `kiln_swarm_verdict` and monitor stalls with `kiln_swarm_watchdog`."
                ),
            ))
        }
        _ => None,
    }
}

fn workflow_b(name: &str, args: &serde_json::Value) -> Option<(&'static str, String)> {
    match name {
        "kiln_reconcile_fleet" => {
            let machine = arg_or(args, "machine", "all hosts");
            Some((
                "Fleet drift & finalizer reconciliation workflow",
                format!(
                    "1. Inspect `kiln_drift`, `kiln_finalizers`, and `kiln_reconcile_plan` (focus: {machine}).\n\
                     2. Use `kiln_remediate_plan` before `kiln_remediate_apply` for failing builds or hosts.\n\
                     3. Respect `kiln_disruption_budgets` before calling `kiln_machine_pause`, `kiln_machine_drain`, or `kiln_finalizer_force_clear`."
                ),
            ))
        }
        "kiln_attempt_handoff" => {
            let attempt = arg_or(args, "attempt", "<64-hex-attempt-id>");
            Some((
                "Attempt inspection and handoff workflow",
                format!(
                    "1. Call `kiln_attempts` and `kiln_attempt_pane` for attempt `{attempt}`.\n\
                     2. Check `kiln_decisions` and resolve open questions via `kiln_decision_answer`.\n\
                     3. Steer with `kiln_attempt_prompt` or complete via `kiln_handoff` once verified."
                ),
            ))
        }
        "kiln_placement_move" => {
            let kind = arg_or(args, "kind", "guest-move");
            Some((
                "Workload placement & live migration workflow",
                format!(
                    "1. Call `kiln_placement_capabilities` and `kiln_placement_guest_move_overview`.\n\
                     2. Preview `{kind}` using the corresponding `*_plan` tool before submitting with `*_submit`.\n\
                     3. Track execution via `*_status`."
                ),
            ))
        }
        "kiln_project_onboard" => {
            let repo = arg_or(args, "repository", "<owner>/<repo>");
            let checkout = arg_or(args, "checkout", "<local-checkout-path>");
            Some((
                "Project onboarding workflow",
                format!(
                    "1. Call `kiln_project_enroll` with `repository: \"{repo}\"` and `checkout: \"{checkout}\"`.\n\
                     2. Verify Cairn auto-import results or run `kiln_projects_sync_cairns`.\n\
                     3. Inspect imported changes via `kiln_cairn_changes`."
                ),
            ))
        }
        _ => None,
    }
}
