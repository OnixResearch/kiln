use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::MAX_TOUCHED_PATHS_PER_ENTRY;
use super::batch_id::BatchId;
use super::bisect::bisect_entries_fifo;
use super::cairn_gate::{CairnMergeTrainGateConfig, evaluate_cairn_change_admission};
use super::commutativity::{CommutativityProof, MAX_COMMUTATIVITY_PROOFS, TransformDerivationRef};
use super::conflict::{ConflictLocation, ConflictTriage, classify_conflicts};
use super::error::MergeTrainError;
use super::events::{MergeTrainEvent, MergeTrainEventKind};
use super::state::MergeTrainState;
use super::types::{
    CommandOutcome, EjectionReason, MergeTrainCommand, MergeTrainEffect, MergeTrainEntry,
};
use super::validation::{validate_actor, validate_ident, validate_reason, validate_repo_path};
use super::vein_gate::{ProofCertVerificationBindings, VeinMergeTrainGateInput};

struct EnqueueArgs {
    pr_number: u64,
    repository: String,
    target_branch: String,
    head_sha: String,
    change_id: Option<String>,
    author: String,
    reviewed: bool,
    last_green_ms: Option<u64>,
    enqueued_at_ms: u64,
}

impl MergeTrainState {
    pub(super) fn apply_in_place(
        &mut self,
        command: MergeTrainCommand,
    ) -> Result<CommandOutcome, MergeTrainError> {
        match command {
            MergeTrainCommand::Enqueue {
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
            } => self.handle_enqueue(EnqueueArgs {
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
            }),
            MergeTrainCommand::PrSynchronized {
                pr_number,
                new_head_sha,
                observed_at_ms,
            } => self.handle_pr_synchronized(pr_number, new_head_sha, observed_at_ms),
            MergeTrainCommand::Dequeue {
                pr_number,
                actor,
                reason,
            } => self.handle_dequeue(pr_number, actor, reason),
            MergeTrainCommand::Pause {
                actor,
                reason,
                at_ms,
            } => self.handle_pause(actor, reason, at_ms),
            MergeTrainCommand::Resume { actor, at_ms } => self.handle_resume(actor, at_ms),
            MergeTrainCommand::Reorder {
                pr_number,
                new_position,
                actor,
                at_ms: _,
            } => self.handle_reorder(pr_number, new_position, actor),
            MergeTrainCommand::TargetMoved {
                target_branch,
                new_base_sha,
                observed_at_ms,
            } => self.handle_target_moved(target_branch, new_base_sha, observed_at_ms),
            MergeTrainCommand::FlushBatch { actor, at_ms } => self.handle_flush_batch(actor, at_ms),
            MergeTrainCommand::Tick { now_ms } => {
                if let Some((batch, effects)) = self.plan_next_batch(now_ms, false)? {
                    Ok(CommandOutcome {
                        effects,
                        queue_position: None,
                        planned_batch: Some(batch),
                    })
                } else {
                    Ok(CommandOutcome::default())
                }
            }
            MergeTrainCommand::RecordBatchCiResult(result) => {
                let effects = self.record_batch_ci_result_in_place(result)?;
                let planned_batch = self.active_batch.clone();
                Ok(CommandOutcome {
                    effects,
                    queue_position: None,
                    planned_batch,
                })
            }
            MergeTrainCommand::ReportBatchConflicts {
                batch_id,
                pr_number,
                locations,
                observed_at_ms,
            } => {
                self.handle_report_batch_conflicts(batch_id, pr_number, &locations, observed_at_ms)
            }
            MergeTrainCommand::SetTouchedPaths {
                pr_number,
                touched_paths,
            } => self.handle_set_touched_paths(pr_number, touched_paths),
            MergeTrainCommand::AttachDerivationRef {
                pr_number,
                derivation,
            } => self.handle_attach_derivation_ref(pr_number, derivation),
            MergeTrainCommand::RecordCommutativityProof { proof } => {
                self.handle_record_commutativity_proof(proof)
            }
            MergeTrainCommand::EnqueueWithVeinGate {
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
                vein_gate_input,
                vein_gate_bindings,
            } => {
                self.enforce_vein_gate_admission(
                    pr_number,
                    &head_sha,
                    &vein_gate_input,
                    &vein_gate_bindings,
                )?;
                self.handle_enqueue_core(EnqueueArgs {
                    pr_number,
                    repository,
                    target_branch,
                    head_sha,
                    change_id,
                    author,
                    reviewed,
                    last_green_ms,
                    enqueued_at_ms,
                })
            }
            MergeTrainCommand::EnqueueWithCairnGate {
                pr_number,
                repository,
                target_branch,
                head_sha,
                change_id,
                author,
                reviewed,
                last_green_ms,
                enqueued_at_ms,
                cairn_gate_verdict,
            } => {
                let effective_cfg = self
                    .policy
                    .cairn_gate
                    .clone()
                    .unwrap_or_else(CairnMergeTrainGateConfig::strict);
                evaluate_cairn_change_admission(
                    pr_number,
                    change_id.as_deref(),
                    Some(&cairn_gate_verdict),
                    &effective_cfg,
                )?;
                self.handle_enqueue_core(EnqueueArgs {
                    pr_number,
                    repository,
                    target_branch,
                    head_sha,
                    change_id,
                    author,
                    reviewed,
                    last_green_ms,
                    enqueued_at_ms,
                })
            }
        }
    }

    fn enforce_vein_gate_admission(
        &self,
        pr_number: u64,
        head_sha: &str,
        vein_gate_input: &VeinMergeTrainGateInput,
        vein_gate_bindings: &ProofCertVerificationBindings,
    ) -> Result<(), MergeTrainError> {
        if vein_gate_input.pr_number != pr_number {
            return Err(MergeTrainError::InvalidInput {
                field: "vein_gate_input.pr_number".to_string(),
                reason: format!(
                    "vein gate input pr_number {} does not match enqueue pr_number {pr_number}",
                    vein_gate_input.pr_number
                ),
            });
        }
        if vein_gate_input.head_sha != head_sha {
            return Err(MergeTrainError::InvalidInput {
                field: "vein_gate_input.head_sha".to_string(),
                reason: format!(
                    "vein gate input head_sha '{}' does not match enqueue head_sha '{head_sha}'",
                    vein_gate_input.head_sha
                ),
            });
        }
        let verdict = self.evaluate_vein_gate_with_bindings(vein_gate_input, vein_gate_bindings);
        if !verdict.admitted {
            let summary = verdict
                .rejections
                .first()
                .map(ToString::to_string)
                .unwrap_or_else(|| "vein merge-train gate rejected PR".to_string());
            return Err(MergeTrainError::VeinGateRejected {
                pr_number,
                gate_digest: verdict.gate_digest,
                rejection_count: verdict.rejections.len(),
                summary,
            });
        }
        Ok(())
    }

    fn handle_enqueue(&mut self, args: EnqueueArgs) -> Result<CommandOutcome, MergeTrainError> {
        if let Some(ref gate_cfg) = self.policy.vein_gate
            && gate_cfg.enabled
            && gate_cfg.enforce_on_enqueue
        {
            return Err(MergeTrainError::VeinGateRejected {
                pr_number: args.pr_number,
                gate_digest: String::new(),
                rejection_count: 1,
                summary: "bare Enqueue is rejected while Vein merge-train gate enforcement is enabled; use EnqueueWithVeinGate".to_string(),
            });
        }
        if let Some(ref cairn_cfg) = self.policy.cairn_gate
            && cairn_cfg.enabled
            && cairn_cfg.enforce_on_enqueue
            && (cairn_cfg.require_change_id || args.change_id.is_some())
        {
            return Err(MergeTrainError::CairnGateRejected {
                pr_number: args.pr_number,
                change_id: args.change_id.clone().unwrap_or_default(),
                rejection_count: 1,
                summary: "bare Enqueue is rejected while Cairn merge-train gate enforcement is enabled; use EnqueueWithCairnGate".to_string(),
            });
        }
        self.handle_enqueue_core(args)
    }

    fn handle_enqueue_core(
        &mut self,
        args: EnqueueArgs,
    ) -> Result<CommandOutcome, MergeTrainError> {
        let EnqueueArgs {
            pr_number,
            repository,
            target_branch,
            head_sha,
            change_id,
            author,
            reviewed,
            last_green_ms,
            enqueued_at_ms,
        } = args;
        self.policy.validate()?;
        if pr_number == 0 {
            return Err(MergeTrainError::InvalidInput {
                field: "pr_number".to_string(),
                reason: "pr_number must be greater than zero".to_string(),
            });
        }
        validate_ident("repository", &repository)?;
        validate_ident("head_sha", &head_sha)?;
        validate_ident("author", &author)?;
        if let Some(ref cid) = change_id {
            validate_ident("change_id", cid)?;
        }
        self.policy.check_target_branch(&target_branch)?;
        if target_branch != self.target_branch {
            return Err(MergeTrainError::TargetMismatch {
                expected: self.target_branch.clone(),
                actual: target_branch,
            });
        }
        if let Some(ref existing_repo) = self.repository
            && existing_repo != &repository
        {
            return Err(MergeTrainError::InvalidInput {
                field: "repository".to_string(),
                reason: format!(
                    "repository '{repository}' does not match train repository '{existing_repo}'"
                ),
            });
        }
        if !reviewed {
            return Err(MergeTrainError::NotReviewed { pr_number });
        }
        let green_ms = last_green_ms.ok_or(MergeTrainError::MissingGreenCi { pr_number })?;
        let age_ms = enqueued_at_ms.saturating_sub(green_ms);
        if age_ms > self.policy.green_window_ms {
            return Err(MergeTrainError::StaleGreenCi {
                pr_number,
                age_ms,
                green_window_ms: self.policy.green_window_ms,
            });
        }
        if self.contains_pr(pr_number) {
            return Err(MergeTrainError::DuplicateEntry { pr_number });
        }
        if self.active_entry_count() >= self.policy.max_train_entries {
            return Err(MergeTrainError::QueueFull {
                max_entries: self.policy.max_train_entries,
            });
        }

        if self.repository.is_none() {
            self.repository = Some(repository.clone());
        }

        let event_repo = repository.clone();
        let event_actor = author.clone();

        self.queued.push(MergeTrainEntry {
            pr_number,
            repository,
            target_branch,
            head_sha,
            change_id,
            author,
            reviewed,
            last_green_ms: green_ms,
            enqueued_at_ms,
            touched_paths: Vec::new(),
            fifo_skips: 0,
            derivation: None,
        });
        let position = self.queued.len();
        self.metrics.enqueued_total = self.metrics.enqueued_total.saturating_add(1);

        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::Enqueued,
            event_repo,
            self.target_branch.clone(),
            enqueued_at_ms,
        )
        .with_pr_numbers(vec![pr_number])
        .with_actor(event_actor)
        .with_details(format!("enqueued at position {position}"));
        if let Some(ref base_sha) = self.target_base_sha {
            event = event.with_base_sha(base_sha.clone());
        }
        self.record_event(event);

        Ok(CommandOutcome {
            effects: vec![MergeTrainEffect::CommentPosition {
                pr_number,
                position,
                queue_len: position,
            }],
            queue_position: Some(position),
            planned_batch: None,
        })
    }

    fn handle_pr_synchronized(
        &mut self,
        pr_number: u64,
        new_head_sha: String,
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_ident("new_head_sha", &new_head_sha)?;
        let Some(existing_sha) = self.find_head_sha(pr_number) else {
            return Ok(CommandOutcome::default());
        };
        if existing_sha == new_head_sha {
            return Ok(CommandOutcome::default());
        }

        let reason = format!("PR head SHA changed from {existing_sha} to {new_head_sha}");
        let mut effects =
            self.remove_pr_and_unwind_in_flight(pr_number, "pr_synchronized_head_changed");
        self.metrics.auto_dequeued_sync_total =
            self.metrics.auto_dequeued_sync_total.saturating_add(1);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::AutoDequeued,
                self.event_repository(),
                self.target_branch.clone(),
                observed_at_ms,
            )
            .with_pr_numbers(vec![pr_number])
            .with_details(reason.clone()),
        );
        effects.push(MergeTrainEffect::RemoveMergeTrainLabel { pr_number, reason });

        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch: None,
        })
    }

    fn handle_dequeue(
        &mut self,
        pr_number: u64,
        actor: String,
        reason: String,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        validate_reason(&reason)?;
        if !self.contains_pr(pr_number) {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        }
        let mut effects = self.remove_pr_and_unwind_in_flight(pr_number, "operator_dequeued");
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Dequeued,
                self.event_repository(),
                self.target_branch.clone(),
                0,
            )
            .with_pr_numbers(vec![pr_number])
            .with_actor(actor.clone())
            .with_details(reason.clone()),
        );
        effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
            pr_number,
            reason: format!("dequeued by {actor}: {reason}"),
        });
        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch: None,
        })
    }

    fn handle_pause(
        &mut self,
        actor: String,
        reason: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        validate_reason(&reason)?;
        self.paused = true;
        self.paused_by = Some(actor.clone());
        self.paused_reason = Some(reason.clone());
        self.paused_at_ms = Some(at_ms);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Paused,
                self.event_repository(),
                self.target_branch.clone(),
                at_ms,
            )
            .with_actor(actor)
            .with_details(reason),
        );
        Ok(CommandOutcome::default())
    }

    fn handle_resume(
        &mut self,
        actor: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        self.paused = false;
        self.paused_by = None;
        self.paused_reason = None;
        self.paused_at_ms = None;
        self.last_resumed_by = Some(actor.clone());
        self.last_resumed_at_ms = Some(at_ms);
        self.record_event(
            MergeTrainEvent::new(
                MergeTrainEventKind::Resumed,
                self.event_repository(),
                self.target_branch.clone(),
                at_ms,
            )
            .with_actor(actor),
        );
        Ok(CommandOutcome::default())
    }

    fn handle_reorder(
        &mut self,
        pr_number: u64,
        new_position: usize,
        actor: String,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        if new_position == 0 || new_position > self.queued.len() {
            return Err(MergeTrainError::PositionOutOfRange {
                requested: new_position,
                len: self.queued.len(),
            });
        }
        if let Some(current_idx) = self.queued.iter().position(|e| e.pr_number == pr_number) {
            let entry = self.queued.remove(current_idx);
            self.queued.insert(new_position.saturating_sub(1), entry);
            let queue_len = self.queued.len();
            return Ok(CommandOutcome {
                effects: vec![MergeTrainEffect::CommentPosition {
                    pr_number,
                    position: new_position,
                    queue_len,
                }],
                queue_position: Some(new_position),
                planned_batch: None,
            });
        }
        if let Some(ref batch) = self.active_batch
            && self
                .in_flight_entries()
                .iter()
                .any(|e| e.pr_number == pr_number)
        {
            return Err(MergeTrainError::BatchAlreadyInFlight {
                batch_id: batch.batch_id.clone(),
            });
        }
        Err(MergeTrainError::EntryNotFound { pr_number })
    }

    fn handle_target_moved(
        &mut self,
        target_branch: String,
        new_base_sha: String,
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        self.policy.check_target_branch(&target_branch)?;
        if target_branch != self.target_branch {
            return Err(MergeTrainError::TargetMismatch {
                expected: self.target_branch.clone(),
                actual: target_branch,
            });
        }
        validate_ident("new_base_sha", &new_base_sha)?;

        if self.target_base_sha.as_deref() == Some(new_base_sha.as_str()) {
            return Ok(CommandOutcome::default());
        }

        let previous_base_sha = self.target_base_sha.replace(new_base_sha.clone());
        self.commutativity_proofs.clear();
        let mut effects = Vec::new();
        let had_in_flight = self.active_batch.is_some() || self.bisect.is_some();
        let mut cancelled_batch_id = None;

        if had_in_flight {
            if let Some(batch) = self.active_batch.take() {
                cancelled_batch_id = Some(batch.batch_id.clone());
                effects.push(MergeTrainEffect::CancelBatchCi {
                    batch_id: batch.batch_id,
                    reason: "target_branch_moved".to_string(),
                });
                let restored = if let Some(bisect) = self.bisect.take() {
                    bisect_entries_fifo(bisect)
                } else {
                    batch.entries
                };
                self.prepend_to_queue(restored);
            } else if let Some(bisect) = self.bisect.take() {
                self.prepend_to_queue(bisect_entries_fifo(bisect));
            }
            self.metrics.target_drift_invalidations_total = self
                .metrics
                .target_drift_invalidations_total
                .saturating_add(1);
        }

        let target_details = match previous_base_sha {
            Some(old_sha) if had_in_flight => {
                format!(
                    "target moved from {old_sha} to {new_base_sha} (invalidated in-flight batch)"
                )
            }
            Some(old_sha) => format!("target moved from {old_sha} to {new_base_sha}"),
            None => format!("target base set to {new_base_sha}"),
        };
        let mut target_event = MergeTrainEvent::new(
            MergeTrainEventKind::TargetMoved,
            self.event_repository(),
            self.target_branch.clone(),
            observed_at_ms,
        )
        .with_base_sha(new_base_sha)
        .with_details(target_details);
        if let Some(batch_id) = cancelled_batch_id {
            target_event = target_event.with_batch_id(batch_id);
        }
        self.record_event(target_event);

        let mut planned_batch = None;
        if had_in_flight
            && !self.paused
            && !self.queued.is_empty()
            && let Some((batch, mut plan_effects)) = self.plan_next_batch(observed_at_ms, true)?
        {
            planned_batch = Some(batch);
            effects.append(&mut plan_effects);
        }

        Ok(CommandOutcome {
            effects,
            queue_position: None,
            planned_batch,
        })
    }

    fn handle_flush_batch(
        &mut self,
        actor: String,
        at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        validate_actor(&actor)?;
        if self.paused {
            return Err(MergeTrainError::TrainPaused);
        }
        if let Some(ref batch) = self.active_batch {
            return Err(MergeTrainError::BatchAlreadyInFlight {
                batch_id: batch.batch_id.clone(),
            });
        }
        if let Some((batch, effects)) = self.plan_next_batch(at_ms, true)? {
            if let Some(last) = self.recent_events.last_mut()
                && last.kind == MergeTrainEventKind::BatchPlanned
                && last.batch_id.as_ref() == Some(&batch.batch_id)
            {
                last.actor = Some(actor);
            }
            Ok(CommandOutcome {
                effects,
                queue_position: None,
                planned_batch: Some(batch),
            })
        } else {
            Ok(CommandOutcome::default())
        }
    }

    fn handle_report_batch_conflicts(
        &mut self,
        batch_id: BatchId,
        pr_number: u64,
        locations: &[ConflictLocation],
        observed_at_ms: u64,
    ) -> Result<CommandOutcome, MergeTrainError> {
        let Some(ref batch) = self.active_batch else {
            return Err(MergeTrainError::NoActiveBatch);
        };
        if batch.batch_id != batch_id {
            return Err(MergeTrainError::BatchNotFound { batch_id });
        }
        if !batch.entries.iter().any(|e| e.pr_number == pr_number) {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        }
        let batch_repository = batch.repository.clone();
        let batch_base_sha = batch.base_sha.clone();
        let conflict_iterations = batch.conflict_iterations;

        match classify_conflicts(&self.policy.mechanical_allowlist, locations)? {
            ConflictTriage::Clean => Ok(CommandOutcome::default()),
            ConflictTriage::MechanicalRegenerable {
                regenerator_ids,
                paths,
            } => {
                if conflict_iterations >= self.policy.max_conflict_iterations {
                    self.metrics.logic_kickback_total =
                        self.metrics.logic_kickback_total.saturating_add(1);
                    let details = format!(
                        "exceeded {} mechanical conflict iterations",
                        self.policy.max_conflict_iterations
                    );
                    let mut effects = self.remove_pr_and_unwind_in_flight(
                        pr_number,
                        "mechanical_conflict_iteration_limit_exceeded",
                    );
                    self.record_event(
                        MergeTrainEvent::new(
                            MergeTrainEventKind::CulpritEjected,
                            batch_repository,
                            self.target_branch.clone(),
                            observed_at_ms,
                        )
                        .with_batch_id(batch_id)
                        .with_pr_numbers(vec![pr_number])
                        .with_base_sha(batch_base_sha)
                        .with_conflicts(locations.to_vec())
                        .with_details(details.clone()),
                    );
                    effects.push(MergeTrainEffect::EjectCulprit {
                        pr_number,
                        reason: EjectionReason::ConflictIterationLimitExceeded,
                        details,
                    });
                    effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number,
                        reason: "exceeded mechanical conflict iteration limit".to_string(),
                    });
                    return Ok(CommandOutcome {
                        effects,
                        queue_position: None,
                        planned_batch: None,
                    });
                }

                if let Some(ref mut active) = self.active_batch {
                    active.conflict_iterations = active.conflict_iterations.saturating_add(1);
                }
                self.metrics.mechanical_autofix_total =
                    self.metrics.mechanical_autofix_total.saturating_add(1);
                self.metrics.conflict_iterations_total =
                    self.metrics.conflict_iterations_total.saturating_add(1);

                let regen_list: Vec<&str> = regenerator_ids.iter().map(String::as_str).collect();
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::MechanicalRegenerated,
                        batch_repository,
                        self.target_branch.clone(),
                        observed_at_ms,
                    )
                    .with_batch_id(batch_id.clone())
                    .with_pr_numbers(vec![pr_number])
                    .with_base_sha(batch_base_sha)
                    .with_conflicts(locations.to_vec())
                    .with_details(format!("regenerators: {}", regen_list.join(", "))),
                );

                Ok(CommandOutcome {
                    effects: vec![MergeTrainEffect::RunMechanicalRegenerators {
                        batch_id,
                        regenerator_ids,
                        allowed_paths: paths,
                    }],
                    queue_position: None,
                    planned_batch: None,
                })
            }
            ConflictTriage::LogicKickback { locations } => {
                self.metrics.logic_kickback_total =
                    self.metrics.logic_kickback_total.saturating_add(1);
                let details =
                    "non-mechanical merge conflict requires author resolution".to_string();
                let mut effects =
                    self.remove_pr_and_unwind_in_flight(pr_number, "logic_conflict_kickback");
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::LogicConflictKickback,
                        batch_repository,
                        self.target_branch.clone(),
                        observed_at_ms,
                    )
                    .with_batch_id(batch_id)
                    .with_pr_numbers(vec![pr_number])
                    .with_base_sha(batch_base_sha)
                    .with_conflicts(locations.clone())
                    .with_details(details.clone()),
                );
                effects.push(MergeTrainEffect::KickbackConflict {
                    pr_number,
                    locations,
                    details,
                });
                effects.push(MergeTrainEffect::RemoveMergeTrainLabel {
                    pr_number,
                    reason: "non-mechanical merge conflict".to_string(),
                });
                Ok(CommandOutcome {
                    effects,
                    queue_position: None,
                    planned_batch: None,
                })
            }
        }
    }

    fn handle_set_touched_paths(
        &mut self,
        pr_number: u64,
        touched_paths: Vec<String>,
    ) -> Result<CommandOutcome, MergeTrainError> {
        let Some(entry_idx) = self
            .queued
            .iter()
            .position(|entry| entry.pr_number == pr_number)
        else {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        };
        if touched_paths.len() > MAX_TOUCHED_PATHS_PER_ENTRY {
            return Err(MergeTrainError::InvalidInput {
                field: "touched_paths".to_string(),
                reason: format!(
                    "touched_paths count {} exceeds MAX_TOUCHED_PATHS_PER_ENTRY ({MAX_TOUCHED_PATHS_PER_ENTRY})",
                    touched_paths.len()
                ),
            });
        }

        let mut canonical = BTreeSet::new();
        for path in touched_paths {
            validate_repo_path("touched_paths", &path).map_err(|err| match err {
                MergeTrainError::InvalidPolicy { field, reason } => {
                    MergeTrainError::InvalidInput { field, reason }
                }
                other @ (MergeTrainError::InvalidInput { .. }
                | MergeTrainError::TargetBranchForbidden { .. }
                | MergeTrainError::TargetMismatch { .. }
                | MergeTrainError::NotReviewed { .. }
                | MergeTrainError::MissingGreenCi { .. }
                | MergeTrainError::StaleGreenCi { .. }
                | MergeTrainError::DuplicateEntry { .. }
                | MergeTrainError::QueueFull { .. }
                | MergeTrainError::EntryNotFound { .. }
                | MergeTrainError::PositionOutOfRange { .. }
                | MergeTrainError::EmptyActor
                | MergeTrainError::ReasonTooLong { .. }
                | MergeTrainError::NoActiveBatch
                | MergeTrainError::BatchNotFound { .. }
                | MergeTrainError::BatchAlreadyInFlight { .. }
                | MergeTrainError::StaleBatchBase { .. }
                | MergeTrainError::TrainPaused
                | MergeTrainError::ConflictLimitExceeded { .. }
                | MergeTrainError::InvalidConflictPath { .. }
                | MergeTrainError::VeinGateRejected { .. }
                | MergeTrainError::CairnGateRejected { .. }) => other,
            })?;
            canonical.insert(path);
        }

        if let Some(entry) = self.queued.get_mut(entry_idx) {
            entry.touched_paths = canonical.into_iter().collect();
        }
        self.invalidate_proofs_for_pr(pr_number);
        Ok(CommandOutcome::default())
    }

    fn handle_attach_derivation_ref(
        &mut self,
        pr_number: u64,
        derivation: TransformDerivationRef,
    ) -> Result<CommandOutcome, MergeTrainError> {
        derivation.validate()?;
        let Some(entry) = self
            .queued
            .iter_mut()
            .find(|entry| entry.pr_number == pr_number)
        else {
            return Err(MergeTrainError::EntryNotFound { pr_number });
        };
        entry.derivation = Some(derivation);
        self.invalidate_proofs_for_pr(pr_number);
        Ok(CommandOutcome::default())
    }

    fn handle_record_commutativity_proof(
        &mut self,
        proof: CommutativityProof,
    ) -> Result<CommandOutcome, MergeTrainError> {
        proof.validate()?;
        match self.target_base_sha.as_deref() {
            Some(expected) if expected == proof.base_sha.as_str() => {}
            Some(expected) => {
                return Err(MergeTrainError::StaleBatchBase {
                    expected_base_sha: expected.to_string(),
                    observed_base_sha: proof.base_sha,
                });
            }
            None => {
                return Err(MergeTrainError::InvalidInput {
                    field: "target_base_sha".to_string(),
                    reason: "target base SHA must be known before recording commutativity proofs"
                        .to_string(),
                });
            }
        }
        if !self
            .queued
            .iter()
            .any(|entry| entry.pr_number == proof.pr_a)
        {
            return Err(MergeTrainError::EntryNotFound {
                pr_number: proof.pr_a,
            });
        }
        if !self
            .queued
            .iter()
            .any(|entry| entry.pr_number == proof.pr_b)
        {
            return Err(MergeTrainError::EntryNotFound {
                pr_number: proof.pr_b,
            });
        }

        let canonical_pair = proof.canonical_pair();
        if let Some(existing) = self.commutativity_proofs.iter_mut().find(|existing| {
            existing.base_sha == proof.base_sha && existing.canonical_pair() == canonical_pair
        }) {
            *existing = proof;
            return Ok(CommandOutcome::default());
        }
        if self.commutativity_proofs.len() >= MAX_COMMUTATIVITY_PROOFS {
            return Err(MergeTrainError::InvalidInput {
                field: "commutativity_proofs".to_string(),
                reason: format!(
                    "commutativity proof count reached MAX_COMMUTATIVITY_PROOFS ({MAX_COMMUTATIVITY_PROOFS})"
                ),
            });
        }
        self.commutativity_proofs.push(proof);
        Ok(CommandOutcome::default())
    }
}
