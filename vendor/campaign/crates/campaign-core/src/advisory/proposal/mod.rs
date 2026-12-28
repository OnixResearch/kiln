//! Advisory proposals: an advisor's untrusted control actions, bound to the brief it read.

mod framing;

#[derive(Clone, Debug, Eq, PartialEq)]
/// One proposed retirement of a candidate; review admits it with consumer origin.
// `AdvisoryRetirement` is the published Campaign core API name of one proposed retirement.
pub struct AdvisoryRetirement {
    /// The retained candidate to retire.
    pub candidate_id: crate::identity::Id,
    /// Bounded `Reason`-kind identity of the retirement.
    pub reason_id: crate::identity::Id,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// One proposed explicit prune; review admits it as a caller list without a retention profile.
// `AdvisoryPrune` is the published Campaign core API name of one proposed prune.
pub struct AdvisoryPrune {
    /// Retained candidates without outstanding selections to prune; [`AdvisoryProposal::derive`]
    /// sorts them canonically.
    pub candidates: alloc::vec::Vec<crate::identity::Id>,
    /// Bounded `Reason`-kind identity of the prune.
    pub reason_id: crate::identity::Id,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// An advisor's proposal: untrusted control actions bound to the brief it was made from.
///
/// Review admits the actions in canonical action order (the candidate batch, guidance,
/// revisions, retirements, the prune, then the stop request) and each list in canonical
/// identity order, so equal proposals in any input order have equal identities and admit equal
/// control events. Advisor reasoning and output stay with the consumer; the proposal binds only
/// the opaque identity of the output it was converted from.
// r[impl campaign.advisory.review.order]
// `AdvisoryProposal` is the published Campaign core API name of one advisory proposal.
pub struct AdvisoryProposal {
    /// Content identity derived by [`AdvisoryProposal::derive`].
    pub proposal_id: crate::identity::Id,
    /// Campaign the proposal is for.
    pub campaign_id: crate::identity::Id,
    /// Frontier state of the brief the proposal was made from.
    pub state_id: crate::identity::Id,
    /// Brief the proposal was made from.
    pub brief_id: crate::identity::Id,
    /// Mandate the proposal claims.
    pub mandate_id: crate::identity::Id,
    /// Advisor the proposal claims to come from; Campaign does not authenticate it.
    pub advisor_id: crate::identity::Id,
    /// Opaque consumer identity of the advisor output the proposal was converted from.
    pub source_facts_id: crate::identity::Id,
    /// Records of one candidate batch; empty for no batch.
    pub candidates: alloc::vec::Vec<crate::model::CandidateRecord>,
    /// Guidance records, admitted as discoveries, strict improvements, or coalesced duplicates.
    pub guidance: alloc::vec::Vec<crate::model::GuidanceRecord>,
    /// Explicit guidance revisions.
    pub revisions: alloc::vec::Vec<crate::model::GuidanceRevisionRequest>,
    /// Consumer-origin retirements.
    pub retirements: alloc::vec::Vec<AdvisoryRetirement>,
    /// One explicit prune, if proposed.
    pub prune: Option<AdvisoryPrune>,
    /// `Reason`-kind identity of one consumer stop request, if proposed.
    pub stop_reason_id: Option<crate::identity::Id>,
}

impl AdvisoryProposal {
    /// Checks the bound identities, derives every record identity, sorts every action list
    /// canonically, and fills in the derived `proposal_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind binding,
    /// candidate, guidance, or reason identity, the typed errors of [`CandidateRecord::derive`]
    /// and [`GuidanceRecord::derive`], and `ArithmeticOverflow` when a list length has no `u64`
    /// representation.
    ///
    /// [`CandidateRecord::derive`]: crate::model::CandidateRecord::derive
    /// [`GuidanceRecord::derive`]: crate::model::GuidanceRecord::derive
    // r[impl campaign.advisory.review.order]
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        check_bindings(&self)?;
        self.candidates = derived_candidates(self.candidates)?;
        self.guidance = derived_guidance(self.guidance)?;
        self.revisions = derived_revisions(self.revisions)?;
        self.retirements = checked_retirements(self.retirements)?;
        self.prune = self.prune.map(checked_prune).transpose()?;
        if let Some(reason_id) = self.stop_reason_id {
            reason_id.require_kind(crate::identity::IdKind::Reason)?;
        }
        self.proposal_id = framing::derive_identity(&self)?;
        Ok(self)
    }

    /// Checks that the proposal is canonical and that `proposal_id` matches its content.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind proposal
    /// identity, any error of [`AdvisoryProposal::derive`], and `MalformedIdentity` when the
    /// proposal differs from its re-derivation, such as for an unsorted list or another identity.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.proposal_id
            .require_kind(crate::identity::IdKind::AdvisoryProposal)?;
        let derived = self.clone().derive()?;
        if derived != *self {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }

    /// Records of `action` that the proposal holds: candidate records for the batch, prune
    /// targets for the prune, one for a stop request, and actions otherwise.
    ///
    /// # Errors
    ///
    /// Returns `ArithmeticOverflow` when the count has no `u64` representation.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "ADVISORY owns the closed action vocabulary; a new action needs an explicit count"
        )
    )]
    pub fn count(&self, action: super::AdvisoryActionKind) -> crate::error::CampaignResult<u64> {
        let count = match action {
            super::AdvisoryActionKind::CandidateBatch => self.candidates.len(),
            super::AdvisoryActionKind::Guidance => self.guidance.len(),
            super::AdvisoryActionKind::Revision => self.revisions.len(),
            super::AdvisoryActionKind::Retirement => self.retirements.len(),
            super::AdvisoryActionKind::Prune => self
                .prune
                .as_ref()
                .map_or(crate::model::EMPTY_COUNT, |prune| prune.candidates.len()),
            super::AdvisoryActionKind::Stop => usize::from(self.stop_reason_id.is_some()),
        };
        crate::identity::usize_to_u64(count)
    }

    /// Whether the proposal holds an action of `action`; a proposed prune counts even without
    /// targets.
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "ADVISORY owns the closed action vocabulary; a new action needs an explicit presence rule"
        )
    )]
    pub const fn holds(&self, action: super::AdvisoryActionKind) -> bool {
        match action {
            super::AdvisoryActionKind::CandidateBatch => !self.candidates.is_empty(),
            super::AdvisoryActionKind::Guidance => !self.guidance.is_empty(),
            super::AdvisoryActionKind::Revision => !self.revisions.is_empty(),
            super::AdvisoryActionKind::Retirement => !self.retirements.is_empty(),
            super::AdvisoryActionKind::Prune => self.prune.is_some(),
            super::AdvisoryActionKind::Stop => self.stop_reason_id.is_some(),
        }
    }
}

/// Checks the kinds of the identities that bind a proposal.
fn check_bindings(proposal: &AdvisoryProposal) -> crate::error::CampaignResult<()> {
    let bindings = [
        (proposal.campaign_id, crate::identity::IdKind::Campaign),
        (proposal.state_id, crate::identity::IdKind::State),
        (proposal.brief_id, crate::identity::IdKind::AdvisoryBrief),
        (
            proposal.mandate_id,
            crate::identity::IdKind::AdvisoryMandate,
        ),
        (proposal.advisor_id, crate::identity::IdKind::Advisor),
        (
            proposal.source_facts_id,
            crate::identity::IdKind::SourceFacts,
        ),
    ];
    for (id, kind) in bindings {
        id.require_kind(kind)?;
    }
    debug_assert_eq!(proposal.campaign_id.kind, crate::identity::IdKind::Campaign);
    debug_assert_eq!(proposal.advisor_id.kind, crate::identity::IdKind::Advisor);
    Ok(())
}

fn derived_candidates(
    records: alloc::vec::Vec<crate::model::CandidateRecord>,
) -> crate::error::CampaignResult<alloc::vec::Vec<crate::model::CandidateRecord>> {
    let mut derived = records
        .into_iter()
        .map(crate::model::CandidateRecord::derive)
        .collect::<crate::error::CampaignResult<alloc::vec::Vec<_>>>()?;
    derived.sort_by_key(|record| record.candidate_id);
    Ok(derived)
}

fn derived_guidance(
    records: alloc::vec::Vec<crate::model::GuidanceRecord>,
) -> crate::error::CampaignResult<alloc::vec::Vec<crate::model::GuidanceRecord>> {
    let mut derived = records
        .into_iter()
        .map(crate::model::GuidanceRecord::derive)
        .collect::<crate::error::CampaignResult<alloc::vec::Vec<_>>>()?;
    derived.sort_by_key(|record| (record.candidate_id, record.guidance_id));
    Ok(derived)
}

fn derived_revisions(
    requests: alloc::vec::Vec<crate::model::GuidanceRevisionRequest>,
) -> crate::error::CampaignResult<alloc::vec::Vec<crate::model::GuidanceRevisionRequest>> {
    let mut derived = requests
        .into_iter()
        .map(derived_revision)
        .collect::<crate::error::CampaignResult<alloc::vec::Vec<_>>>()?;
    derived.sort_by_key(|request| {
        (
            request.candidate_id,
            request.successor.guidance_id,
            request.invalidated_guidance_id,
            request.reason_id,
        )
    });
    Ok(derived)
}

fn derived_revision(
    mut request: crate::model::GuidanceRevisionRequest,
) -> crate::error::CampaignResult<crate::model::GuidanceRevisionRequest> {
    request
        .candidate_id
        .require_kind(crate::identity::IdKind::Candidate)?;
    request
        .invalidated_guidance_id
        .require_kind(crate::identity::IdKind::GuidanceRecord)?;
    request
        .reason_id
        .require_kind(crate::identity::IdKind::Reason)?;
    request.successor = request.successor.derive()?;
    Ok(request)
}

fn checked_retirements(
    retirements: alloc::vec::Vec<AdvisoryRetirement>,
) -> crate::error::CampaignResult<alloc::vec::Vec<AdvisoryRetirement>> {
    for retirement in &retirements {
        retirement
            .candidate_id
            .require_kind(crate::identity::IdKind::Candidate)?;
        retirement
            .reason_id
            .require_kind(crate::identity::IdKind::Reason)?;
    }
    let mut sorted = retirements;
    sorted.sort_by_key(|retirement| (retirement.candidate_id, retirement.reason_id));
    Ok(sorted)
}

fn checked_prune(mut prune: AdvisoryPrune) -> crate::error::CampaignResult<AdvisoryPrune> {
    for candidate_id in &prune.candidates {
        candidate_id.require_kind(crate::identity::IdKind::Candidate)?;
    }
    prune
        .reason_id
        .require_kind(crate::identity::IdKind::Reason)?;
    prune.candidates.sort();
    Ok(prune)
}
