mod coalescing;
mod denial;
pub use coalescing::{
    AdmissionDecision, AdmissionOutcome, AdmissionRule, DuplicateCandidateRule,
    derive_admission_outcomes_id,
};
pub use denial::{AdmissionRefusal, AdmissionRefusalReason, DuplicateOrigin};

const LABEL_CANDIDATE: &[u8] = b"candidate";

#[derive(Clone, Debug, Eq, PartialEq)]
/// One option the consumer proposes for the frontier, reusable across selections.
///
/// The consumer supplies every field except `candidate_id`, which [`Self::derive`] computes from
/// the rest (`r[campaign.candidate_admission]`).
// r[impl campaign.candidate_admission]
pub struct CandidateRecord {
    /// Candidate identity, derived over every other field.
    pub candidate_id: crate::identity::Id,
    /// Campaign the candidate belongs to.
    pub campaign_id: crate::identity::Id,
    /// Root or child moment the candidate's operations explore from.
    pub parent_moment_id: crate::identity::Id,
    /// Consumer operation profile the candidate runs under.
    pub operation_profile_id: crate::identity::Id,
    /// Operation schema the candidate's operations follow; admission requires a supported schema.
    pub operation_schema_id: crate::identity::Id,
    /// Consumer adapter that proposed the candidate; admission requires the campaign's adapter.
    pub source_adapter_id: crate::identity::Id,
    /// Exploration depth: the parent moment's depth plus one, at most the admitted depth bound.
    pub depth: u64,
    /// Cost profile the declared costs come from.
    pub cost_profile_id: crate::identity::Id,
    /// Nonzero cost per resource dimension charged on each selection, unique by dimension and in
    /// canonical dimension order after [`Self::derive`].
    pub declared_costs: alloc::vec::Vec<super::bounds::ResourceAmount>,
    /// Policy that generates each selection's concrete operation, so admission needs no concrete
    /// operation or child moments (`r[campaign.candidate_admission.batch]`).
    pub operation_generation_profile_id: crate::identity::Id,
}

impl CandidateRecord {
    /// Checks the record's identity kinds and costs, sorts `declared_costs` by dimension, and
    /// derives `candidate_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when an identity field or cost dimension is
    /// absent or of the wrong kind, `InvalidCostProfile` when `declared_costs` is empty or holds a
    /// zero amount, and `DuplicateIdentity` when a cost dimension repeats.
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_without_candidate_id()?;
        self.declared_costs.sort_by_key(|cost| cost.dimension_id);
        self.candidate_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Candidate,
            LABEL_CANDIDATE,
            |mut writer| {
                writer = writer.id(self.campaign_id);
                writer = writer.id(self.parent_moment_id);
                writer = writer.id(self.operation_profile_id);
                writer = writer.id(self.operation_schema_id);
                writer = writer.id(self.source_adapter_id);
                writer = writer.u64(self.depth);
                writer = writer.id(self.cost_profile_id);
                writer = super::bounds::write_resources(writer, &self.declared_costs)?;
                writer = writer.id(self.operation_generation_profile_id);
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks that a supplied record belongs to `campaign_id` and equals its own derivation.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `candidate_id` is not a candidate
    /// identity, `CrossedIdentity` when the record names another campaign, every error of
    /// [`Self::derive`], and `MalformedIdentity` when `candidate_id` or the cost order differs
    /// from the derivation.
    pub fn validate(&self, campaign_id: crate::identity::Id) -> crate::error::CampaignResult<()> {
        self.candidate_id
            .require_kind(crate::identity::IdKind::Candidate)?;
        if self.campaign_id != campaign_id {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        let derived = self.clone().derive()?;
        if derived.candidate_id != self.candidate_id
            || derived.declared_costs != self.declared_costs
        {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }

    fn validate_without_candidate_id(&self) -> crate::error::CampaignResult<()> {
        self.campaign_id
            .require_kind(crate::identity::IdKind::Campaign)?;
        self.parent_moment_id.require_kind_any(&[
            crate::identity::IdKind::RootMoment,
            crate::identity::IdKind::ChildMoment,
        ])?;
        self.operation_profile_id
            .require_kind(crate::identity::IdKind::OperationProfile)?;
        self.operation_schema_id
            .require_kind(crate::identity::IdKind::OperationSchema)?;
        self.source_adapter_id
            .require_kind(crate::identity::IdKind::Adapter)?;
        self.cost_profile_id
            .require_kind(crate::identity::IdKind::CostProfile)?;
        self.operation_generation_profile_id
            .require_kind(crate::identity::IdKind::Policy)?;
        if self.declared_costs.is_empty() {
            return Err(crate::error::CampaignError::InvalidCostProfile);
        }
        let mut ids = alloc::vec::Vec::with_capacity(self.declared_costs.len());
        for cost in &self.declared_costs {
            cost.validate()?;
            if cost.amount == 0 {
                return Err(crate::error::CampaignError::InvalidCostProfile);
            }
            ids.push(cost.dimension_id);
        }
        ids.sort();
        if !crate::identity::unique_sorted_ids(&ids) {
            return Err(crate::error::CampaignError::DuplicateIdentity);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Control event that admits one candidate batch under the declared admission and coalescing
/// policies, recording an outcome for every submitted candidate.
pub struct CandidateBatchEvent {
    /// Control event identity; see [`Self::expected_event_id`].
    pub event_id: crate::identity::Id,
    /// Campaign the batch belongs to.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the batch was admitted against.
    pub state_before_id: crate::identity::Id,
    /// Admitted candidates in canonical identity order; coalesced duplicates are omitted.
    pub candidates: alloc::vec::Vec<CandidateRecord>,
    /// Declared admission rule that decided every outcome.
    pub admission_rule: AdmissionRule,
    /// Admission policy identity derived from `admission_rule`.
    pub admission_policy_id: crate::identity::Id,
    /// Declared `CoalescingPolicy` identity of the submission, bound by the event and receipts.
    pub coalescing_policy_id: crate::identity::Id,
    /// One outcome per submitted candidate in canonical identity order.
    pub outcomes: alloc::vec::Vec<AdmissionOutcome>,
    /// `AdmissionOutcomes` identity over `outcomes`, bound by receipts.
    pub admission_outcomes_id: crate::identity::Id,
}

impl CandidateBatchEvent {
    /// Derives the control event identity from the admitted candidates, policies, and outcomes.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `campaign_id` is absent or not a
    /// campaign identity, and `ArithmeticOverflow` when the identity list length has no `u64`
    /// representation.
    pub fn expected_event_id(&self) -> crate::error::CampaignResult<crate::identity::Id> {
        let mut ids = alloc::vec::Vec::with_capacity(self.candidates.len());
        for candidate in &self.candidates {
            ids.push(candidate.candidate_id);
        }
        ids.push(self.admission_policy_id);
        ids.push(self.coalescing_policy_id);
        ids.push(self.admission_outcomes_id);
        super::events::derive_event_id(
            &super::events::ControlEventKind::CandidatesAdmitted,
            self.campaign_id,
            self.state_before_id,
            &ids,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Where a candidate stands in the frontier; only a `Retained` candidate can be selected.
pub enum CandidateStatus {
    /// Admitted and still in the frontier; the state of every newly admitted candidate.
    Retained,
    /// Withdrawn by an accepted retirement event; never selected again.
    Retired {
        /// Bounded reason identity for retirement.
        reason_id: crate::identity::Id,
    },
    /// Removed from the frontier by an accepted prune event.
    Pruned {
        /// Prune plan identity that removed the candidate from the frontier.
        prune_plan_id: crate::identity::Id,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// One admitted candidate with what the frontier tracks about it, in canonical candidate order.
pub struct CandidateState {
    /// The admitted record, unchanged since admission.
    pub candidate: CandidateRecord,
    /// Whether the candidate is retained, retired, or pruned.
    pub status: CandidateStatus,
    /// Number of published selections of this candidate; selection profiles may adjust its ranks
    /// by this count (`r[campaign.selection.decay]`).
    pub selection_count: u64,
    /// Most recently admitted guidance record; `None` until the consumer scores the candidate,
    /// and a candidate without guidance cannot be selected.
    pub latest_guidance: Option<super::guidance::GuidanceRecord>,
}

trait RequireAnyKind {
    fn require_kind_any(
        self,
        kinds: &[crate::identity::IdKind],
    ) -> crate::error::CampaignResult<Self>
    where
        Self: Sized;
}

impl RequireAnyKind for crate::identity::Id {
    fn require_kind_any(
        self,
        kinds: &[crate::identity::IdKind],
    ) -> crate::error::CampaignResult<Self> {
        if self.is_absent() {
            return Err(crate::error::CampaignError::MissingIdentity);
        }
        if kinds.contains(&self.kind) {
            return Ok(self);
        }
        Err(crate::error::CampaignError::CrossedIdentity)
    }
}
