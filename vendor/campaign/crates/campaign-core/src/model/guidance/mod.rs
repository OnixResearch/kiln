mod dynamics;
pub use dynamics::{GuidanceDynamics, derive_revision_invalidation_id};

const LABEL_GUIDANCE: &[u8] = b"guidance";

#[derive(Clone, Debug, Eq, PartialEq)]
/// Consumer-supplied score of one candidate: opaque integer ranks the core compares only.
// r[impl campaign.guidance]
// `GuidanceRecord` is the published Campaign core API name of the guidance record.
pub struct GuidanceRecord {
    /// Content identity derived by [`GuidanceRecord::derive`].
    pub guidance_id: crate::identity::Id,
    /// Campaign the guidance belongs to.
    pub campaign_id: crate::identity::Id,
    /// Candidate the ranks score.
    pub candidate_id: crate::identity::Id,
    /// Consumer-chosen generation; a successor that adds a record needs a higher one than the latest.
    pub generation: u64,
    /// Integer ranks compared lexicographically from the first dimension, higher first. Non-empty,
    /// bounded in count and magnitude by the admission, and of the length the campaign's first
    /// record fixed.
    pub ranks: alloc::vec::Vec<i64>,
    /// Consumer facts the ranks were computed from; opaque to the core.
    pub source_facts_id: crate::identity::Id,
    /// Ordering profile of the ranks; must equal the admission's guidance profile.
    pub ordering_profile_id: crate::identity::Id,
    /// Adapter that prepared the record; must equal the admission's adapter.
    pub adapter_id: crate::identity::Id,
}

impl GuidanceRecord {
    /// Checks the record's identity kinds and non-empty ranks, then fills in the derived
    /// `guidance_id`.
    ///
    /// Rank bounds, rank shape, and profile and adapter matches are checked at admission.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind campaign,
    /// candidate, source-facts, ordering-profile, or adapter identity, `InvalidGuidanceShape` for
    /// empty ranks, and `ArithmeticOverflow` when the rank count has no `u64` representation.
    // r[impl campaign.guidance]
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_without_guidance_id()?;
        self.guidance_id = crate::identity::derive_id_with(
            crate::identity::IdKind::GuidanceRecord,
            LABEL_GUIDANCE,
            |mut writer| {
                writer = writer.id(self.campaign_id);
                writer = writer.id(self.candidate_id);
                writer = writer.u64(self.generation);
                writer = writer.seq_len(crate::identity::usize_to_u64(self.ranks.len())?);
                for rank in &self.ranks {
                    writer = writer.i64(*rank);
                }
                writer = writer.id(self.source_facts_id);
                writer = writer.id(self.ordering_profile_id);
                writer = writer.id(self.adapter_id);
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks that the record belongs to `campaign_id` and its `guidance_id` matches its content.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind identity,
    /// `CrossedIdentity` for another campaign, any error of [`GuidanceRecord::derive`], and
    /// `MalformedIdentity` when `guidance_id` differs from the re-derived identity.
    pub fn validate(&self, campaign_id: crate::identity::Id) -> crate::error::CampaignResult<()> {
        self.guidance_id
            .require_kind(crate::identity::IdKind::GuidanceRecord)?;
        if self.campaign_id != campaign_id {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        let derived = self.clone().derive()?;
        if derived.guidance_id != self.guidance_id {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }

    fn validate_without_guidance_id(&self) -> crate::error::CampaignResult<()> {
        self.campaign_id
            .require_kind(crate::identity::IdKind::Campaign)?;
        self.candidate_id
            .require_kind(crate::identity::IdKind::Candidate)?;
        if self.ranks.is_empty() {
            return Err(crate::error::CampaignError::InvalidGuidanceShape);
        }
        self.source_facts_id
            .require_kind(crate::identity::IdKind::SourceFacts)?;
        self.ordering_profile_id
            .require_kind(crate::identity::IdKind::GuidanceProfile)?;
        self.adapter_id
            .require_kind(crate::identity::IdKind::Adapter)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// `GuidanceAdmitted` control event: the core-built record of one admitted guidance record.
// `GuidanceEvent` is the published Campaign core API name of the guidance event.
pub struct GuidanceEvent {
    /// Control event identity; see [`GuidanceEvent::expected_event_id`].
    pub event_id: crate::identity::Id,
    /// Campaign the guidance belongs to.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the guidance was admitted against.
    pub state_before_id: crate::identity::Id,
    /// The admitted guidance record.
    pub guidance: GuidanceRecord,
    /// Dynamic by which the guidance entered the frontier.
    pub dynamics: GuidanceDynamics,
    /// `AdmissionOutcomes` identity of the recorded dynamic, bound by receipts.
    pub admission_outcomes_id: crate::identity::Id,
}

impl GuidanceEvent {
    /// Derives the control event identity from the guidance record and its recorded outcome.
    ///
    /// # Errors
    ///
    /// Returns a typed `CampaignError` when a bound identity is missing or framing fails.
    pub fn expected_event_id(&self) -> crate::error::CampaignResult<crate::identity::Id> {
        super::events::derive_event_id(
            &super::events::ControlEventKind::GuidanceAdmitted,
            self.campaign_id,
            self.state_before_id,
            &[self.guidance.guidance_id, self.admission_outcomes_id],
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Explicit revision request that invalidates the latest guidance record of one candidate.
///
/// Unlike plain guidance admission, a revision needs only a higher generation, so its ranks may
/// be equal to or worse than those of the record it replaces.
// `GuidanceRevisionRequest` is the published Campaign core API name of the revision request.
pub struct GuidanceRevisionRequest {
    /// Candidate whose latest guidance is revised.
    pub candidate_id: crate::identity::Id,
    /// Successor record with a higher generation and any valid ranks.
    pub successor: GuidanceRecord,
    /// Latest guidance record that the revision invalidates.
    pub invalidated_guidance_id: crate::identity::Id,
    /// Bounded consumer reason identity.
    pub reason_id: crate::identity::Id,
}
