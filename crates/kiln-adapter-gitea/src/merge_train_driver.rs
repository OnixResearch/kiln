//! End-to-end Gitea + Jujutsu Merge Train orchestration driver.
//!
//! Wires together:
//! 1. Pure `#![no_std]` + `alloc` Merge Train state machine (`kiln_review_core::merge_train`),
//! 2. Explicit mutating Jujutsu staging shell (`kiln_adapter_jj::staging::JjMergeTrainShell`), and
//! 3. Bounded Gitea Merge Train HTTP client (`crate::merge_train::GiteaMergeTrainClient`).
//!
//! Pure helpers validate repository coordinates, translate readiness/conflict facts,
//! and compute excluded bisect slices without I/O. [`GiteaJjMergeTrainDriver`] is a thin
//! imperative shell that executes only the effects authorized by the pure core.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use kiln_adapter_jj::staging::{
    ConflictLocation as JjConflictLocation, JjMergeTrainShell, RegenerationOutcome, StagedPrRef,
    StagedStack,
};
use kiln_forge_shell::webhook::valid_repository_name;
use kiln_provider_api::{PortFailure, PortResult};
use kiln_review_core::merge_train::{
    BatchCiResult, BatchGroupingMode, BatchId, ConflictLocation as CoreConflictLocation,
    ConflictTriage, EjectionReason, MergeTrainBatch, MergeTrainCommand, MergeTrainEffect,
    MergeTrainError, MergeTrainEvent, MergeTrainEventKind, MergeTrainState, classify_conflicts,
};
use serde::{Deserialize, Serialize};

use crate::merge_train::{
    CombinedStatusState, ConflictLocation as GiteaConflictLocation, GiteaMergeTrainClient,
    GiteaPrReadiness, MERGE_TRAIN_LABEL, NEEDS_REBASE_LABEL, PrState, format_needs_rebase_comment,
    format_queue_position_comment,
};
use crate::merge_train_hooks::{HookDeliveryReport, MergeTrainHookDispatcher, MergeTrainHookSink};
use crate::{domain, infrastructure};

/// Maximum UTF-8 byte length for a Gitea repository owner segment.
const MAX_OWNER_BYTES: usize = 100;
/// Hard ceiling on steps allowed in [`GiteaJjMergeTrainDriver::run_until_idle`].
pub const MAX_DRAIN_STEPS: usize = 64;

/// Summary returned by [`GiteaJjMergeTrainDriver::handle_label_enqueue`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EnqueueSummary {
    pub pr_number: u64,
    pub head_sha: String,
    pub base_ref: String,
    pub position: usize,
    pub queue_len: usize,
    pub comment_id: Option<u64>,
    #[serde(default)]
    pub hook_deliveries: Vec<HookDeliveryReport>,
}

/// Summary for one culprit PR ejected during batch processing or bisection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EjectedPrSummary {
    pub pr_number: u64,
    pub reason: EjectionReason,
    pub details: String,
}

/// Outcome of one [`GiteaJjMergeTrainDriver::run_batch_step`] execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum BatchStepOutcome {
    /// No batch was ready to execute (train paused, queue empty, or batch wait not elapsed).
    Idle,
    /// Batch passed CI, fast-forward pushed onto the target branch, and marked PRs manually merged.
    Landed {
        batch_id: BatchId,
        landed_sha: String,
        landed_prs: Vec<u64>,
        ejected: Vec<EjectedPrSummary>,
        next_probe_batch_id: Option<BatchId>,
    },
    /// A non-allowlisted logic conflict kicked the offending PR back with `needs-rebase`.
    LogicConflictKickback {
        batch_id: BatchId,
        pr_number: u64,
        locations: Vec<GiteaConflictLocation>,
        comment_id: u64,
    },
    /// Batch CI failed or mechanical regeneration limit was exceeded; culprit(s) were ejected
    /// and/or binary-split bisection scheduled the next probe.
    BisectOrEjected {
        batch_id: BatchId,
        ejected: Vec<EjectedPrSummary>,
        excluded_from_next_probe: Vec<u64>,
        next_probe_batch_id: Option<BatchId>,
        landed_sha: Option<String>,
        landed_prs: Vec<u64>,
    },
    /// First PR of a failing pair passed individually and is held locally while the second PR
    /// is probed on the same base SHA to distinguish a standalone culprit from an interacting pair.
    PairProbeHeld {
        batch_id: BatchId,
        held_sha: String,
        next_probe_batch_id: Option<BatchId>,
    },
}

/// Full structured summary returned by [`GiteaJjMergeTrainDriver::run_batch_step`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BatchStepSummary {
    pub base_sha: String,
    pub target_moved: bool,
    pub regenerations: Vec<RegenerationOutcome>,
    pub outcome: BatchStepOutcome,
    #[serde(default)]
    pub hook_deliveries: Vec<HookDeliveryReport>,
}

impl BatchStepSummary {
    /// Returns `true` when no batch or bisect probe executed in this step.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self.outcome, BatchStepOutcome::Idle)
    }
}

pub(crate) fn admit_owner_repo(owner: &str, repo: &str, message: &str) -> PortResult<String> {
    let owner_valid = !owner.is_empty()
        && owner.len() <= MAX_OWNER_BYTES
        && !matches!(owner, "." | "..")
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte));
    if !owner_valid || !valid_repository_name(repo) {
        return Err(domain("gitea_merge_train_repo", "repository", message));
    }
    Ok(format!("{owner}/{repo}"))
}

/// Pure: validate Gitea `owner` and `repo` coordinates and return `"owner/repo"`.
pub fn admit_driver_coords(owner: &str, repo: &str) -> PortResult<String> {
    admit_owner_repo(
        owner,
        repo,
        "Gitea merge train repository owner or name is invalid",
    )
}

/// Pure: map a [`MergeTrainError`] from `kiln-review-core` into a domain [`PortFailure`].
#[must_use]
pub fn merge_train_error_to_port_failure(error: MergeTrainError) -> PortFailure {
    domain(
        &format!("merge_train_{}", error.code()),
        "merge_train",
        &error.to_string(),
    )
}

/// Pure: extract the oldest green CI status timestamp (in Unix milliseconds) from a
/// [`GiteaPrReadiness`] snapshot, returning `None` unless the combined status is `Success`,
/// at least one status exists, every entry is `Success` with a valid non-negative timestamp,
/// and no timestamp is in the future relative to `now_ms`.
#[must_use]
pub fn extract_last_green_ms(readiness: &GiteaPrReadiness, now_ms: u64) -> Option<u64> {
    if readiness.combined_status.state != CombinedStatusState::Success
        || readiness.combined_status.statuses.is_empty()
    {
        return None;
    }
    let mut oldest_ms: Option<u64> = None;
    for entry in &readiness.combined_status.statuses {
        if entry.state != CombinedStatusState::Success {
            return None;
        }
        let ts_secs = entry.updated_at_unix_secs?;
        let ts_u64 = u64::try_from(ts_secs).ok()?;
        let ts_ms = ts_u64.checked_mul(1_000)?;
        if ts_ms > now_ms {
            return None;
        }
        oldest_ms = Some(match oldest_ms {
            Some(current) => current.min(ts_ms),
            None => ts_ms,
        });
    }
    oldest_ms
}

/// Pure: validate PR lifecycle eligibility and build a [`MergeTrainCommand::Enqueue`] from a
/// [`GiteaPrReadiness`] snapshot.
pub fn build_enqueue_command(
    repository: &str,
    actor: &str,
    readiness: &GiteaPrReadiness,
    now_ms: u64,
) -> PortResult<MergeTrainCommand> {
    if readiness.state != PrState::Open {
        return Err(domain(
            "gitea_merge_train_pr_closed",
            "pr_state",
            "Only open pull requests can enter the merge train",
        ));
    }
    if readiness.draft {
        return Err(domain(
            "gitea_merge_train_pr_draft",
            "draft",
            "Draft pull requests cannot enter the merge train",
        ));
    }
    if readiness.merged {
        return Err(domain(
            "gitea_merge_train_pr_merged",
            "merged",
            "Already-merged pull requests cannot enter the merge train",
        ));
    }
    let last_green_ms = extract_last_green_ms(readiness, now_ms);
    Ok(MergeTrainCommand::Enqueue {
        pr_number: readiness.pr_number,
        repository: repository.to_owned(),
        target_branch: readiness.base_ref.clone(),
        head_sha: readiness.head_sha.clone(),
        change_id: None,
        author: actor.to_owned(),
        reviewed: readiness.approval.is_approved(),
        last_green_ms,
        enqueued_at_ms: now_ms,
    })
}

/// Pure: convert [`JjConflictLocation`] entries returned by `jj` into core
/// [`CoreConflictLocation`] entries for [`classify_conflicts`].
#[must_use]
pub fn jj_conflicts_to_core(locations: &[JjConflictLocation]) -> Vec<CoreConflictLocation> {
    locations
        .iter()
        .map(|loc| CoreConflictLocation {
            path: loc.path.clone(),
            line: Some(u32::try_from(loc.line).unwrap_or(u32::MAX).max(1)),
        })
        .collect()
}

/// Pure: convert core [`CoreConflictLocation`] entries into Gitea `file:line`
/// [`GiteaConflictLocation`] entries for [`format_needs_rebase_comment`].
#[must_use]
pub fn core_conflicts_to_gitea(locations: &[CoreConflictLocation]) -> Vec<GiteaConflictLocation> {
    locations
        .iter()
        .map(|loc| GiteaConflictLocation {
            path: loc.path.clone(),
            line: loc.line.unwrap_or(1).max(1),
        })
        .collect()
}

/// Pure: translate a planned [`MergeTrainBatch`] into ordered [`StagedPrRef`] entries for `jj`.
#[must_use]
pub fn batch_to_staged_pr_refs(batch: &MergeTrainBatch) -> Vec<StagedPrRef> {
    batch
        .entries
        .iter()
        .map(|entry| StagedPrRef {
            pr_number: entry.pr_number,
            rev: entry.head_sha.clone(),
        })
        .collect()
}

/// Pure: return the PR numbers present in `failed_batch` that are excluded from `next_probe`.
#[must_use]
pub fn excluded_prs_for_next_probe(
    failed_batch: &MergeTrainBatch,
    next_probe: Option<&MergeTrainBatch>,
) -> Vec<u64> {
    let Some(next) = next_probe else {
        return Vec::new();
    };
    let next_prs: BTreeSet<u64> = next.entries.iter().map(|entry| entry.pr_number).collect();
    failed_batch
        .entries
        .iter()
        .filter(|entry| !next_prs.contains(&entry.pr_number))
        .map(|entry| entry.pr_number)
        .collect()
}

/// Thin imperative driver that connects `kiln-review-core`, `JjMergeTrainShell`, and
/// `GiteaMergeTrainClient` for end-to-end Gitea + `jj` merge train execution.
#[derive(Debug)]
pub struct GiteaJjMergeTrainDriver {
    owner: String,
    repo: String,
    repository: String,
    gitea: GiteaMergeTrainClient,
    jj_shell: JjMergeTrainShell,
    hooks: Option<Arc<dyn MergeTrainHookSink>>,
}

impl GiteaJjMergeTrainDriver {
    /// Construct a validated end-to-end Merge Train driver.
    pub fn new(
        owner: impl Into<String>,
        repo: impl Into<String>,
        gitea: GiteaMergeTrainClient,
        jj_shell: JjMergeTrainShell,
    ) -> PortResult<Self> {
        let owner = owner.into();
        let repo = repo.into();
        let repository = admit_driver_coords(&owner, &repo)?;
        Ok(Self {
            owner,
            repo,
            repository,
            gitea,
            jj_shell,
            hooks: None,
        })
    }

    /// Attach a pluggable [`MergeTrainHookSink`] to receive structured domain events.
    #[must_use]
    pub fn with_hook_sink(mut self, sink: Arc<dyn MergeTrainHookSink>) -> Self {
        self.hooks = Some(sink);
        self
    }

    /// Attach a validated [`MergeTrainHookDispatcher`] for configured command/webhook hooks.
    #[must_use]
    pub fn with_hooks(self, dispatcher: MergeTrainHookDispatcher) -> Self {
        self.with_hook_sink(Arc::new(dispatcher))
    }

    fn emit_hook_event(
        &self,
        event: &MergeTrainEvent,
        deliveries: &mut Vec<HookDeliveryReport>,
    ) -> PortResult<()> {
        if let Some(ref sink) = self.hooks {
            let mut reports = sink.deliver(event)?;
            deliveries.append(&mut reports);
        }
        Ok(())
    }

    /// Repository owner segment.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Repository name segment.
    #[must_use]
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// Canonical `"owner/repo"` repository slug.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Borrow the Gitea merge train client.
    #[must_use]
    pub const fn gitea(&self) -> &GiteaMergeTrainClient {
        &self.gitea
    }

    /// Borrow the Jujutsu merge train staging shell.
    #[must_use]
    pub const fn jj_shell(&self) -> &JjMergeTrainShell {
        &self.jj_shell
    }

    /// Handle a `merge-train` label enqueue event for `pr_number`.
    ///
    /// Fetches live PR readiness from Gitea, verifies open/reviewed/green within
    /// `state.policy.green_window_ms` via [`MergeTrainCommand::Enqueue`], posts the FIFO
    /// queue-position comment emitted by [`MergeTrainEffect::CommentPosition`], and commits
    /// the updated state atomically.
    pub fn handle_label_enqueue(
        &self,
        state: &mut MergeTrainState,
        pr_number: u64,
        actor: &str,
        now_ms: u64,
    ) -> PortResult<EnqueueSummary> {
        let readiness = self
            .gitea
            .fetch_pr_readiness(&self.owner, &self.repo, pr_number)?;
        let command = build_enqueue_command(&self.repository, actor, &readiness, now_ms)?;
        let (mut next_state, outcome) = state
            .transition(command)
            .map_err(merge_train_error_to_port_failure)?;

        if matches!(
            next_state.policy.grouping_mode,
            BatchGroupingMode::ConflictAware | BatchGroupingMode::CommutativeParallel
        ) {
            let touched_paths = self
                .gitea
                .fetch_pr_files(&self.owner, &self.repo, pr_number)?;
            let _ = next_state
                .apply(MergeTrainCommand::SetTouchedPaths {
                    pr_number,
                    touched_paths,
                })
                .map_err(merge_train_error_to_port_failure)?;
        }

        let mut planned_comments: Vec<(u64, String, usize, usize)> = Vec::new();
        for effect in &outcome.effects {
            if let MergeTrainEffect::CommentPosition {
                pr_number: effect_pr,
                position,
                queue_len,
            } = effect
            {
                let body = format_queue_position_comment(
                    *effect_pr,
                    &readiness.head_sha,
                    &readiness.base_ref,
                    *position,
                    *queue_len,
                )?;
                planned_comments.push((*effect_pr, body, *position, *queue_len));
            }
        }

        let mut last_comment_id = None;
        let mut final_position = outcome.queue_position.unwrap_or(1);
        let mut final_queue_len = next_state.queued.len();
        for (effect_pr, body, position, queue_len) in planned_comments {
            let posted = self
                .gitea
                .post_pr_comment(&self.owner, &self.repo, effect_pr, &body)?;
            last_comment_id = Some(posted.comment_id);
            final_position = position;
            final_queue_len = queue_len;
        }

        *state = next_state;

        let mut hook_deliveries = Vec::new();
        let mut enqueued_event = MergeTrainEvent::new(
            MergeTrainEventKind::Enqueued,
            self.repository.clone(),
            readiness.base_ref.clone(),
            now_ms,
        )
        .with_pr_numbers(vec![pr_number])
        .with_actor(actor)
        .with_details(format!(
            "PR #{pr_number} queued at FIFO position {final_position}/{final_queue_len}"
        ));
        if let Some(ref base_sha) = state.target_base_sha {
            enqueued_event = enqueued_event.with_base_sha(base_sha.clone());
        }
        self.emit_hook_event(&enqueued_event, &mut hook_deliveries)?;

        Ok(EnqueueSummary {
            pr_number,
            head_sha: readiness.head_sha,
            base_ref: readiness.base_ref,
            position: final_position,
            queue_len: final_queue_len,
            comment_id: last_comment_id,
            hook_deliveries,
        })
    }

    /// Execute one merge-train batch or bisection-probe step.
    ///
    /// 1. Fetches the latest target branch base SHA via `jj_shell.fetch_and_reset_base()` and
    ///    applies [`MergeTrainCommand::TargetMoved`] whenever the target moved.
    /// 2. Uses an already-active bisection probe or plans the next batch via
    ///    `state.plan_next_batch(now_ms, flush)`.
    /// 3. Stacks batch PRs linearly via `jj_shell.stack_prs_linearly`.
    /// 4. Inspects and triages conflicts on every stacked PR in FIFO order:
    ///    - `MechanicalRegenerable`: runs configured deterministic regenerators with strict
    ///      allowlist diff verification.
    ///    - `LogicKickback`: reports to core state, ejects the PR in `jj`, removes `merge-train`,
    ///      applies `needs-rebase`, and posts an exact `file:line` kickback comment.
    /// 5. Executes `ci_runner(&workspace_path, &tip_commit_id)` on the conflict-free tip:
    ///    - Pass: transitions core state, executes conditional CAS `fast_forward_push` whenever
    ///      core authorizes [`MergeTrainEffect::FastForwardAndMarkMerged`], and calls
    ///      `gitea.mark_manually_merged` for every landed PR.
    ///    - Fail: records [`BatchCiResult::Failed`] so `BisectState` drives the next binary-split
    ///      probe, dropping excluded/culprit PRs via `jj_shell.eject_culprit` and removing
    ///      `merge-train` from confirmed culprits.
    pub fn run_batch_step(
        &self,
        state: &mut MergeTrainState,
        now_ms: u64,
        flush: bool,
        ci_runner: &dyn Fn(&Path, &str) -> Result<bool, String>,
    ) -> PortResult<BatchStepSummary> {
        if state.target_branch != self.jj_shell.config().target_branch {
            return Err(domain(
                "merge_train_target_branch_mismatch",
                "target_branch",
                "MergeTrainState target branch disagrees with JjMergeTrainShell configuration",
            ));
        }

        let base_sha = self.jj_shell.fetch_and_reset_base()?;
        let previous_base = state.target_base_sha.clone();
        let target_moved = previous_base
            .as_deref()
            .is_some_and(|prev| prev != base_sha.as_str());
        if previous_base.as_deref() != Some(base_sha.as_str()) {
            let _ = state
                .apply(MergeTrainCommand::TargetMoved {
                    target_branch: state.target_branch.clone(),
                    new_base_sha: base_sha.clone(),
                    observed_at_ms: now_ms,
                })
                .map_err(merge_train_error_to_port_failure)?;
        }

        let mut hook_deliveries = Vec::new();
        if target_moved {
            let mut moved_event = MergeTrainEvent::new(
                MergeTrainEventKind::TargetMoved,
                self.repository.clone(),
                state.target_branch.clone(),
                now_ms,
            )
            .with_base_sha(base_sha.clone());
            if let Some(prev) = previous_base.as_deref() {
                moved_event =
                    moved_event.with_details(format!("target moved from {prev} to {base_sha}"));
            }
            self.emit_hook_event(&moved_event, &mut hook_deliveries)?;
        }

        if state.paused {
            return Ok(BatchStepSummary {
                base_sha,
                target_moved,
                regenerations: Vec::new(),
                outcome: BatchStepOutcome::Idle,
                hook_deliveries,
            });
        }

        let batch = if let Some(active) = state.active_batch.clone() {
            active
        } else {
            match state
                .plan_next_batch(now_ms, flush)
                .map_err(merge_train_error_to_port_failure)?
            {
                Some((planned, _effects)) => planned,
                None => {
                    return Ok(BatchStepSummary {
                        base_sha,
                        target_moved,
                        regenerations: Vec::new(),
                        outcome: BatchStepOutcome::Idle,
                        hook_deliveries,
                    });
                }
            }
        };

        let batch_planned_event = MergeTrainEvent::new(
            MergeTrainEventKind::BatchPlanned,
            self.repository.clone(),
            batch.target_branch.clone(),
            now_ms,
        )
        .with_batch_id(batch.batch_id.clone())
        .with_pr_numbers(batch.pr_numbers())
        .with_base_sha(base_sha.clone())
        .with_details(if batch.is_bisect_probe {
            "bisect probe batch started"
        } else {
            "speculative merge train batch started"
        });
        self.emit_hook_event(&batch_planned_event, &mut hook_deliveries)?;

        let pr_refs = batch_to_staged_pr_refs(&batch);
        let stack = self.jj_shell.stack_prs_linearly(&base_sha, &pr_refs)?;

        let mut regenerations = Vec::new();
        for staged in &stack.commits {
            let jj_conflicts = self.jj_shell.inspect_conflicts(&staged.change_id)?;
            let core_conflicts = jj_conflicts_to_core(&jj_conflicts);
            let triage = classify_conflicts(&state.policy.mechanical_allowlist, &core_conflicts)
                .map_err(merge_train_error_to_port_failure)?;

            match triage {
                ConflictTriage::Clean => {}
                ConflictTriage::MechanicalRegenerable { .. } => {
                    let report = state
                        .apply(MergeTrainCommand::ReportBatchConflicts {
                            batch_id: batch.batch_id.clone(),
                            pr_number: staged.pr_number,
                            locations: core_conflicts,
                            observed_at_ms: now_ms,
                        })
                        .map_err(merge_train_error_to_port_failure)?;

                    let mut ejected = Vec::new();
                    for effect in report.effects {
                        match effect {
                            MergeTrainEffect::RunMechanicalRegenerators {
                                regenerator_ids,
                                allowed_paths,
                                ..
                            } => {
                                let regen_ids: Vec<String> = regenerator_ids.into_iter().collect();
                                let allowed_set: BTreeSet<String> =
                                    allowed_paths.into_iter().collect();
                                let outcome = self.jj_shell.apply_mechanical_regenerators(
                                    &staged.change_id,
                                    &regen_ids,
                                    &allowed_set,
                                )?;
                                let regen_event = MergeTrainEvent::new(
                                    MergeTrainEventKind::MechanicalRegenerated,
                                    self.repository.clone(),
                                    batch.target_branch.clone(),
                                    now_ms,
                                )
                                .with_batch_id(batch.batch_id.clone())
                                .with_pr_numbers(vec![staged.pr_number])
                                .with_base_sha(base_sha.clone())
                                .with_details(format!(
                                    "regenerators [{}] updated [{}]",
                                    regen_ids.join(", "),
                                    outcome.modified_paths.join(", ")
                                ));
                                regenerations.push(outcome);
                                self.emit_hook_event(&regen_event, &mut hook_deliveries)?;
                            }
                            MergeTrainEffect::EjectCulprit {
                                pr_number,
                                reason,
                                details,
                            } => {
                                self.eject_stacked_pr(&stack, pr_number)?;
                                ejected.push(EjectedPrSummary {
                                    pr_number,
                                    reason,
                                    details,
                                });
                            }
                            MergeTrainEffect::RemoveMergeTrainLabel { pr_number, .. } => {
                                let _ = self.gitea.remove_pr_label(
                                    &self.owner,
                                    &self.repo,
                                    pr_number,
                                    MERGE_TRAIN_LABEL,
                                )?;
                            }
                            MergeTrainEffect::CancelBatchCi { .. }
                            | MergeTrainEffect::CommentPosition { .. }
                            | MergeTrainEffect::RunBatchCi { .. }
                            | MergeTrainEffect::FastForwardAndMarkMerged { .. }
                            | MergeTrainEffect::KickbackConflict { .. } => {}
                        }
                    }

                    if !ejected.is_empty() {
                        for culprit in &ejected {
                            let ejected_event = MergeTrainEvent::new(
                                MergeTrainEventKind::CulpritEjected,
                                self.repository.clone(),
                                batch.target_branch.clone(),
                                now_ms,
                            )
                            .with_batch_id(batch.batch_id.clone())
                            .with_pr_numbers(vec![culprit.pr_number])
                            .with_base_sha(base_sha.clone())
                            .with_details(culprit.details.clone());
                            self.emit_hook_event(&ejected_event, &mut hook_deliveries)?;
                        }
                        return Ok(BatchStepSummary {
                            base_sha,
                            target_moved,
                            regenerations,
                            outcome: BatchStepOutcome::BisectOrEjected {
                                batch_id: batch.batch_id,
                                ejected,
                                excluded_from_next_probe: Vec::new(),
                                next_probe_batch_id: None,
                                landed_sha: None,
                                landed_prs: Vec::new(),
                            },
                            hook_deliveries,
                        });
                    }
                }
                ConflictTriage::LogicKickback { locations } => {
                    let gitea_conflicts = core_conflicts_to_gitea(&locations);
                    let comment_body = format_needs_rebase_comment(
                        staged.pr_number,
                        &staged.source_commit_id,
                        &batch.target_branch,
                        &gitea_conflicts,
                    )?;
                    let kickback_conflicts = locations.clone();
                    let report = state
                        .apply(MergeTrainCommand::ReportBatchConflicts {
                            batch_id: batch.batch_id.clone(),
                            pr_number: staged.pr_number,
                            locations,
                            observed_at_ms: now_ms,
                        })
                        .map_err(merge_train_error_to_port_failure)?;

                    self.eject_stacked_pr(&stack, staged.pr_number)?;
                    for effect in &report.effects {
                        if let MergeTrainEffect::RemoveMergeTrainLabel { pr_number, .. } = effect {
                            let _ = self.gitea.remove_pr_label(
                                &self.owner,
                                &self.repo,
                                *pr_number,
                                MERGE_TRAIN_LABEL,
                            )?;
                        }
                    }
                    let _ = self.gitea.set_pr_label(
                        &self.owner,
                        &self.repo,
                        staged.pr_number,
                        NEEDS_REBASE_LABEL,
                    )?;
                    let posted = self.gitea.post_pr_comment(
                        &self.owner,
                        &self.repo,
                        staged.pr_number,
                        &comment_body,
                    )?;

                    let kickback_event = MergeTrainEvent::new(
                        MergeTrainEventKind::LogicConflictKickback,
                        self.repository.clone(),
                        batch.target_branch.clone(),
                        now_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(vec![staged.pr_number])
                    .with_base_sha(base_sha.clone())
                    .with_conflicts(kickback_conflicts)
                    .with_details(format!(
                        "PR #{} kicked back with needs-rebase (comment #{})",
                        staged.pr_number, posted.comment_id
                    ));
                    self.emit_hook_event(&kickback_event, &mut hook_deliveries)?;

                    return Ok(BatchStepSummary {
                        base_sha,
                        target_moved,
                        regenerations,
                        outcome: BatchStepOutcome::LogicConflictKickback {
                            batch_id: batch.batch_id,
                            pr_number: staged.pr_number,
                            locations: gitea_conflicts,
                            comment_id: posted.comment_id,
                        },
                        hook_deliveries,
                    });
                }
            }
        }

        // Re-resolve tip by stable change ID so mechanical regeneration rewrites are reflected.
        let resolved_tip = self.jj_shell.resolve_revision(&stack.tip_change_id)?;
        let tip_commit_id = resolved_tip.commit_id;
        let ci_passed =
            ci_runner(&self.jj_shell.config().workspace_path, &tip_commit_id).map_err(|err| {
                infrastructure(
                    "merge_train_ci_runner_failed",
                    &format!("merge train CI runner failed: {err}"),
                )
            })?;

        if ci_passed {
            self.finish_passing_batch(
                state,
                &batch,
                &stack,
                base_sha,
                target_moved,
                regenerations,
                tip_commit_id,
                now_ms,
                hook_deliveries,
            )
        } else {
            self.finish_failing_batch(
                state,
                &batch,
                &stack,
                base_sha,
                target_moved,
                regenerations,
                now_ms,
                hook_deliveries,
            )
        }
    }

    /// Run [`Self::run_batch_step`] in a bounded loop until the train becomes idle or
    /// `max_steps` is reached.
    pub fn run_until_idle(
        &self,
        state: &mut MergeTrainState,
        now_ms: u64,
        flush: bool,
        max_steps: usize,
        ci_runner: &dyn Fn(&Path, &str) -> Result<bool, String>,
    ) -> PortResult<Vec<BatchStepSummary>> {
        if max_steps == 0 || max_steps > MAX_DRAIN_STEPS {
            return Err(domain(
                "merge_train_max_steps_invalid",
                "max_steps",
                "max_steps must be within 1..=MAX_DRAIN_STEPS",
            ));
        }
        let mut steps = Vec::new();
        for _ in 0..max_steps {
            let summary = self.run_batch_step(state, now_ms, flush, ci_runner)?;
            if summary.is_idle() {
                return Ok(steps);
            }
            steps.push(summary);
        }
        Err(domain(
            "merge_train_drain_limit_exceeded",
            "max_steps",
            "merge train did not converge to idle within max_steps",
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_passing_batch(
        &self,
        state: &mut MergeTrainState,
        batch: &MergeTrainBatch,
        stack: &StagedStack,
        base_sha: String,
        target_moved: bool,
        regenerations: Vec<RegenerationOutcome>,
        tip_commit_id: String,
        now_ms: u64,
        mut hook_deliveries: Vec<HookDeliveryReport>,
    ) -> PortResult<BatchStepSummary> {
        let conflict_iterations = state
            .active_batch
            .as_ref()
            .map_or(0, |active| active.conflict_iterations);

        let (next_state, outcome) = state
            .transition(MergeTrainCommand::RecordBatchCiResult(
                BatchCiResult::Passed {
                    batch_id: batch.batch_id.clone(),
                    tested_base_sha: base_sha.clone(),
                    landed_sha: tip_commit_id.clone(),
                    completed_at_ms: now_ms,
                    conflict_iterations,
                },
            ))
            .map_err(merge_train_error_to_port_failure)?;

        let mut fast_forward: Option<(String, String, Vec<u64>)> = None;
        let mut ejected: Vec<EjectedPrSummary> = Vec::new();
        let mut labels_to_remove: Vec<u64> = Vec::new();
        let mut next_probe_batch_id: Option<BatchId> = None;

        for effect in outcome.effects {
            match effect {
                MergeTrainEffect::FastForwardAndMarkMerged {
                    expected_base_sha,
                    landed_sha,
                    pr_numbers,
                    ..
                } => {
                    fast_forward = Some((expected_base_sha, landed_sha, pr_numbers));
                }
                MergeTrainEffect::EjectCulprit {
                    pr_number,
                    reason,
                    details,
                } => {
                    ejected.push(EjectedPrSummary {
                        pr_number,
                        reason,
                        details,
                    });
                }
                MergeTrainEffect::RemoveMergeTrainLabel { pr_number, .. } => {
                    labels_to_remove.push(pr_number);
                }
                MergeTrainEffect::RunBatchCi { batch: next_probe } => {
                    next_probe_batch_id = Some(next_probe.batch_id);
                }
                MergeTrainEffect::CancelBatchCi { .. }
                | MergeTrainEffect::CommentPosition { .. }
                | MergeTrainEffect::RunMechanicalRegenerators { .. }
                | MergeTrainEffect::KickbackConflict { .. } => {}
            }
        }

        if let Some((expected_base_sha, landed_sha, pr_numbers)) = fast_forward {
            // Execute conditional CAS push BEFORE committing state or marking PRs merged.
            let pushed_sha = self
                .jj_shell
                .fast_forward_push(&landed_sha, &expected_base_sha)?;
            *state = next_state;

            for culprit in &ejected {
                self.eject_stacked_pr(stack, culprit.pr_number)?;
            }
            for pr_number in labels_to_remove {
                let _ = self.gitea.remove_pr_label(
                    &self.owner,
                    &self.repo,
                    pr_number,
                    MERGE_TRAIN_LABEL,
                )?;
            }
            for &pr_number in &pr_numbers {
                self.gitea
                    .mark_manually_merged(&self.owner, &self.repo, pr_number, &pushed_sha)?;
            }

            for culprit in &ejected {
                let ejected_event = MergeTrainEvent::new(
                    MergeTrainEventKind::CulpritEjected,
                    self.repository.clone(),
                    batch.target_branch.clone(),
                    now_ms,
                )
                .with_batch_id(batch.batch_id.clone())
                .with_pr_numbers(vec![culprit.pr_number])
                .with_base_sha(base_sha.clone())
                .with_details(culprit.details.clone());
                self.emit_hook_event(&ejected_event, &mut hook_deliveries)?;
            }

            let landed_event = MergeTrainEvent::new(
                MergeTrainEventKind::BatchLanded,
                self.repository.clone(),
                batch.target_branch.clone(),
                now_ms,
            )
            .with_batch_id(batch.batch_id.clone())
            .with_pr_numbers(pr_numbers.clone())
            .with_landed_sha(pushed_sha.clone())
            .with_base_sha(base_sha.clone())
            .with_details(format!(
                "landed {} PR(s) onto {} at {}",
                pr_numbers.len(),
                batch.target_branch,
                pushed_sha
            ));
            self.emit_hook_event(&landed_event, &mut hook_deliveries)?;

            return Ok(BatchStepSummary {
                base_sha,
                target_moved,
                regenerations,
                outcome: BatchStepOutcome::Landed {
                    batch_id: batch.batch_id.clone(),
                    landed_sha: pushed_sha,
                    landed_prs: pr_numbers,
                    ejected,
                    next_probe_batch_id,
                },
                hook_deliveries,
            });
        }

        // No FastForwardAndMarkMerged emitted: core is holding `first` locally during PairProbeFirst.
        *state = next_state;
        Ok(BatchStepSummary {
            base_sha,
            target_moved,
            regenerations,
            outcome: BatchStepOutcome::PairProbeHeld {
                batch_id: batch.batch_id.clone(),
                held_sha: tip_commit_id,
                next_probe_batch_id,
            },
            hook_deliveries,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_failing_batch(
        &self,
        state: &mut MergeTrainState,
        batch: &MergeTrainBatch,
        stack: &StagedStack,
        base_sha: String,
        target_moved: bool,
        regenerations: Vec<RegenerationOutcome>,
        now_ms: u64,
        mut hook_deliveries: Vec<HookDeliveryReport>,
    ) -> PortResult<BatchStepSummary> {
        let (next_state, outcome) = state
            .transition(MergeTrainCommand::RecordBatchCiResult(
                BatchCiResult::Failed {
                    batch_id: batch.batch_id.clone(),
                    tested_base_sha: base_sha.clone(),
                    reason: Some("batch CI failed".to_owned()),
                    completed_at_ms: now_ms,
                },
            ))
            .map_err(merge_train_error_to_port_failure)?;

        let mut fast_forward: Option<(String, String, Vec<u64>)> = None;
        let mut ejected: Vec<EjectedPrSummary> = Vec::new();
        let mut labels_to_remove: Vec<u64> = Vec::new();
        let mut next_probe: Option<MergeTrainBatch> = None;

        for effect in outcome.effects {
            match effect {
                MergeTrainEffect::FastForwardAndMarkMerged {
                    expected_base_sha,
                    landed_sha,
                    pr_numbers,
                    ..
                } => {
                    fast_forward = Some((expected_base_sha, landed_sha, pr_numbers));
                }
                MergeTrainEffect::EjectCulprit {
                    pr_number,
                    reason,
                    details,
                } => {
                    ejected.push(EjectedPrSummary {
                        pr_number,
                        reason,
                        details,
                    });
                }
                MergeTrainEffect::RemoveMergeTrainLabel { pr_number, .. } => {
                    labels_to_remove.push(pr_number);
                }
                MergeTrainEffect::RunBatchCi { batch: probe } => {
                    next_probe = Some(probe);
                }
                MergeTrainEffect::CancelBatchCi { .. }
                | MergeTrainEffect::CommentPosition { .. }
                | MergeTrainEffect::RunMechanicalRegenerators { .. }
                | MergeTrainEffect::KickbackConflict { .. } => {}
            }
        }

        let mut landed_sha_out = None;
        let mut landed_prs_out = Vec::new();
        if let Some((expected_base_sha, landed_sha, pr_numbers)) = fast_forward {
            let pushed_sha = self
                .jj_shell
                .fast_forward_push(&landed_sha, &expected_base_sha)?;
            *state = next_state;
            for &pr_number in &pr_numbers {
                self.gitea
                    .mark_manually_merged(&self.owner, &self.repo, pr_number, &pushed_sha)?;
            }
            landed_sha_out = Some(pushed_sha);
            landed_prs_out = pr_numbers;
        } else {
            *state = next_state;
        }

        let mut already_ejected = BTreeSet::new();
        for culprit in &ejected {
            if already_ejected.insert(culprit.pr_number) {
                self.eject_stacked_pr(stack, culprit.pr_number)?;
            }
        }
        let excluded = excluded_prs_for_next_probe(batch, next_probe.as_ref());
        for &pr_number in &excluded {
            if already_ejected.insert(pr_number) {
                self.eject_stacked_pr(stack, pr_number)?;
            }
        }
        for pr_number in labels_to_remove {
            let _ = self.gitea.remove_pr_label(
                &self.owner,
                &self.repo,
                pr_number,
                MERGE_TRAIN_LABEL,
            )?;
        }

        if let Some(ref pushed_sha) = landed_sha_out {
            let landed_event = MergeTrainEvent::new(
                MergeTrainEventKind::BatchLanded,
                self.repository.clone(),
                batch.target_branch.clone(),
                now_ms,
            )
            .with_batch_id(batch.batch_id.clone())
            .with_pr_numbers(landed_prs_out.clone())
            .with_landed_sha(pushed_sha.clone())
            .with_base_sha(base_sha.clone())
            .with_details(format!(
                "landed {} PR(s) onto {} at {}",
                landed_prs_out.len(),
                batch.target_branch,
                pushed_sha
            ));
            self.emit_hook_event(&landed_event, &mut hook_deliveries)?;
        }

        for culprit in &ejected {
            let ejected_event = MergeTrainEvent::new(
                MergeTrainEventKind::CulpritEjected,
                self.repository.clone(),
                batch.target_branch.clone(),
                now_ms,
            )
            .with_batch_id(batch.batch_id.clone())
            .with_pr_numbers(vec![culprit.pr_number])
            .with_base_sha(base_sha.clone())
            .with_details(culprit.details.clone());
            self.emit_hook_event(&ejected_event, &mut hook_deliveries)?;
        }

        if let Some(ref probe) = next_probe {
            let bisect_event = MergeTrainEvent::new(
                MergeTrainEventKind::BatchFailedBisecting,
                self.repository.clone(),
                batch.target_branch.clone(),
                now_ms,
            )
            .with_batch_id(batch.batch_id.clone())
            .with_pr_numbers(batch.pr_numbers())
            .with_base_sha(base_sha.clone())
            .with_details(format!(
                "batch CI failed; scheduled bisect probe {} for PRs {:?}",
                probe.batch_id,
                probe.pr_numbers()
            ));
            self.emit_hook_event(&bisect_event, &mut hook_deliveries)?;
        }

        Ok(BatchStepSummary {
            base_sha,
            target_moved,
            regenerations,
            outcome: BatchStepOutcome::BisectOrEjected {
                batch_id: batch.batch_id.clone(),
                ejected,
                excluded_from_next_probe: excluded,
                next_probe_batch_id: next_probe.map(|probe| probe.batch_id),
                landed_sha: landed_sha_out,
                landed_prs: landed_prs_out,
            },
            hook_deliveries,
        })
    }

    fn eject_stacked_pr(&self, stack: &StagedStack, pr_number: u64) -> PortResult<()> {
        let Some(commit) = stack
            .commits
            .iter()
            .find(|entry| entry.pr_number == pr_number)
        else {
            return Ok(());
        };
        for change_id in commit.stacked_change_ids.iter().rev() {
            self.jj_shell.eject_culprit(change_id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge_train::{CommitStatusEntry, GiteaApprovalSummary, GiteaCombinedStatus};
    use kiln_review_core::merge_train::{MergeTrainEntry, MergeTrainPolicy};

    const SHA_A: &str = "1111111111111111111111111111111111111111";
    const SHA_B: &str = "2222222222222222222222222222222222222222";
    const NOW_SECS: i64 = 1_764_540_000;
    const NOW_MS: u64 = 1_764_540_000_000;

    fn sample_readiness(pr_number: u64, head_sha: &str, base_ref: &str) -> GiteaPrReadiness {
        GiteaPrReadiness {
            pr_number,
            head_sha: head_sha.to_owned(),
            head_ref: format!("pr-{pr_number}"),
            base_ref: base_ref.to_owned(),
            state: PrState::Open,
            draft: false,
            mergeable: true,
            merged: false,
            labels: vec![MERGE_TRAIN_LABEL.to_owned()],
            approval: GiteaApprovalSummary {
                approved_reviewers: vec!["reviewer".to_owned()],
                changes_requested_reviewers: Vec::new(),
                stale_approved_reviewers: Vec::new(),
            },
            reviews: Vec::new(),
            combined_status: GiteaCombinedStatus {
                state: CombinedStatusState::Success,
                sha: head_sha.to_owned(),
                statuses: vec![
                    CommitStatusEntry {
                        id: 1,
                        context: "kiln/lint".to_owned(),
                        state: CombinedStatusState::Success,
                        description: "ok".to_owned(),
                        updated_at: Some("2026-11-30T22:00:00Z".to_owned()),
                        updated_at_unix_secs: Some(NOW_SECS - 3_600),
                    },
                    CommitStatusEntry {
                        id: 2,
                        context: "kiln/test".to_owned(),
                        state: CombinedStatusState::Success,
                        description: "ok".to_owned(),
                        updated_at: Some("2026-11-30T22:30:00Z".to_owned()),
                        updated_at_unix_secs: Some(NOW_SECS - 1_800),
                    },
                ],
                oldest_status_at: Some("2026-11-30T22:00:00Z".to_owned()),
                oldest_status_unix_secs: Some(NOW_SECS - 3_600),
                latest_status_at: Some("2026-11-30T22:30:00Z".to_owned()),
                latest_status_unix_secs: Some(NOW_SECS - 1_800),
            },
        }
    }

    #[test]
    fn admit_driver_coords_accepts_valid_and_rejects_traversal_or_empty() {
        assert_eq!(
            admit_driver_coords("OnixResearch", "kiln").ok().as_deref(),
            Some("OnixResearch/kiln")
        );
        for (owner, repo) in [
            ("", "kiln"),
            ("OnixResearch", ""),
            ("..", "kiln"),
            ("-bad", "kiln"),
            ("OnixResearch", "../escape"),
            ("bad/owner", "kiln"),
        ] {
            assert!(
                admit_driver_coords(owner, repo).is_err(),
                "must reject ({owner}, {repo})"
            );
        }
    }

    #[test]
    fn extract_last_green_ms_uses_oldest_status_and_fails_closed_on_red_empty_or_future() {
        let ready = sample_readiness(10, SHA_A, "dev");
        let expected_ms = u64::try_from(NOW_SECS - 3_600)
            .ok()
            .and_then(|s| s.checked_mul(1_000));
        assert_eq!(extract_last_green_ms(&ready, NOW_MS), expected_ms);

        let mut empty = ready.clone();
        empty.combined_status.statuses.clear();
        assert_eq!(extract_last_green_ms(&empty, NOW_MS), None);

        let mut red = ready.clone();
        if let Some(second) = red.combined_status.statuses.get_mut(1) {
            second.state = CombinedStatusState::Failure;
        }
        assert_eq!(extract_last_green_ms(&red, NOW_MS), None);

        let mut future = ready.clone();
        if let Some(first) = future.combined_status.statuses.get_mut(0) {
            first.updated_at_unix_secs = Some(NOW_SECS + 60);
        }
        assert_eq!(extract_last_green_ms(&future, NOW_MS), None);

        let mut missing_ts = ready;
        if let Some(first) = missing_ts.combined_status.statuses.get_mut(0) {
            first.updated_at_unix_secs = None;
        }
        assert_eq!(extract_last_green_ms(&missing_ts, NOW_MS), None);
    }

    #[test]
    fn build_enqueue_command_enforces_lifecycle_and_integrates_with_core_state() {
        let ready = sample_readiness(10, SHA_A, "dev");
        let cmd = build_enqueue_command("OnixResearch/kiln", "alice", &ready, NOW_MS)
            .unwrap_or_else(|err| unreachable!("valid readiness builds command: {err:?}"));
        let mut state = MergeTrainState::with_base(
            "OnixResearch/kiln",
            "dev",
            SHA_B,
            MergeTrainPolicy::default(),
        )
        .unwrap_or_else(|err| unreachable!("valid state: {err}"));
        let outcome = state
            .apply(cmd)
            .unwrap_or_else(|err| unreachable!("enqueue succeeds: {err}"));
        assert_eq!(outcome.queue_position, Some(1));

        let mut draft = ready.clone();
        draft.draft = true;
        assert!(build_enqueue_command("OnixResearch/kiln", "alice", &draft, NOW_MS).is_err());

        let mut closed = ready.clone();
        closed.state = PrState::Closed;
        assert!(build_enqueue_command("OnixResearch/kiln", "alice", &closed, NOW_MS).is_err());

        let mut merged = ready.clone();
        merged.merged = true;
        assert!(build_enqueue_command("OnixResearch/kiln", "alice", &merged, NOW_MS).is_err());

        // `main` target branch is refused by pure core policy.
        let main_pr = sample_readiness(11, SHA_B, "main");
        let main_cmd = build_enqueue_command("OnixResearch/kiln", "alice", &main_pr, NOW_MS)
            .unwrap_or_else(|err| unreachable!("command builds before core policy check: {err:?}"));
        assert!(matches!(
            state.apply(main_cmd),
            Err(MergeTrainError::TargetBranchForbidden { .. })
        ));
    }

    #[test]
    fn conflict_location_conversions_and_excluded_probe_computation_are_deterministic() {
        let jj_locs = vec![
            JjConflictLocation {
                path: "src/lib.rs".to_owned(),
                line: 14,
                summary: "2-sided conflict".to_owned(),
            },
            JjConflictLocation {
                path: "Cargo.lock".to_owned(),
                line: 0,
                summary: "fallback".to_owned(),
            },
        ];
        let core = jj_conflicts_to_core(&jj_locs);
        assert_eq!(
            core,
            vec![
                CoreConflictLocation {
                    path: "src/lib.rs".to_owned(),
                    line: Some(14),
                },
                CoreConflictLocation {
                    path: "Cargo.lock".to_owned(),
                    line: Some(1),
                },
            ]
        );
        let gitea = core_conflicts_to_gitea(&core);
        assert_eq!(
            gitea,
            vec![
                GiteaConflictLocation {
                    path: "src/lib.rs".to_owned(),
                    line: 14,
                },
                GiteaConflictLocation {
                    path: "Cargo.lock".to_owned(),
                    line: 1,
                },
            ]
        );

        let entry = |pr: u64| MergeTrainEntry {
            pr_number: pr,
            repository: "OnixResearch/kiln".to_owned(),
            target_branch: "dev".to_owned(),
            head_sha: SHA_A.to_owned(),
            change_id: None,
            author: "alice".to_owned(),
            reviewed: true,
            last_green_ms: NOW_MS - 1_000,
            enqueued_at_ms: NOW_MS,
            touched_paths: Vec::new(),
            fifo_skips: 0,
            derivation: None,
        };
        let batch_id = BatchId::new("mtb-0001").unwrap_or_else(|err| unreachable!("{err}"));
        let full = MergeTrainBatch {
            batch_id: batch_id.clone(),
            repository: "OnixResearch/kiln".to_owned(),
            target_branch: "dev".to_owned(),
            base_sha: SHA_B.to_owned(),
            entries: vec![entry(30), entry(31), entry(32)],
            planned_at_ms: NOW_MS,
            is_bisect_probe: false,
            conflict_iterations: 0,
            commutative_batch_verified: false,
        };
        let left_probe = MergeTrainBatch {
            batch_id,
            repository: "OnixResearch/kiln".to_owned(),
            target_branch: "dev".to_owned(),
            base_sha: SHA_B.to_owned(),
            entries: vec![entry(30)],
            planned_at_ms: NOW_MS,
            is_bisect_probe: true,
            conflict_iterations: 0,
            commutative_batch_verified: false,
        };
        assert_eq!(
            excluded_prs_for_next_probe(&full, Some(&left_probe)),
            vec![31, 32]
        );
        assert!(excluded_prs_for_next_probe(&full, None).is_empty());
    }
}
