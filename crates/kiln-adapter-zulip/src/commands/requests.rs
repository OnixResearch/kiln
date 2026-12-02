//! Pure Kiln Fleet HTTP request planner and concise operator help card.

/// Plan the exact Kiln Fleet HTTP call for an authorized [`super::OperatorCommand`].
#[must_use]
pub fn plan_fleet_action(
    command: &super::model::OperatorCommand,
    actor: &str,
) -> super::model::PlannedFleetAction {
    match command {
        super::model::OperatorCommand::Help => {
            super::model::PlannedFleetAction::DirectReply(concise_help_markdown())
        }
        super::model::OperatorCommand::Health => get_action("/v1/health", "health"),
        super::model::OperatorCommand::Status => get_action("/v1/snapshot", "status"),
        super::model::OperatorCommand::Machines => get_action("/v1/machines", "machines"),
        super::model::OperatorCommand::Claims => get_action("/v1/claims", "claims"),
        super::model::OperatorCommand::Work { repo } => {
            let path_and_query = match repo {
                Some(slug) => format!("/v1/work?repo={}", slug.as_str()),
                None => "/v1/work".to_owned(),
            };
            super::model::PlannedFleetAction::HttpCall {
                method: "GET",
                path_and_query,
                body: None,
                command_kind: "work",
            }
        }
        super::model::OperatorCommand::MergeTrainStatus => {
            get_action("/v1/merge-train/status", "merge-train")
        }
        super::model::OperatorCommand::Swarms => get_action("/v1/swarms", "swarms"),
        super::model::OperatorCommand::Projects => get_action("/v1/projects", "projects"),
        super::model::OperatorCommand::PauseHost { .. }
        | super::model::OperatorCommand::ResumeHost { .. }
        | super::model::OperatorCommand::Claim { .. }
        | super::model::OperatorCommand::Release { .. }
        | super::model::OperatorCommand::AdmitWork { .. } => {
            plan_host_and_work_action(command, actor)
        }
        super::model::OperatorCommand::MergeEnqueue { .. }
        | super::model::OperatorCommand::MergeDequeue { .. }
        | super::model::OperatorCommand::MergePause { .. }
        | super::model::OperatorCommand::MergeResume
        | super::model::OperatorCommand::MergeFlush
        | super::model::OperatorCommand::LaunchCairn { .. } => {
            plan_merge_and_cairn_action(command, actor)
        }
    }
}

fn plan_host_and_work_action(
    command: &super::model::OperatorCommand,
    actor: &str,
) -> super::model::PlannedFleetAction {
    match command {
        super::model::OperatorCommand::PauseHost { host, reason } => {
            let effective_reason = reason
                .clone()
                .unwrap_or_else(|| format!("paused by {actor}"));
            super::model::PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: format!("/v1/machines/{}/pause", host.as_str()),
                body: Some(serde_json::json!({ "reason": effective_reason })),
                command_kind: "pause",
            }
        }
        super::model::OperatorCommand::ResumeHost { host } => {
            super::model::PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: format!("/v1/machines/{}/resume", host.as_str()),
                body: Some(serde_json::json!({})),
                command_kind: "resume",
            }
        }
        super::model::OperatorCommand::Claim {
            scope,
            purpose,
            lease_minutes,
        } => plan_claim_action(scope, purpose, *lease_minutes, actor),
        super::model::OperatorCommand::Release {
            claim_id,
            fence,
            note,
        } => super::model::PlannedFleetAction::ResolveAndReleaseClaim {
            claim_id: claim_id.clone(),
            fence: *fence,
            note: note.clone(),
        },
        super::model::OperatorCommand::AdmitWork { repository, title } => {
            plan_admit_work_action(repository, title, actor)
        }
        super::model::OperatorCommand::Help
        | super::model::OperatorCommand::Health
        | super::model::OperatorCommand::Status
        | super::model::OperatorCommand::Machines
        | super::model::OperatorCommand::Claims
        | super::model::OperatorCommand::Work { .. }
        | super::model::OperatorCommand::MergeTrainStatus
        | super::model::OperatorCommand::Swarms
        | super::model::OperatorCommand::Projects
        | super::model::OperatorCommand::MergeEnqueue { .. }
        | super::model::OperatorCommand::MergeDequeue { .. }
        | super::model::OperatorCommand::MergePause { .. }
        | super::model::OperatorCommand::MergeResume
        | super::model::OperatorCommand::MergeFlush
        | super::model::OperatorCommand::LaunchCairn { .. } => {
            super::model::PlannedFleetAction::DirectReply(concise_help_markdown())
        }
    }
}

fn plan_merge_and_cairn_action(
    command: &super::model::OperatorCommand,
    actor: &str,
) -> super::model::PlannedFleetAction {
    match command {
        super::model::OperatorCommand::MergeEnqueue { .. } => {
            plan_merge_enqueue_action(command, actor)
        }
        super::model::OperatorCommand::MergeDequeue { pr_number, reason } => {
            let req = kiln_fleet_core::wire_types::MergeTrainDequeueRequest {
                pr_number: *pr_number,
                actor: Some(actor.to_owned()),
                reason: reason.clone(),
            };
            post_serialized("/v1/merge-train/dequeue", &req, "merge-dequeue")
        }
        super::model::OperatorCommand::MergePause { reason } => {
            let req = kiln_fleet_core::wire_types::MergeTrainPauseRequest {
                actor: Some(actor.to_owned()),
                reason: reason.clone(),
            };
            post_serialized("/v1/merge-train/pause", &req, "merge-pause")
        }
        super::model::OperatorCommand::MergeResume => {
            let req = kiln_fleet_core::wire_types::MergeTrainResumeRequest {
                actor: Some(actor.to_owned()),
            };
            post_serialized("/v1/merge-train/resume", &req, "merge-resume")
        }
        super::model::OperatorCommand::MergeFlush => {
            let req = kiln_fleet_core::wire_types::MergeTrainFlushRequest {
                actor: Some(actor.to_owned()),
            };
            post_serialized("/v1/merge-train/flush", &req, "merge-flush")
        }
        super::model::OperatorCommand::LaunchCairn {
            repository,
            live,
            agent,
            root,
        } => {
            let req = kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest {
                repository: repository.as_str().to_owned(),
                root_change_id: root.clone(),
                agent_kind: agent.clone(),
                partition: None,
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                dry_run: !live,
            };
            post_serialized("/v1/slurm/cairn-dag/launch", &req, "launch-cairn")
        }
        super::model::OperatorCommand::Help
        | super::model::OperatorCommand::Health
        | super::model::OperatorCommand::Status
        | super::model::OperatorCommand::Machines
        | super::model::OperatorCommand::Claims
        | super::model::OperatorCommand::Work { .. }
        | super::model::OperatorCommand::MergeTrainStatus
        | super::model::OperatorCommand::Swarms
        | super::model::OperatorCommand::Projects
        | super::model::OperatorCommand::PauseHost { .. }
        | super::model::OperatorCommand::ResumeHost { .. }
        | super::model::OperatorCommand::Claim { .. }
        | super::model::OperatorCommand::Release { .. }
        | super::model::OperatorCommand::AdmitWork { .. } => {
            super::model::PlannedFleetAction::DirectReply(concise_help_markdown())
        }
    }
}

fn plan_merge_enqueue_action(
    command: &super::model::OperatorCommand,
    actor: &str,
) -> super::model::PlannedFleetAction {
    let super::model::OperatorCommand::MergeEnqueue {
        pr_number,
        repository,
        head_sha,
        author,
        target_branch,
        reviewed,
    } = command
    else {
        return super::model::PlannedFleetAction::DirectReply(concise_help_markdown());
    };
    let mut body = serde_json::json!({
        "pr_number": pr_number,
        "repository": repository.as_str(),
        "head_sha": head_sha,
        "author": author.as_deref().unwrap_or(actor),
        "actor": actor,
        "reviewed": reviewed,
    });
    if let Some(branch) = target_branch
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("target_branch".to_owned(), serde_json::json!(branch));
    }
    super::model::PlannedFleetAction::HttpCall {
        method: "POST",
        path_and_query: "/v1/merge-train/enqueue".to_owned(),
        body: Some(body),
        command_kind: "merge-enqueue",
    }
}

fn get_action(path: &str, command_kind: &'static str) -> super::model::PlannedFleetAction {
    super::model::PlannedFleetAction::HttpCall {
        method: "GET",
        path_and_query: path.to_owned(),
        body: None,
        command_kind,
    }
}

fn post_serialized<T: serde::Serialize>(
    path: &str,
    payload: &T,
    command_kind: &'static str,
) -> super::model::PlannedFleetAction {
    super::model::PlannedFleetAction::HttpCall {
        method: "POST",
        path_and_query: path.to_owned(),
        body: serde_json::to_value(payload).ok(),
        command_kind,
    }
}

fn plan_claim_action(
    scope: &str,
    purpose: &str,
    lease_minutes: Option<u64>,
    actor: &str,
) -> super::model::PlannedFleetAction {
    let mut body = serde_json::json!({
        "scope": scope,
        "tool": "zulip-bridge",
        "session": actor,
        "purpose": purpose,
    });
    if let Some(mins) = lease_minutes
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("lease_minutes".to_owned(), serde_json::json!(mins));
    }
    super::model::PlannedFleetAction::HttpCall {
        method: "POST",
        path_and_query: "/v1/claims".to_owned(),
        body: Some(body),
        command_kind: "claim",
    }
}

fn plan_admit_work_action(
    repository: &kiln_fleet_core::wire_types::RepoSlug,
    title: &str,
    actor: &str,
) -> super::model::PlannedFleetAction {
    let req = kiln_fleet_core::wire_types::WorkAdmitRequest {
        repository: repository.clone(),
        title: title.to_owned(),
        requested_outcome: format!("Requested via Zulip by {actor}: {title}"),
        priority: kiln_fleet_core::wire_types::WorkPriority::default_operator(),
        permitted_paths: Vec::new(),
        interactive: true,
        budget_attempts: kiln_fleet_core::wire_types::AttemptBudget::default_operator(),
        tenant: None,
    };
    post_serialized("/v1/work/admit", &req, "admit")
}

/// Concise Markdown help card for malformed or `/kiln help` messages.
#[must_use]
pub fn concise_help_markdown() -> String {
    [
        "**Kiln Zulip Commands** (`/kiln` or `@kiln`)",
        "- Read: `health`, `status`, `machines`, `claims`, `work [owner/repo]`, `merge-train`, `swarms`, `projects`",
        "- Admin: `pause <host> [reason]`, `resume <host>`, `claim <scope> <purpose>`, `release <claim_id> [--fence N] [note]`, `admit <owner/repo> <title>`, `merge enqueue|dequeue|pause|resume|flush`, `launch-cairn <owner/repo> [--live] [--agent omp|claude|codex|agy] [--root <id>]`",
    ]
    .join("\n")
}
