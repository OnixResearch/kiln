//! Merge-train status, enqueue, and dequeue endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeTrainEnqueueBody {
    pr_number: u64,
    repository: String,
    #[serde(default = "crate::runtime::default_none")]
    target_branch: Option<String>,
    head_sha: String,
    #[serde(default = "crate::runtime::default_none")]
    change_id: Option<String>,
    author: String,
    #[serde(default = "crate::runtime::default_none")]
    actor: Option<String>,
    #[serde(default = "crate::runtime::default_false", rename = "reviewed")]
    is_reviewed: bool,
    #[serde(default = "crate::runtime::default_none")]
    last_green_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    enqueued_at_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    touched_paths: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    derivation: Option<kiln_fleet_core::wire_types::MergeTrainDerivationInput>,
}

struct EnqueueHookInput<'a> {
    hooks: &'a [crate::config::MergeTrainHookConfig],
    status: &'a kiln_review_core::merge_train::MergeTrainStatus,
    outcome: &'a kiln_review_core::merge_train::CommandOutcome,
    repository: &'a str,
    pr_number: u64,
    actor: &'a str,
    now_ms: u64,
}

fn emit_enqueued_hook(input: &EnqueueHookInput<'_>) {
    if input.hooks.is_empty() {
        return;
    }
    let repo = input
        .status
        .repository
        .clone()
        .unwrap_or_else(|| input.repository.to_owned());
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::Enqueued,
        repo,
        input.status.target_branch.clone(),
        input.now_ms,
    )
    .with_pr_numbers(vec![input.pr_number])
    .with_actor(input.actor.to_owned());
    if let Some(base_sha) = &input.status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    if let Some(position) = input.outcome.queue_position {
        event = event.with_details(format!("enqueued at position {position}"));
    }
    crate::merge_train::dispatch_merge_train_event(input.hooks, &event);
}

struct DequeueHookInput<'a> {
    hooks: &'a [crate::config::MergeTrainHookConfig],
    status: &'a kiln_review_core::merge_train::MergeTrainStatus,
    pr_number: u64,
    actor: &'a str,
    reason: &'a str,
    now_ms: u64,
}

fn emit_dequeued_hook(input: &DequeueHookInput<'_>) {
    if input.hooks.is_empty() {
        return;
    }
    let repo = match &input.status.repository {
        Some(repo) => repo.clone(),
        None => String::new(),
    };
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::Dequeued,
        repo,
        input.status.target_branch.clone(),
        input.now_ms,
    )
    .with_pr_numbers(vec![input.pr_number])
    .with_actor(input.actor.to_owned())
    .with_details(input.reason.to_owned());
    if let Some(base_sha) = &input.status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    crate::merge_train::dispatch_merge_train_event(input.hooks, &event);
}

fn apply_merge_train_enqueue(
    store: &crate::merge_train::MergeTrainStore,
    command: kiln_review_core::merge_train::MergeTrainCommand,
    pr_number: u64,
    touched_paths: Vec<String>,
    derivation: Option<kiln_review_core::merge_train::TransformDerivationRef>,
    now_ms: u64,
) -> Result<
    (
        kiln_review_core::merge_train::MergeTrainStatus,
        kiln_review_core::merge_train::CommandOutcome,
    ),
    crate::gateway::core::ReplyErr,
> {
    if touched_paths.is_empty() && derivation.is_none() {
        return store.apply(command, now_ms).map_err(|error| {
            crate::gateway::core::diag::mappers::merge_train_error_response(error).into()
        });
    }
    let mut commands = Vec::with_capacity(3);
    commands.push(command);
    if !touched_paths.is_empty() {
        commands.push(
            kiln_review_core::merge_train::MergeTrainCommand::SetTouchedPaths {
                pr_number,
                touched_paths,
            },
        );
    }
    if let Some(derivation) = derivation {
        commands.push(
            kiln_review_core::merge_train::MergeTrainCommand::AttachDerivationRef {
                pr_number,
                derivation,
            },
        );
    }
    let (status, outcomes) = store
        .apply_sequence(commands, now_ms)
        .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
    let outcome = outcomes
        .into_iter()
        .next()
        .unwrap_or_else(super::empty_command_outcome);
    Ok((status, outcome))
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn merge_train_status(
        &self,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let (status, updated_ms) =
            self.merge_train
                .status_with_updated_ms(now_ms)
                .map_err(|error| {
                    crate::gateway::core::err_reply(500, "fleet_merge_train_store", error)
                })?;
        let payload = serde_json::json!(status);
        let etag = crate::gateway::core::diag::compute_json_etag("mt", updated_ms, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn merge_train_enqueue(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainEnqueueBody = crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let target_branch = parsed
            .target_branch
            .unwrap_or_else(|| kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned());
        let enqueued_at_ms = parsed.enqueued_at_ms.unwrap_or(now_ms);
        let repository = parsed.repository;
        let enqueue_command = kiln_review_core::merge_train::MergeTrainCommand::Enqueue {
            pr_number: parsed.pr_number,
            repository: repository.clone(),
            target_branch,
            head_sha: parsed.head_sha,
            change_id: parsed.change_id,
            author: parsed.author,
            reviewed: parsed.is_reviewed,
            last_green_ms: parsed.last_green_ms,
            enqueued_at_ms,
        };
        let derivation = parsed.derivation.map(super::into_derivation_ref);
        let (status, outcome) = apply_merge_train_enqueue(
            &self.merge_train,
            enqueue_command,
            parsed.pr_number,
            parsed.touched_paths,
            derivation,
            now_ms,
        )?;
        emit_enqueued_hook(&EnqueueHookInput {
            hooks: &self.config.merge_train_hooks,
            status: &status,
            outcome: &outcome,
            repository: &repository,
            pr_number: parsed.pr_number,
            actor: &actor,
            now_ms,
        });
        crate::log::info(
            "api.merge_train_enqueued",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "position": outcome.queue_position,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_dequeue(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainDequeueRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let reason = parsed
            .reason
            .map(|raw| raw.trim().to_owned())
            .filter(|trimmed| !trimmed.is_empty())
            .unwrap_or_else(|| "operator dequeue".to_owned());
        let command = kiln_review_core::merge_train::MergeTrainCommand::Dequeue {
            pr_number: parsed.pr_number,
            actor: actor.clone(),
            reason: reason.clone(),
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        emit_dequeued_hook(&DequeueHookInput {
            hooks: &self.config.merge_train_hooks,
            status: &status,
            pr_number: parsed.pr_number,
            actor: &actor,
            reason: &reason,
            now_ms,
        });
        crate::log::info(
            "api.merge_train_dequeued",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "reason": reason,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }
}
