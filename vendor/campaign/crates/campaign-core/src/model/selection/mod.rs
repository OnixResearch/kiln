mod choice;
mod decay;
#[cfg(test)]
mod tests;

pub use choice::SelectionMode;

const LABEL_SELECTION_PROFILE: &[u8] = b"selection-profile";
const DECAY_NONE: u32 = 1;
const DECAY_SUBTRACT_FROM_FIRST_RANK: u32 = 2;
const DECAY_RATIO_FROM_FIRST_RANK: u32 = 3;
const DECAY_POWER_OF_TWO_FROM_FIRST_RANK: u32 = 4;
const STOPPING_NO_FINDING_LIMIT: u32 = 1;
const STOPPING_FINDING_LIMIT: u32 = 2;
const IMPLEMENTATION_PRODUCTION_COMPILED: u32 = 1;
const IMPLEMENTATION_REFERENCE_EVIDENCE: u32 = 2;
/// Frame label of the Reason identity for the finding-limit policy stop.
const LABEL_FINDING_LIMIT_REASON: &[u8] = b"stopping-rule-finding-limit";

// r[impl campaign.selection.decay]
// r[impl campaign.methodology.policy]
#[derive(Clone, Debug, Eq, PartialEq)]
/// Named selection-count decay arithmetic that lowers the ranks of often-selected candidates;
/// its wire codes are fixed and framed into the selection profile identity.
// `SelectionCountDecay` is the published Campaign core API name of the decay rule.
pub enum SelectionCountDecay {
    /// Ranks are used unchanged.
    None,
    /// The first rank is lowered by `penalty_per_selection * selection_count` (checked).
    SubtractFromFirstRank {
        /// Positive penalty applied per prior selection of the candidate.
        penalty_per_selection: u64,
    },
    /// For a positive first rank `r`, use `floor(r * scale / (scale + selection_count))`.
    /// Nonpositive ranks are unchanged.
    RatioFromFirstRank {
        /// Positive denominator offset and numerator scale.
        scale: u64,
    },
    /// For a positive first rank, shift it right by `floor(selection_count / selections_per_halving)`
    /// (zero once the shift reaches the rank width). Nonpositive ranks are unchanged.
    PowerOfTwoFromFirstRank {
        /// Positive number of prior selections between halvings.
        selections_per_halving: u64,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
/// Declared stopping rule bound into the selection profile identity.
// r[impl campaign.fd.scheduling]
pub struct StoppingRule {
    /// Optional positive campaign finding count that requests a policy stop.
    pub finding_limit: Option<u64>,
    /// Optional positive run of observed results without discovery or strict guidance improvement.
    /// Only campaigns admitted with one outstanding selection may use this rule.
    pub saturation_limit: Option<u64>,
}

impl StoppingRule {
    /// Reason identity of the policy stop this rule requests.
    ///
    /// The identity is a `Reason`-kind BLAKE3 frame with label `stopping-rule-finding-limit` over the
    /// declared `finding_limit` (`u64`), so equal rules always name the same stop reason. Returns
    /// `None` when the rule declares no finding limit: findings then never stop the campaign.
    ///
    /// # Errors
    ///
    /// Returns a typed `CampaignError` if identity framing fails.
    pub fn policy_reason_id(&self) -> crate::error::CampaignResult<Option<crate::identity::Id>> {
        let Some(limit) = self.finding_limit else {
            return Ok(None);
        };
        let reason_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Reason,
            LABEL_FINDING_LIMIT_REASON,
            |writer| Ok(writer.u64(limit)),
        )?;
        debug_assert_eq!(reason_id.kind, crate::identity::IdKind::Reason);
        Ok(Some(reason_id))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Content-addressed selection profile.
// `SelectionProfile` is the published Campaign core API name of the selection profile.
pub struct SelectionProfile {
    /// Content-derived profile identity.
    pub profile_id: crate::identity::Id,
    /// Declared scheduling policy identity (`SchedulingProfile` kind), bound into the profile
    /// identity, decision plans, and receipts; the core compares it but does not interpret it.
    pub scheduling_policy_id: crate::identity::Id,
    /// Declared candidate admission policy identity (`AdmissionPolicy` kind), bound like
    /// `scheduling_policy_id`.
    pub admission_policy_id: crate::identity::Id,
    /// Declared duplicate-coalescing policy identity (`CoalescingPolicy` kind), bound like
    /// `scheduling_policy_id`.
    pub coalescing_policy_id: crate::identity::Id,
    /// Ranked or exploratory selection.
    pub mode: SelectionMode,
    /// Rank adjustment from each candidate's prior selection count.
    pub decay: SelectionCountDecay,
    /// Declared stopping rule.
    pub stopping: StoppingRule,
    /// Selected policy implementation; production planning rejects reference evidence.
    pub implementation: crate::discipline::PolicyImplementation,
}

impl SelectionProfile {
    /// Derives the content identity from every declared profile fact.
    ///
    /// # Errors
    ///
    /// Returns a typed `CampaignError` when a declared fact is missing, crossed, or invalid.
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_without_profile_id()?;
        self.profile_id = crate::identity::derive_id_with(
            crate::identity::IdKind::SelectionProfile,
            LABEL_SELECTION_PROFILE,
            |writer| {
                let writer = writer
                    .id(self.scheduling_policy_id)
                    .id(self.admission_policy_id)
                    .id(self.coalescing_policy_id);
                let writer = choice::write_mode(writer, &self.mode)?;
                let writer = match &self.decay {
                    SelectionCountDecay::None => writer.u32(DECAY_NONE),
                    SelectionCountDecay::SubtractFromFirstRank {
                        penalty_per_selection,
                    } => writer
                        .u32(DECAY_SUBTRACT_FROM_FIRST_RANK)
                        .u64(*penalty_per_selection),
                    SelectionCountDecay::RatioFromFirstRank { scale } => {
                        writer.u32(DECAY_RATIO_FROM_FIRST_RANK).u64(*scale)
                    }
                    SelectionCountDecay::PowerOfTwoFromFirstRank {
                        selections_per_halving,
                    } => writer
                        .u32(DECAY_POWER_OF_TWO_FROM_FIRST_RANK)
                        .u64(*selections_per_halving),
                };
                let writer = match self.stopping.finding_limit {
                    None => writer.u32(STOPPING_NO_FINDING_LIMIT),
                    Some(limit) => writer.u32(STOPPING_FINDING_LIMIT).u64(limit),
                };
                let writer = match &self.implementation {
                    crate::discipline::PolicyImplementation::ProductionCompiled { policy_id } => {
                        writer
                            .u32(IMPLEMENTATION_PRODUCTION_COMPILED)
                            .id(*policy_id)
                    }
                    crate::discipline::PolicyImplementation::ReferenceEvidence { reference_id } => {
                        writer
                            .u32(IMPLEMENTATION_REFERENCE_EVIDENCE)
                            .id(*reference_id)
                    }
                };
                Ok(match self.stopping.saturation_limit {
                    None => writer,
                    Some(limit) => writer.u64(limit),
                })
            },
        )?;
        debug_assert_eq!(
            self.profile_id.kind,
            crate::identity::IdKind::SelectionProfile
        );
        debug_assert!(!self.profile_id.is_absent());
        Ok(self)
    }

    /// Validates every declared fact and re-derives the profile identity.
    ///
    /// # Errors
    ///
    /// Returns a typed `CampaignError` when a fact is invalid or `MalformedIdentity` when
    /// the supplied identity differs from the content-derived one.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.profile_id
            .require_kind(crate::identity::IdKind::SelectionProfile)?;
        let derived = self.clone().derive()?;
        if derived.profile_id != self.profile_id {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }

    fn validate_without_profile_id(&self) -> crate::error::CampaignResult<()> {
        self.scheduling_policy_id
            .require_kind(crate::identity::IdKind::SchedulingProfile)?;
        self.admission_policy_id
            .require_kind(crate::identity::IdKind::AdmissionPolicy)?;
        self.coalescing_policy_id
            .require_kind(crate::identity::IdKind::CoalescingPolicy)?;
        choice::validate_mode(&self.mode)?;
        if matches!(
            self.decay,
            SelectionCountDecay::SubtractFromFirstRank {
                penalty_per_selection: 0
            } | SelectionCountDecay::RatioFromFirstRank { scale: 0 }
                | SelectionCountDecay::PowerOfTwoFromFirstRank {
                    selections_per_halving: 0
                }
        ) {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        if self.stopping.finding_limit == Some(0) || self.stopping.saturation_limit == Some(0) {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        match &self.implementation {
            crate::discipline::PolicyImplementation::ProductionCompiled { policy_id } => {
                policy_id.require_kind(crate::identity::IdKind::Policy)?;
            }
            crate::discipline::PolicyImplementation::ReferenceEvidence { reference_id } => {
                reference_id.require_kind(crate::identity::IdKind::Policy)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// A consumer's request for the next decision, built against the current state and the
/// Choregraph head the consumer expects to append to.
///
/// Planning refuses a request whose campaign or state is not current, and one whose expected
/// generation or head differs from the supplied projection binding (`StaleProjection`).
// `SelectionRequest` is the published Campaign core API name of the selection request.
pub struct SelectionRequest {
    /// Consumer request identity (`Request` kind), bound into the decision's receipt.
    pub request_id: crate::identity::Id,
    /// Campaign the request is for.
    pub campaign_id: crate::identity::Id,
    /// Current frontier state the request was built against.
    pub state_id: crate::identity::Id,
    /// Selection profile that decides how to pick.
    pub profile: SelectionProfile,
    /// Entropy ticket: required for both exploratory modes and refused for ranked mode.
    pub entropy: Option<super::entropy::EntropyTicket>,
    /// Control-branch generation the consumer expects the decision to build on.
    pub expected_generation: u64,
    /// Control-branch head the consumer expects the decision to build on.
    pub expected_head_id: crate::identity::Id,
}
