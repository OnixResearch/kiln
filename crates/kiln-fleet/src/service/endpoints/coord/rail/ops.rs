//! Merge-train pause, resume, reorder, and batch flush endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeTrainReorderBody {
    pr_number: u64,
    new_position: usize,
    #[serde(default = "crate::runtime::default_none")]
    actor: Option<String>,
}

fn emit_state_hook(
    hooks: &[crate::config::MergeTrainHookConfig],
    status: &kiln_review_core::merge_train::MergeTrainStatus,
    kind: kiln_review_core::merge_train::MergeTrainEventKind,
    actor: &str,
    reason: Option<&str>,
    now_ms: u64,
) {
    if hooks.is_empty() {
        return;
    }
    let repo = status.repository.clone().unwrap_or_default();
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kind,
        repo,
        status.target_branch.clone(),
        now_ms,
    )
    .with_actor(actor.to_owned());
    if let Some(reason) = reason
        && !reason.is_empty()
    {
        event = event.with_details(reason.to_owned());
    }
    if let Some(base_sha) = &status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    crate::merge_train::dispatch_merge_train_event(hooks, &event);
}

fn emit_flushed_hook(
    hooks: &[crate::config::MergeTrainHookConfig],
    status: &kiln_review_core::merge_train::MergeTrainStatus,
    batch: &kiln_review_core::merge_train::MergeTrainBatch,
    actor: &str,
    now_ms: u64,
) {
    if hooks.is_empty() {
        return;
    }
    let mut event = kiln_review_core::merge_train::MergeTrainEvent::new(
        kiln_review_core::merge_train::MergeTrainEventKind::BatchPlanned,
        batch.repository.clone(),
        batch.target_branch.clone(),
        now_ms,
    )
    .with_batch_id(batch.batch_id.clone())
    .with_pr_numbers(batch.pr_numbers())
    .with_actor(actor.to_owned())
    .with_details(format!(
        "operator flushed batch of {} PR(s)",
        batch.entries.len()
    ));
    if !batch.base_sha.is_empty() {
        event = event.with_base_sha(batch.base_sha.clone());
    } else if let Some(base_sha) = &status.target_base_sha {
        event = event.with_base_sha(base_sha.clone());
    }
    crate::merge_train::dispatch_merge_train_event(hooks, &event);
}

fn resolve_flush_actor(
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    explicit: Option<&str>,
) -> Result<String, crate::gateway::core::ReplyErr> {
    let fallback;
    let raw_actor = match explicit {
        Some(value) => Some(value),
        None => {
            fallback = principal.display_name();
            Some(fallback.as_str())
        }
    };
    super::validate_merge_train_actor(raw_actor)
}

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn merge_train_pause(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainPauseRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let reason = match parsed.reason {
            Some(raw) => raw.trim().to_owned(),
            None => String::new(),
        };
        let command = kiln_review_core::merge_train::MergeTrainCommand::Pause {
            actor: actor.clone(),
            reason: reason.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() && self.is_commit_authority() {
            emit_state_hook(
                &self.config.merge_train_hooks,
                &status,
                kiln_review_core::merge_train::MergeTrainEventKind::Paused,
                &actor,
                Some(&reason),
                now_ms,
            );
        }
        crate::log::info(
            "api.merge_train_paused",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "reason": reason,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_resume(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainResumeRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let command = kiln_review_core::merge_train::MergeTrainCommand::Resume {
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty() && self.is_commit_authority() {
            emit_state_hook(
                &self.config.merge_train_hooks,
                &status,
                kiln_review_core::merge_train::MergeTrainEventKind::Resumed,
                &actor,
                None,
                now_ms,
            );
        }
        crate::log::info(
            "api.merge_train_resumed",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_reorder(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: MergeTrainReorderBody = crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let command = kiln_review_core::merge_train::MergeTrainCommand::Reorder {
            pr_number: parsed.pr_number,
            new_position: parsed.new_position,
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        crate::log::info(
            "api.merge_train_reordered",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "new_position": parsed.new_position,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_flush(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let machine = principal.machine.as_str();
        self.operator_or_token(machine)?;
        let parsed = if body.is_empty() {
            kiln_fleet_core::wire_types::MergeTrainFlushRequest { actor: None }
        } else {
            crate::gateway::core::diag::parse_body(body)?
        };
        let actor = resolve_flush_actor(principal, parsed.actor.as_deref())?;
        let command = kiln_review_core::merge_train::MergeTrainCommand::FlushBatch {
            actor: actor.clone(),
            at_ms: now_ms,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        if !self.config.merge_train_hooks.is_empty()
            && self.is_commit_authority()
            && let Some(batch) = &outcome.planned_batch
        {
            emit_flushed_hook(
                &self.config.merge_train_hooks,
                &status,
                batch,
                &actor,
                now_ms,
            );
        }
        crate::log::info(
            "api.merge_train_flushed",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "batch_id": outcome.planned_batch.as_ref().map(|batch| &batch.batch_id),
                "pr_numbers": outcome
                    .planned_batch
                    .as_ref()
                    .map(kiln_review_core::merge_train::MergeTrainBatch::pr_numbers),
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_attach_derivation(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainAttachDerivationRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let derivation = super::into_derivation_ref(parsed.derivation);
        let derivation_blake3 = derivation.derivation_blake3.clone();
        let op_kind = derivation.op_kind.clone();
        let early_cutoff_hit = derivation.early_cutoff_hit;
        let command = kiln_review_core::merge_train::MergeTrainCommand::AttachDerivationRef {
            pr_number: parsed.pr_number,
            derivation,
        };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        crate::log::info(
            "api.merge_train_derivation_attached",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_number": parsed.pr_number,
                "derivation_blake3": derivation_blake3,
                "op_kind": op_kind,
                "early_cutoff_hit": early_cutoff_hit,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }

    pub(in crate::gateway) fn merge_train_record_proof(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator_or_token(machine)?;
        let parsed: kiln_fleet_core::wire_types::MergeTrainRecordProofRequest =
            crate::gateway::core::diag::parse_body(body)?;
        let actor = super::validate_merge_train_actor(parsed.actor.as_deref())?;
        let proof = kiln_review_core::merge_train::CommutativityProof {
            pr_a: parsed.pr_a,
            pr_b: parsed.pr_b,
            base_sha: parsed.base_sha,
            base_tree_blake3: parsed.base_tree_blake3,
            ab_tree_blake3: parsed.ab_tree_blake3,
            ba_tree_blake3: parsed.ba_tree_blake3,
            proof_blake3: parsed.proof_blake3,
            disjoint_paths: parsed.disjoint_paths,
        };
        let pr_a = proof.pr_a;
        let pr_b = proof.pr_b;
        let base_sha = proof.base_sha.clone();
        let proof_blake3 = proof.proof_blake3.clone();
        let disjoint_paths = proof.disjoint_paths;
        let is_commutative = proof.is_commutative();
        let command =
            kiln_review_core::merge_train::MergeTrainCommand::RecordCommutativityProof { proof };
        let (status, outcome) = self
            .merge_train
            .apply(command, now_ms)
            .map_err(crate::gateway::core::diag::mappers::merge_train_error_response)?;
        crate::log::info(
            "api.merge_train_proof_recorded",
            serde_json::json!({
                "actor": actor,
                "authenticated_as": machine,
                "pr_a": pr_a,
                "pr_b": pr_b,
                "base_sha": base_sha,
                "proof_blake3": proof_blake3,
                "commutative": is_commutative,
                "disjoint_paths": disjoint_paths,
            }),
        );
        Ok(super::merge_train_reply(&actor, machine, &status, &outcome))
    }
}
