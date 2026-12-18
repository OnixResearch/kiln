use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::batch_id::{BatchId, compute_batch_id};
use super::bisect::bisect_entries_fifo;
use super::commutativity::{
    BatchCommutativityVerdict, collect_overlapping_non_mechanical_paths,
    evaluate_batch_commutativity, find_matching_proof, non_mechanical_paths_disjoint,
};
use super::error::MergeTrainError;
use super::events::{MergeTrainEvent, MergeTrainEventKind};
use super::policy::BatchGroupingMode;
use super::state::{MergeTrainState, SkippedPrPreview};
use super::types::{
    BatchCiResult, BisectPhase, MergeTrainBatch, MergeTrainEffect, MergeTrainEntry,
};

#[derive(Default)]
pub(super) struct BatchSelectionPlan {
    pub(super) selected_indices: BTreeSet<usize>,
    pub(super) skipped_prs: Vec<SkippedPrPreview>,
    pub(super) barrier_pr: Option<u64>,
    pub(super) reordered_count: u64,
}

impl MergeTrainState {
    /// Plans the next speculative batch if `!paused`, no batch is currently in flight,
    /// and either a bisection probe is pending, `flush == true`, `queued.len() >= max_batch_size`,
    /// or the oldest queued PR has waited at least `policy.batch_wait_ms`.
    pub fn plan_next_batch(
        &mut self,
        now_ms: u64,
        flush: bool,
    ) -> Result<Option<(MergeTrainBatch, Vec<MergeTrainEffect>)>, MergeTrainError> {
        self.policy.validate()?;
        if self.paused || self.active_batch.is_some() {
            return Ok(None);
        }

        // If a bisection probe is pending (e.g. after pause/resume), resume it first.
        if let Some(bisect) = self.bisect.clone() {
            let probe_entries = match &bisect.phase {
                BisectPhase::ProbingLeft { left, .. } => left.clone(),
                BisectPhase::ProbingRight { right } => right.clone(),
                BisectPhase::PairProbeFirst { first, .. } => vec![first.clone()],
                BisectPhase::PairProbeSecond { second, .. } => vec![second.clone()],
            };
            let batch = self.launch_batch(probe_entries, bisect.base_sha, now_ms, true)?;
            let effect = MergeTrainEffect::RunBatchCi {
                batch: batch.clone(),
            };
            return Ok(Some((batch, vec![effect])));
        }

        let Some(oldest) = self.queued.first() else {
            return Ok(None);
        };
        let selection_plan = self.compute_batch_selection();
        let batch_full = self.queued.len() >= self.policy.max_batch_size;
        let wait_threshold_ms = self
            .policy
            .effective_wait_ms(self.is_idle_and_green_at(&selection_plan, now_ms));
        let waited_enough = now_ms.saturating_sub(oldest.enqueued_at_ms) >= wait_threshold_ms;
        if !flush && !batch_full && !waited_enough {
            return Ok(None);
        }

        let base_sha =
            self.target_base_sha
                .clone()
                .ok_or_else(|| MergeTrainError::InvalidInput {
                    field: "target_base_sha".to_string(),
                    reason: "target base SHA must be known before planning a batch".to_string(),
                })?;

        let entries = self.select_batch_entries();
        let batch = self.launch_batch(entries, base_sha, now_ms, false)?;
        let effect = MergeTrainEffect::RunBatchCi {
            batch: batch.clone(),
        };
        Ok(Some((batch, vec![effect])))
    }

    pub(super) fn is_idle_and_green_at(&self, plan: &BatchSelectionPlan, now_ms: u64) -> bool {
        if self.paused
            || self.active_batch.is_some()
            || self.bisect.is_some()
            || plan.selected_indices.is_empty()
        {
            return false;
        }
        plan.selected_indices.iter().all(|&idx| {
            self.queued.get(idx).is_some_and(|entry| {
                now_ms >= entry.enqueued_at_ms
                    && now_ms.saturating_sub(entry.last_green_ms) <= self.policy.green_window_ms
            })
        })
    }

    pub(super) fn compute_batch_selection(&self) -> BatchSelectionPlan {
        if self.queued.is_empty() || self.policy.max_batch_size == 0 {
            return BatchSelectionPlan::default();
        }
        match self.policy.grouping_mode {
            BatchGroupingMode::StrictFifo => {
                let take_count = self.queued.len().min(self.policy.max_batch_size);
                BatchSelectionPlan {
                    selected_indices: (0..take_count).collect(),
                    skipped_prs: Vec::new(),
                    barrier_pr: None,
                    reordered_count: 0,
                }
            }
            BatchGroupingMode::ConflictAware => {
                let max_batch_size = self.policy.max_batch_size;
                let mut selected_indices = BTreeSet::new();
                let mut batch_non_mechanical: BTreeMap<&str, u64> = BTreeMap::new();
                let mut has_skipped = false;
                let mut reordered_count: u64 = 0;
                let mut skipped_prs = Vec::new();
                let mut barrier_pr = None;

                // Always select index 0 (FIFO head-of-line anchor so front never starves).
                if let Some(head) = self.queued.first() {
                    selected_indices.insert(0usize);
                    for path in &head.touched_paths {
                        if self.policy.mechanical_allowlist.match_path(path).is_none() {
                            batch_non_mechanical.insert(path.as_str(), head.pr_number);
                        }
                    }
                }

                for (idx, candidate) in self.queued.iter().enumerate().skip(1) {
                    if selected_indices.len() >= max_batch_size {
                        break;
                    }

                    let (is_compatible, overlapping_paths, overlapping_prs) =
                        if candidate.touched_paths.is_empty() {
                            // If the batch also has no known non-mechanical paths (caller did not
                            // supply touched_paths), degrade smoothly to FIFO; otherwise treat
                            // unknown diff as potentially overlapping.
                            (batch_non_mechanical.is_empty(), Vec::new(), Vec::new())
                        } else {
                            let mut ov_paths = BTreeSet::new();
                            let mut ov_prs = BTreeSet::new();
                            for path in &candidate.touched_paths {
                                if self.policy.mechanical_allowlist.match_path(path).is_none()
                                    && let Some(&owner_pr) = batch_non_mechanical.get(path.as_str())
                                {
                                    ov_paths.insert(path.clone());
                                    ov_prs.insert(owner_pr);
                                }
                            }
                            (
                                ov_paths.is_empty(),
                                ov_paths.into_iter().collect(),
                                ov_prs.into_iter().collect(),
                            )
                        };

                    if is_compatible {
                        selected_indices.insert(idx);
                        for path in &candidate.touched_paths {
                            if self.policy.mechanical_allowlist.match_path(path).is_none() {
                                batch_non_mechanical.insert(path.as_str(), candidate.pr_number);
                            }
                        }
                        if has_skipped {
                            reordered_count = reordered_count.saturating_add(1);
                        }
                    } else {
                        has_skipped = true;
                        // Anti-starvation barrier: once a skipped entry reaches max_fifo_skips,
                        // stop scanning so no newer PR can jump past it.
                        let is_barrier = candidate.fifo_skips >= self.policy.max_fifo_skips;
                        skipped_prs.push(SkippedPrPreview {
                            pr_number: candidate.pr_number,
                            overlapping_paths,
                            overlapping_prs,
                            fifo_skips: candidate.fifo_skips,
                            is_barrier,
                        });
                        if is_barrier {
                            barrier_pr = Some(candidate.pr_number);
                            break;
                        }
                    }
                }

                BatchSelectionPlan {
                    selected_indices,
                    skipped_prs,
                    barrier_pr,
                    reordered_count,
                }
            }
            BatchGroupingMode::CommutativeParallel => {
                let max_batch_size = self.policy.max_batch_size;
                let base_sha = self
                    .target_base_sha
                    .as_deref()
                    .map(str::trim)
                    .filter(|sha| !sha.is_empty());
                let mut selected_indices = BTreeSet::new();
                let mut selected_entries: Vec<&MergeTrainEntry> = Vec::new();
                let mut has_skipped = false;
                let mut reordered_count: u64 = 0;
                let mut skipped_prs = Vec::new();
                let mut barrier_pr = None;

                // Always select index 0 (FIFO head-of-line anchor so front never starves).
                if let Some(head) = self.queued.first() {
                    selected_indices.insert(0usize);
                    selected_entries.push(head);
                }

                for (idx, candidate) in self.queued.iter().enumerate().skip(1) {
                    if selected_indices.len() >= max_batch_size {
                        break;
                    }

                    let mut ov_paths = BTreeSet::new();
                    let mut ov_prs = BTreeSet::new();
                    let mut is_compatible = true;

                    if let Some(base_sha) = base_sha {
                        for selected in &selected_entries {
                            let pair_ok = if let Some(proof) = find_matching_proof(
                                &self.commutativity_proofs,
                                selected.pr_number,
                                candidate.pr_number,
                                base_sha,
                            ) {
                                proof.is_commutative()
                            } else {
                                non_mechanical_paths_disjoint(
                                    selected,
                                    candidate,
                                    &self.policy.mechanical_allowlist,
                                )
                            };

                            if !pair_ok {
                                is_compatible = false;
                                ov_prs.insert(selected.pr_number);
                                collect_overlapping_non_mechanical_paths(
                                    selected,
                                    candidate,
                                    &self.policy.mechanical_allowlist,
                                    &mut ov_paths,
                                );
                            }
                        }
                    } else {
                        // Fail closed when target_base_sha is absent or empty: do not group
                        // additional PRs into a commutative parallel batch.
                        is_compatible = false;
                        for selected in &selected_entries {
                            ov_prs.insert(selected.pr_number);
                            collect_overlapping_non_mechanical_paths(
                                selected,
                                candidate,
                                &self.policy.mechanical_allowlist,
                                &mut ov_paths,
                            );
                        }
                    }

                    if is_compatible {
                        selected_indices.insert(idx);
                        selected_entries.push(candidate);
                        if has_skipped {
                            reordered_count = reordered_count.saturating_add(1);
                        }
                    } else {
                        has_skipped = true;
                        // Anti-starvation barrier: once a skipped entry reaches max_fifo_skips,
                        // stop scanning so no newer PR can jump past it.
                        let is_barrier = candidate.fifo_skips >= self.policy.max_fifo_skips;
                        skipped_prs.push(SkippedPrPreview {
                            pr_number: candidate.pr_number,
                            overlapping_paths: ov_paths.into_iter().collect(),
                            overlapping_prs: ov_prs.into_iter().collect(),
                            fifo_skips: candidate.fifo_skips,
                            is_barrier,
                        });
                        if is_barrier {
                            barrier_pr = Some(candidate.pr_number);
                            break;
                        }
                    }
                }

                BatchSelectionPlan {
                    selected_indices,
                    skipped_prs,
                    barrier_pr,
                    reordered_count,
                }
            }
        }
    }

    fn select_batch_entries(&mut self) -> Vec<MergeTrainEntry> {
        if self.queued.is_empty() {
            return Vec::new();
        }
        let plan = self.compute_batch_selection();
        if matches!(self.policy.grouping_mode, BatchGroupingMode::StrictFifo) {
            let take_count = plan.selected_indices.len();
            return self.queued.drain(..take_count).collect();
        }

        let max_selected_idx = plan
            .selected_indices
            .iter()
            .next_back()
            .copied()
            .unwrap_or(0);
        let selected_count = plan.selected_indices.len();
        let remaining_cap = self.queued.len().saturating_sub(selected_count);
        let mut selected_entries = Vec::with_capacity(selected_count);
        let mut remaining_entries = Vec::with_capacity(remaining_cap);

        for (idx, mut entry) in core::mem::take(&mut self.queued).into_iter().enumerate() {
            if plan.selected_indices.contains(&idx) {
                selected_entries.push(entry);
            } else {
                if idx < max_selected_idx {
                    entry.fifo_skips = entry.fifo_skips.saturating_add(1);
                }
                remaining_entries.push(entry);
            }
        }

        self.queued = remaining_entries;
        self.metrics.conflict_aware_reorders_total = self
            .metrics
            .conflict_aware_reorders_total
            .saturating_add(plan.reordered_count);

        selected_entries
    }

    /// Records the CI result for the currently active batch, advancing `dev` on pass
    /// or bisecting / ejecting culprits on failure.
    pub fn record_batch_ci_result(
        &mut self,
        result: BatchCiResult,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let mut next = self.clone();
        let effects = next.record_batch_ci_result_in_place(result)?;
        *self = next;
        Ok(effects)
    }

    pub(super) fn maybe_launch_probe(
        &mut self,
        entries: Vec<MergeTrainEntry>,
        base_sha: String,
        at_ms: u64,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        if self.paused {
            return Ok(Vec::new());
        }
        let batch = self.launch_batch(entries, base_sha, at_ms, true)?;
        Ok(vec![MergeTrainEffect::RunBatchCi { batch }])
    }

    fn launch_batch(
        &mut self,
        entries: Vec<MergeTrainEntry>,
        base_sha: String,
        planned_at_ms: u64,
        is_bisect_probe: bool,
    ) -> Result<MergeTrainBatch, MergeTrainError> {
        let repository = entries
            .first()
            .map(|e| e.repository.clone())
            .or_else(|| self.repository.clone())
            .ok_or_else(|| MergeTrainError::InvalidInput {
                field: "repository".to_string(),
                reason: "cannot launch batch without repository".to_string(),
            })?;
        self.next_batch_seq = self.next_batch_seq.saturating_add(1);
        let batch_id = compute_batch_id(
            &repository,
            &self.target_branch,
            &base_sha,
            &entries,
            self.next_batch_seq,
        );
        let mut commutative_batch_verified = false;
        if !is_bisect_probe
            && self.policy.grouping_mode == BatchGroupingMode::CommutativeParallel
            && entries.len() > 1
            && let BatchCommutativityVerdict::CommutativeParallelBatch {
                early_cutoff_count, ..
            } = evaluate_batch_commutativity(
                &entries,
                &self.commutativity_proofs,
                &base_sha,
                &self.policy.mechanical_allowlist,
            )
        {
            commutative_batch_verified = true;
            self.metrics.commutative_batches_planned_total = self
                .metrics
                .commutative_batches_planned_total
                .saturating_add(1);
            self.metrics.early_cutoff_reuses_total = self
                .metrics
                .early_cutoff_reuses_total
                .saturating_add(u64::try_from(early_cutoff_count).unwrap_or(u64::MAX));
        }
        let batch = MergeTrainBatch {
            batch_id,
            repository,
            target_branch: self.target_branch.clone(),
            base_sha,
            entries,
            planned_at_ms,
            is_bisect_probe,
            conflict_iterations: 0,
            commutative_batch_verified,
        };
        self.metrics.batch_ci_runs_total = self.metrics.batch_ci_runs_total.saturating_add(1);
        self.active_batch = Some(batch.clone());
        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::BatchPlanned,
            batch.repository.clone(),
            batch.target_branch.clone(),
            batch.planned_at_ms,
        )
        .with_batch_id(batch.batch_id.clone())
        .with_pr_numbers(batch.pr_numbers())
        .with_base_sha(batch.base_sha.clone());
        if batch.is_bisect_probe {
            event = event.with_details("bisect probe batch planned");
        }
        self.record_event(event);
        Ok(batch)
    }

    pub(super) fn land_entries(
        &mut self,
        batch_id: Option<BatchId>,
        entries: &[MergeTrainEntry],
        expected_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        conflict_iterations: u32,
    ) -> MergeTrainEffect {
        let pr_numbers: Vec<u64> = entries.iter().map(|e| e.pr_number).collect();
        self.target_base_sha = Some(landed_sha.clone());
        self.commutativity_proofs.clear();
        self.metrics.landed_total = self
            .metrics
            .landed_total
            .saturating_add(entries.len() as u64);
        for entry in entries {
            let waited = completed_at_ms.saturating_sub(entry.enqueued_at_ms);
            self.metrics.total_wait_ms = self.metrics.total_wait_ms.saturating_add(waited);
        }
        // Only add conflict_iterations not already accounted for by ReportBatchConflicts.
        if conflict_iterations > 0 {
            self.metrics.conflict_iterations_total = self
                .metrics
                .conflict_iterations_total
                .saturating_add(u64::from(conflict_iterations));
        }

        let mut event = MergeTrainEvent::new(
            MergeTrainEventKind::BatchLanded,
            self.event_repository(),
            self.target_branch.clone(),
            completed_at_ms,
        )
        .with_pr_numbers(pr_numbers.clone())
        .with_base_sha(expected_base_sha.clone())
        .with_landed_sha(landed_sha.clone());
        if let Some(batch_id) = batch_id {
            event = event.with_batch_id(batch_id);
        }
        self.record_event(event);

        MergeTrainEffect::FastForwardAndMarkMerged {
            target_branch: self.target_branch.clone(),
            expected_base_sha,
            landed_sha,
            pr_numbers,
        }
    }

    pub(super) fn in_flight_entries(&self) -> Vec<MergeTrainEntry> {
        if let Some(ref bisect) = self.bisect {
            bisect_entries_fifo(bisect.clone())
        } else if let Some(ref batch) = self.active_batch {
            batch.entries.clone()
        } else {
            Vec::new()
        }
    }

    pub(super) fn find_head_sha(&self, pr_number: u64) -> Option<String> {
        if let Some(entry) = self.queued.iter().find(|e| e.pr_number == pr_number) {
            return Some(entry.head_sha.clone());
        }
        self.in_flight_entries()
            .into_iter()
            .find(|e| e.pr_number == pr_number)
            .map(|e| e.head_sha)
    }

    pub(super) fn remove_pr_and_unwind_in_flight(
        &mut self,
        pr_number: u64,
        cancel_reason: &str,
    ) -> Vec<MergeTrainEffect> {
        self.invalidate_proofs_for_pr(pr_number);
        if let Some(pos) = self.queued.iter().position(|e| e.pr_number == pr_number) {
            self.queued.remove(pos);
            return Vec::new();
        }

        let mut effects = Vec::new();
        let mut pool = Vec::new();
        if let Some(batch) = self.active_batch.take() {
            effects.push(MergeTrainEffect::CancelBatchCi {
                batch_id: batch.batch_id,
                reason: cancel_reason.to_string(),
            });
            if let Some(bisect) = self.bisect.take() {
                pool = bisect_entries_fifo(bisect);
            } else {
                pool = batch.entries;
            }
        } else if let Some(bisect) = self.bisect.take() {
            pool = bisect_entries_fifo(bisect);
        }

        pool.retain(|entry| entry.pr_number != pr_number);
        self.prepend_to_queue(pool);
        effects
    }

    pub(super) fn prepend_to_queue(&mut self, mut entries: Vec<MergeTrainEntry>) {
        if entries.is_empty() {
            return;
        }
        entries.append(&mut self.queued);
        self.queued = entries;
    }
}
