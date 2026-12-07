//! Durable continuation state transitions and pacing decisions.

use alloc::string::ToString;

/// Durable continuation state of one campaign. It holds wake demand and
/// pacing only: selection, claims, effects and progress stay with their owners.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuationRecord {
    pub schema: alloc::string::String,
    pub campaign_id: alloc::string::String,
    /// Kinds of hints not yet consumed by a completed batch.
    pub demand: alloc::collections::BTreeSet<super::model::WakeKind>,
    /// Incremented by every recorded hint.
    pub demand_sequence: u64,
    /// Hints up to this sequence were consumed by a completed batch.
    pub consumed_sequence: u64,
    pub highest_hinted_version: Option<u64>,
    pub last_outcome: Option<super::model::BatchOutcome>,
    pub last_batch_ms: Option<u64>,
    /// Campaign store version after the last batch; `None` forces a reread.
    pub last_store_version: Option<u64>,
    pub consecutive_failures: u32,
    /// No batch runs before this time.
    pub next_eligible_ms: u64,
    pub batches: u64,
}

impl ContinuationRecord {
    #[must_use]
    pub fn new(campaign_id: &str) -> Self {
        Self {
            schema: super::model::CONTINUATION_SCHEMA.to_string(),
            campaign_id: campaign_id.to_string(),
            demand: alloc::collections::BTreeSet::new(),
            demand_sequence: 0,
            consumed_sequence: 0,
            highest_hinted_version: None,
            last_outcome: None,
            last_batch_ms: None,
            last_store_version: None,
            consecutive_failures: 0,
            next_eligible_ms: 0,
            batches: 0,
        }
    }

    /// Revalidate a record that may have arrived through serde.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.schema != super::model::CONTINUATION_SCHEMA
            || self.campaign_id.trim().is_empty()
            || self.campaign_id.len() > crate::campaign::MAX_ID_BYTES
            || self.campaign_id.chars().any(char::is_control)
        {
            return Err(crate::types::Diagnostic::new(
                "continuation_record_invalid",
                "continuation",
                "continuation record schema or campaign identity is invalid",
            ));
        }
        if self.consumed_sequence > self.demand_sequence
            || self.pending_demand() == self.demand.is_empty()
        {
            return Err(crate::types::Diagnostic::new(
                "continuation_record_invalid",
                "continuation.demand",
                "pending demand must be exactly the hints after the consumed sequence",
            ));
        }
        Ok(())
    }

    /// Whether a hint arrived that no completed batch has consumed.
    #[must_use]
    pub fn pending_demand(&self) -> bool {
        self.consumed_sequence < self.demand_sequence
    }

    // r[impl kiln.implementation.campaign.continuation.scenario.coalesce]
    /// Coalesce one hint: duplicate and out-of-order hints only extend the
    /// pending demand. An operator hint also clears the failure budget.
    pub fn record_hint(&mut self, hint: super::model::WakeHint) {
        self.demand.insert(hint.kind);
        self.demand_sequence = self.demand_sequence.saturating_add(1);
        if let Some(version) = hint.observed_version {
            self.highest_hinted_version = Some(
                self.highest_hinted_version
                    .map_or(version, |highest| highest.max(version)),
            );
        }
        if hint.kind == super::model::WakeKind::Operator {
            self.consecutive_failures = 0;
            self.next_eligible_ms = 0;
        }
    }

    // r[impl kiln.implementation.campaign.continuation]
    // r[impl kiln.implementation.campaign.continuation.scenario.idle]
    // r[impl kiln.implementation.campaign.continuation.scenario.pause]
    /// Decide the next continuation step for one canonical snapshot.
    #[must_use]
    pub fn decide(
        &self,
        view: super::model::CampaignView,
        now_ms: u64,
        policy: &super::model::ContinuationPolicy,
    ) -> super::model::ContinuationStep {
        if let Some(step) = self.decide_gate(view, now_ms, policy) {
            return step;
        }
        if self.last_outcome == Some(super::model::BatchOutcome::OperationLimit) {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::OperationLimit,
            };
        }
        if self.pending_demand() {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::WakeDemand,
            };
        }
        if self.last_outcome == Some(super::model::BatchOutcome::Failed) {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::Retry,
            };
        }
        let Some(last_batch_ms) = self.last_batch_ms else {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::FirstStep,
            };
        };
        if self.last_store_version != Some(view.store_version) {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::VersionChanged,
            };
        }
        let rescan = last_batch_ms.saturating_add(policy.rescan_interval_ms);
        if now_ms >= rescan {
            return super::model::ContinuationStep::Drive {
                reason: super::model::DriveReason::Rescan,
            };
        }
        super::model::ContinuationStep::Wait {
            reason: super::model::WaitReason::AwaitingObservation,
            until_ms: Some(rescan),
        }
    }

    fn decide_gate(
        &self,
        view: super::model::CampaignView,
        now_ms: u64,
        policy: &super::model::ContinuationPolicy,
    ) -> Option<super::model::ContinuationStep> {
        if view.complete {
            return Some(super::model::ContinuationStep::Stop {
                reason: super::model::StopReason::Complete,
            });
        }
        if view.cancelled && !view.unapplied_effect {
            return Some(super::model::ContinuationStep::Stop {
                reason: super::model::StopReason::Cancelled,
            });
        }
        if self.consecutive_failures >= policy.max_consecutive_failures {
            return Some(super::model::ContinuationStep::Stop {
                reason: super::model::StopReason::FailureBudgetExhausted,
            });
        }
        if now_ms < self.next_eligible_ms {
            return Some(super::model::ContinuationStep::Wait {
                reason: super::model::WaitReason::Backoff,
                until_ms: Some(self.next_eligible_ms),
            });
        }
        // Admission is closed while paused or cancelled, but a retained effect
        // still reconciles on news or the rescan; the driver selects it first.
        if view.paused && !view.unapplied_effect {
            return Some(super::model::ContinuationStep::Wait {
                reason: super::model::WaitReason::Paused,
                until_ms: None,
            });
        }
        None
    }

    // r[impl kiln.implementation.campaign.continuation.scenario.backoff]
    /// Record one batch. `consumed_sequence` is the demand sequence read before
    /// the batch, so a hint recorded during it stays pending. Only a failure
    /// counts against the budget; a stale version forces a reread and keeps
    /// the demand.
    pub fn apply_outcome(
        &mut self,
        outcome: super::model::BatchOutcome,
        store_version: u64,
        consumed_sequence: u64,
        now_ms: u64,
        policy: &super::model::ContinuationPolicy,
    ) {
        self.batches = self.batches.saturating_add(1);
        self.last_batch_ms = Some(now_ms);
        self.last_outcome = Some(outcome);
        match outcome {
            super::model::BatchOutcome::StaleVersion => self.last_store_version = None,
            super::model::BatchOutcome::Failed => {
                self.last_store_version = Some(store_version);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.next_eligible_ms =
                    now_ms.saturating_add(policy.backoff_ms(self.consecutive_failures));
            }
            super::model::BatchOutcome::OperationLimit
            | super::model::BatchOutcome::Waiting
            | super::model::BatchOutcome::AwaitingOwner
            | super::model::BatchOutcome::AdmissionRefused
            | super::model::BatchOutcome::Paused
            | super::model::BatchOutcome::NeedsReplan
            | super::model::BatchOutcome::Cancelled
            | super::model::BatchOutcome::Complete => {
                self.last_store_version = Some(store_version);
                self.consecutive_failures = 0;
                self.next_eligible_ms = 0;
                let through = consumed_sequence.min(self.demand_sequence);
                self.consumed_sequence = self.consumed_sequence.max(through);
                if !self.pending_demand() {
                    self.demand.clear();
                }
            }
        }
    }
}
