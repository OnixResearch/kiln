use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use super::batch_id::BatchId;
use super::error::MergeTrainError;
use super::events::{MergeTrainEvent, MergeTrainEventKind};
use super::state::MergeTrainState;
use super::types::{
    BatchCiResult, BisectPhase, BisectState, EjectionReason, MergeTrainBatch, MergeTrainEffect,
    MergeTrainEntry,
};
use super::validation::{validate_ident, validate_reason};

pub(super) fn bisect_entries_fifo(bisect: BisectState) -> Vec<MergeTrainEntry> {
    let mut all = match bisect.phase {
        BisectPhase::ProbingLeft { mut left, right } => {
            left.extend(right);
            left
        }
        BisectPhase::ProbingRight { right } => right,
        BisectPhase::PairProbeFirst { first, second } => vec![first, second],
        BisectPhase::PairProbeSecond { first, second, .. } => vec![first, second],
    };
    all.extend(bisect.deferred);
    all
}

impl MergeTrainState {
    pub(super) fn record_batch_ci_result_in_place(
        &mut self,
        result: BatchCiResult,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let active = self
            .active_batch
            .as_ref()
            .ok_or(MergeTrainError::NoActiveBatch)?;

        match result {
            BatchCiResult::Passed {
                batch_id,
                tested_base_sha,
                landed_sha,
                completed_at_ms,
                conflict_iterations,
            } => {
                validate_ident("tested_base_sha", &tested_base_sha)?;
                validate_ident("landed_sha", &landed_sha)?;
                if active.batch_id != batch_id {
                    return Err(MergeTrainError::BatchNotFound { batch_id });
                }
                if active.base_sha != tested_base_sha {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: active.base_sha.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }
                if let Some(ref current_base) = self.target_base_sha
                    && current_base != &tested_base_sha
                {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: current_base.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }

                let batch = self
                    .active_batch
                    .take()
                    .ok_or(MergeTrainError::NoActiveBatch)?;
                let additional_conflicts =
                    conflict_iterations.saturating_sub(batch.conflict_iterations);

                if let Some(bisect) = self.bisect.take() {
                    self.handle_bisect_pass(
                        bisect,
                        batch,
                        tested_base_sha,
                        landed_sha,
                        completed_at_ms,
                        additional_conflicts,
                    )
                } else {
                    let effect = self.land_entries(
                        Some(batch.batch_id),
                        &batch.entries,
                        tested_base_sha,
                        landed_sha,
                        completed_at_ms,
                        additional_conflicts,
                    );
                    Ok(vec![effect])
                }
            }
            BatchCiResult::Failed {
                batch_id,
                tested_base_sha,
                reason,
                completed_at_ms,
            } => {
                validate_ident("tested_base_sha", &tested_base_sha)?;
                if let Some(ref r) = reason {
                    validate_reason(r)?;
                }
                if active.batch_id != batch_id {
                    return Err(MergeTrainError::BatchNotFound { batch_id });
                }
                if active.base_sha != tested_base_sha {
                    return Err(MergeTrainError::StaleBatchBase {
                        expected_base_sha: active.base_sha.clone(),
                        observed_base_sha: tested_base_sha,
                    });
                }

                let batch = self
                    .active_batch
                    .take()
                    .ok_or(MergeTrainError::NoActiveBatch)?;

                if let Some(bisect) = self.bisect.take() {
                    self.handle_bisect_fail(bisect, batch.batch_id, completed_at_ms, reason)
                } else {
                    self.begin_bisect_or_eject(batch, completed_at_ms, reason)
                }
            }
        }
    }

    fn begin_bisect_or_eject(
        &mut self,
        batch: MergeTrainBatch,
        at_ms: u64,
        reason: Option<String>,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let details = reason.unwrap_or_else(|| "batch CI failed".to_string());
        match batch.entries.len() {
            0 => Ok(Vec::new()),
            1 => {
                let Some(culprit) = batch.entries.into_iter().next() else {
                    return Ok(Vec::new());
                };
                self.invalidate_proofs_for_pr(culprit.pr_number);
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id)
                    .with_pr_numbers(vec![culprit.pr_number])
                    .with_base_sha(batch.base_sha)
                    .with_details(details.clone()),
                );
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: culprit.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: culprit.pr_number,
                        reason: details,
                    },
                ])
            }
            2 => {
                let pr_numbers = batch.pr_numbers();
                let mut iter = batch.entries.into_iter();
                let (Some(first), Some(second)) = (iter.next(), iter.next()) else {
                    return Ok(Vec::new());
                };
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(batch.base_sha.clone())
                    .with_details(details),
                );
                let probe = vec![first.clone()];
                self.bisect = Some(BisectState {
                    root_batch_id: batch.batch_id,
                    base_sha: batch.base_sha.clone(),
                    phase: BisectPhase::PairProbeFirst { first, second },
                    deferred: Vec::new(),
                });
                self.maybe_launch_probe(probe, batch.base_sha, at_ms)
            }
            len => {
                let pr_numbers = batch.pr_numbers();
                let mid = len / 2;
                let mut left = batch.entries;
                let right = left.split_off(mid);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(batch.base_sha.clone())
                    .with_details(details),
                );
                let probe = left.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: batch.batch_id,
                    base_sha: batch.base_sha.clone(),
                    phase: BisectPhase::ProbingLeft { left, right },
                    deferred: Vec::new(),
                });
                self.maybe_launch_probe(probe, batch.base_sha, at_ms)
            }
        }
    }

    fn handle_bisect_pass(
        &mut self,
        bisect: BisectState,
        batch: MergeTrainBatch,
        tested_base_sha: String,
        landed_sha: String,
        completed_at_ms: u64,
        conflict_iterations: u32,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        match bisect.phase {
            BisectPhase::ProbingLeft { left, right } => {
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    &left,
                    tested_base_sha,
                    landed_sha.clone(),
                    completed_at_ms,
                    conflict_iterations,
                );
                let mut effects = vec![land_effect];
                let probe = right.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: bisect.root_batch_id,
                    base_sha: landed_sha.clone(),
                    phase: BisectPhase::ProbingRight { right },
                    deferred: bisect.deferred,
                });
                effects.append(&mut self.maybe_launch_probe(probe, landed_sha, completed_at_ms)?);
                Ok(effects)
            }
            BisectPhase::ProbingRight { right } => {
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    &right,
                    tested_base_sha,
                    landed_sha,
                    completed_at_ms,
                    conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);
                Ok(vec![land_effect])
            }
            BisectPhase::PairProbeFirst { first, second } => {
                // Hold `first`'s passing result while probing `second` on the SAME base_sha
                // so we can distinguish a standalone culprit from an interacting pair.
                let probe = vec![second.clone()];
                let base_sha = bisect.base_sha.clone();
                self.bisect = Some(BisectState {
                    root_batch_id: bisect.root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::PairProbeSecond {
                        first,
                        first_landed_sha: landed_sha,
                        first_completed_at_ms: completed_at_ms,
                        first_conflict_iterations: conflict_iterations,
                        second,
                    },
                    deferred: bisect.deferred,
                });
                self.maybe_launch_probe(probe, base_sha, completed_at_ms)
            }
            BisectPhase::PairProbeSecond {
                first,
                first_landed_sha,
                first_completed_at_ms,
                first_conflict_iterations,
                second,
            } => {
                // Both `[first]` and `[second]` passed individually on `tested_base_sha`,
                // after `[first, second]` failed together: interacting pair detected.
                // Eject the later PR (`second`) and land `first` cleanly.
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.metrics.interacting_pair_ejected_total = self
                    .metrics
                    .interacting_pair_ejected_total
                    .saturating_add(1);

                let details = format!(
                    "interacting pair with PR #{}: both passed individually but failed together",
                    first.pr_number
                );
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        completed_at_ms,
                    )
                    .with_batch_id(batch.batch_id.clone())
                    .with_pr_numbers(vec![second.pr_number])
                    .with_base_sha(tested_base_sha.clone())
                    .with_details(details.clone()),
                );
                let land_effect = self.land_entries(
                    Some(batch.batch_id),
                    core::slice::from_ref(&first),
                    tested_base_sha,
                    first_landed_sha,
                    first_completed_at_ms,
                    first_conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);

                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: second.pr_number,
                        reason: EjectionReason::InteractingPair {
                            partner_pr: first.pr_number,
                        },
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: second.pr_number,
                        reason: details,
                    },
                    land_effect,
                ])
            }
        }
    }

    fn handle_bisect_fail(
        &mut self,
        bisect: BisectState,
        failed_batch_id: BatchId,
        at_ms: u64,
        reason: Option<String>,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        let details = reason.unwrap_or_else(|| "bisect probe CI failed".to_string());
        match bisect.phase {
            BisectPhase::ProbingLeft { left, right } => {
                let mut deferred = right;
                deferred.extend(bisect.deferred);
                self.narrow_failed_slice(
                    bisect.root_batch_id,
                    failed_batch_id,
                    bisect.base_sha,
                    left,
                    deferred,
                    at_ms,
                    details,
                )
            }
            BisectPhase::ProbingRight { right } => self.narrow_failed_slice(
                bisect.root_batch_id,
                failed_batch_id,
                bisect.base_sha,
                right,
                bisect.deferred,
                at_ms,
                details,
            ),
            BisectPhase::PairProbeFirst { first, second } => {
                // `[first]` failed individually: single culprit.
                self.invalidate_proofs_for_pr(first.pr_number);
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(vec![first.pr_number])
                    .with_base_sha(bisect.base_sha)
                    .with_details(details.clone()),
                );
                let mut restored = vec![second];
                restored.extend(bisect.deferred);
                self.prepend_to_queue(restored);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: first.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: first.pr_number,
                        reason: details,
                    },
                ])
            }
            BisectPhase::PairProbeSecond {
                first,
                first_landed_sha,
                first_completed_at_ms,
                first_conflict_iterations,
                second,
            } => {
                // `[first]` passed individually and `[second]` failed individually:
                // `second` is a single culprit; land `first` cleanly.
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id.clone())
                    .with_pr_numbers(vec![second.pr_number])
                    .with_base_sha(bisect.base_sha.clone())
                    .with_details(details.clone()),
                );
                let land_effect = self.land_entries(
                    Some(failed_batch_id),
                    core::slice::from_ref(&first),
                    bisect.base_sha,
                    first_landed_sha,
                    first_completed_at_ms,
                    first_conflict_iterations,
                );
                self.prepend_to_queue(bisect.deferred);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: second.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: second.pr_number,
                        reason: details,
                    },
                    land_effect,
                ])
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn narrow_failed_slice(
        &mut self,
        root_batch_id: BatchId,
        failed_batch_id: BatchId,
        base_sha: String,
        failed_slice: Vec<MergeTrainEntry>,
        deferred: Vec<MergeTrainEntry>,
        at_ms: u64,
        details: String,
    ) -> Result<Vec<MergeTrainEffect>, MergeTrainError> {
        match failed_slice.len() {
            0 => {
                self.prepend_to_queue(deferred);
                Ok(Vec::new())
            }
            1 => {
                let Some(culprit) = failed_slice.into_iter().next() else {
                    self.prepend_to_queue(deferred);
                    return Ok(Vec::new());
                };
                self.invalidate_proofs_for_pr(culprit.pr_number);
                self.metrics.bisect_ejected_total =
                    self.metrics.bisect_ejected_total.saturating_add(1);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::CulpritEjected,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(vec![culprit.pr_number])
                    .with_base_sha(base_sha)
                    .with_details(details.clone()),
                );
                self.prepend_to_queue(deferred);
                Ok(vec![
                    MergeTrainEffect::EjectCulprit {
                        pr_number: culprit.pr_number,
                        reason: EjectionReason::SingleCulprit,
                        details: details.clone(),
                    },
                    MergeTrainEffect::RemoveMergeTrainLabel {
                        pr_number: culprit.pr_number,
                        reason: details,
                    },
                ])
            }
            2 => {
                let pr_numbers: Vec<u64> = failed_slice.iter().map(|e| e.pr_number).collect();
                let mut iter = failed_slice.into_iter();
                let (Some(first), Some(second)) = (iter.next(), iter.next()) else {
                    self.prepend_to_queue(deferred);
                    return Ok(Vec::new());
                };
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(base_sha.clone())
                    .with_details(details),
                );
                let probe = vec![first.clone()];
                self.bisect = Some(BisectState {
                    root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::PairProbeFirst { first, second },
                    deferred,
                });
                self.maybe_launch_probe(probe, base_sha, at_ms)
            }
            len => {
                let pr_numbers: Vec<u64> = failed_slice.iter().map(|e| e.pr_number).collect();
                let mid = len / 2;
                let mut left = failed_slice;
                let right = left.split_off(mid);
                self.record_event(
                    MergeTrainEvent::new(
                        MergeTrainEventKind::BatchFailedBisecting,
                        self.event_repository(),
                        self.target_branch.clone(),
                        at_ms,
                    )
                    .with_batch_id(failed_batch_id)
                    .with_pr_numbers(pr_numbers)
                    .with_base_sha(base_sha.clone())
                    .with_details(details),
                );
                let probe = left.clone();
                self.bisect = Some(BisectState {
                    root_batch_id,
                    base_sha: base_sha.clone(),
                    phase: BisectPhase::ProbingLeft { left, right },
                    deferred,
                });
                self.maybe_launch_probe(probe, base_sha, at_ms)
            }
        }
    }
}
