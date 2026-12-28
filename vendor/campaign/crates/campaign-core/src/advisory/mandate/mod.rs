//! Advisory terms and the mandate that binds them to one campaign and one advisor.

/// Frame label of every mandate identity.
const FRAME_LABEL: &[u8] = b"advisory-mandate-v1";

const CODE_CANDIDATE_BATCH: u32 = 1;
const CODE_GUIDANCE: u32 = 2;
const CODE_REVISION: u32 = 3;
const CODE_RETIREMENT: u32 = 4;
const CODE_PRUNE: u32 = 5;
const CODE_STOP: u32 = 6;

/// Length in bytes of the longest action name returned by [`AdvisoryActionKind::name`].
const LONGEST_NAME_LENGTH: usize = 15;

/// Width of the grant window that compares neighbouring grants.
const ADJACENT_PAIR_LENGTH: usize = 2;

/// Smallest brief window and per-proposal grant maximum: both must be positive.
const MIN_POSITIVE: u64 = 1;

/// Number of advisory action kinds.
// `ADVISORY_ACTION_COUNT` is the published Campaign core API name of the action-kind count.
pub const ADVISORY_ACTION_COUNT: usize = 6;

/// Per-proposal limit of every stop grant: one proposal holds at most one stop request.
pub const STOP_GRANT_LIMIT: u64 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
/// One kind of control action that an advisory proposal can hold.
///
/// Declaration order is the canonical order of grants and the order in which review admits a
/// proposal's actions.
// r[impl campaign.advisory.mandate]
// `AdvisoryActionKind` is the published Campaign core API name of one advisory action kind.
pub enum AdvisoryActionKind {
    /// One candidate batch; its grant limit bounds the candidate records in the batch.
    CandidateBatch,
    /// Guidance records admitted as discoveries, strict improvements, or coalesced duplicates;
    /// its grant limit bounds the records.
    Guidance,
    /// Explicit guidance revisions; its grant limit bounds the revisions.
    Revision,
    /// Consumer-origin candidate retirements; its grant limit bounds the retirements.
    Retirement,
    /// One explicit prune; its grant limit bounds the prune targets.
    Prune,
    /// One consumer stop request; its grant limit is always [`STOP_GRANT_LIMIT`].
    Stop,
}

impl AdvisoryActionKind {
    /// Every action kind in canonical order.
    pub const ALL: [Self; ADVISORY_ACTION_COUNT] = [
        Self::CandidateBatch,
        Self::Guidance,
        Self::Revision,
        Self::Retirement,
        Self::Prune,
        Self::Stop,
    ];

    /// Stable wire code framed into mandate identities.
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "ADVISORY owns the closed action vocabulary; a new action needs an explicit wire code"
        )
    )]
    pub const fn code(self) -> u32 {
        match self {
            Self::CandidateBatch => CODE_CANDIDATE_BATCH,
            Self::Guidance => CODE_GUIDANCE,
            Self::Revision => CODE_REVISION,
            Self::Retirement => CODE_RETIREMENT,
            Self::Prune => CODE_PRUNE,
            Self::Stop => CODE_STOP,
        }
    }

    /// Stable snake-case name, spelled as the Nickel mandate profile spells the action, such as
    /// `candidate_batch`.
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "ADVISORY owns the closed action vocabulary; a new action needs an explicit name"
        )
    )]
    pub const fn name(self) -> &'static str {
        let name = match self {
            Self::CandidateBatch => "candidate_batch",
            Self::Guidance => "guidance",
            Self::Revision => "revision",
            Self::Retirement => "retirement",
            Self::Prune => "prune",
            Self::Stop => "stop",
        };
        debug_assert!(!name.is_empty());
        debug_assert!(name.len() <= LONGEST_NAME_LENGTH);
        name
    }
}

impl core::fmt::Display for AdvisoryActionKind {
    /// Writes the action's snake-case name.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::mutating_input_in_pure,
            reason = "ADVISORY owns diagnostic text; core::fmt::Display fixes the formatter sink, and formatting mutates no Campaign value"
        )
    )]
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
/// Permission for one action kind, with a positive per-proposal limit.
// `AdvisoryGrant` is the published Campaign core API name of one advisory grant.
pub struct AdvisoryGrant {
    /// The granted action kind.
    pub action: AdvisoryActionKind,
    /// The most records of the action kind that one proposal may hold: candidate records for a
    /// batch, prune targets for a prune, actions otherwise, and [`STOP_GRANT_LIMIT`] for a stop.
    pub max_per_proposal: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Human-authored terms of an advisory mandate: the brief window and the granted actions.
///
/// Every action kind without a grant is refused.
// `AdvisoryTerms` is the published Campaign core API name of the advisory terms.
pub struct AdvisoryTerms {
    /// The most retained candidates one brief lists; positive.
    pub brief_window: u64,
    /// Granted actions, at most one per action kind, each with a positive limit and the stop
    /// grant with exactly [`STOP_GRANT_LIMIT`]; [`AdvisoryTerms::canonical`] sorts them.
    pub grants: alloc::vec::Vec<AdvisoryGrant>,
}

impl AdvisoryTerms {
    /// Returns the per-proposal limit of `action`, or `None` when the terms do not grant it.
    #[must_use]
    pub fn max_per_proposal(&self, action: AdvisoryActionKind) -> Option<u64> {
        self.grants
            .iter()
            .find(|grant| grant.action == action)
            .map(|grant| grant.max_per_proposal)
    }

    /// Sorts the grants into canonical action order and checks the terms.
    ///
    /// # Errors
    ///
    /// Returns `InvalidConfig` for a zero brief window, no grant, two grants of one action kind,
    /// a zero limit, or a stop grant whose limit is not [`STOP_GRANT_LIMIT`].
    // r[impl campaign.advisory.mandate.invalid]
    pub fn canonical(mut self) -> crate::error::CampaignResult<Self> {
        self.grants.sort_by_key(|grant| grant.action);
        if self.brief_window < MIN_POSITIVE || self.grants.is_empty() {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        let has_repeated_action = self
            .grants
            .windows(ADJACENT_PAIR_LENGTH)
            .any(|pair| pair[0].action == pair[1].action);
        if has_repeated_action {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        let has_invalid_limit = self.grants.iter().any(|grant| {
            grant.max_per_proposal < MIN_POSITIVE
                || (grant.action == AdvisoryActionKind::Stop
                    && grant.max_per_proposal != STOP_GRANT_LIMIT)
        });
        if has_invalid_limit {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        debug_assert!(self.brief_window >= MIN_POSITIVE);
        debug_assert!(
            self.grants
                .windows(ADJACENT_PAIR_LENGTH)
                .all(|pair| pair[0].action < pair[1].action)
        );
        Ok(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Advisory terms bound to one campaign and one advisor under one content-derived identity.
///
/// The advisor identity is opaque: Campaign neither authenticates nor contacts the advisor it
/// names. A mandate bounds what one proposal may hold; it grants no execution, completion, or
/// release authority.
// `AdvisoryMandate` is the published Campaign core API name of the advisory mandate.
pub struct AdvisoryMandate {
    /// Content identity derived by [`AdvisoryMandate::derive`].
    pub mandate_id: crate::identity::Id,
    /// Campaign whose proposals the mandate bounds.
    pub campaign_id: crate::identity::Id,
    /// Opaque `Advisor` identity of the external advisor.
    pub advisor_id: crate::identity::Id,
    /// Brief window and granted actions.
    pub terms: AdvisoryTerms,
}

impl AdvisoryMandate {
    /// Checks the bound identities and terms, sorts the grants canonically, and fills in the
    /// derived `mandate_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind campaign or
    /// advisor identity, `InvalidConfig` for invalid terms, and `ArithmeticOverflow` when the
    /// grant count has no `u64` representation.
    // r[impl campaign.advisory.mandate.valid]
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.campaign_id
            .require_kind(crate::identity::IdKind::Campaign)?;
        self.advisor_id
            .require_kind(crate::identity::IdKind::Advisor)?;
        self.terms = self.terms.canonical()?;
        self.mandate_id = crate::identity::derive_id_with(
            crate::identity::IdKind::AdvisoryMandate,
            FRAME_LABEL,
            |writer| {
                let mut writer = writer
                    .id(self.campaign_id)
                    .id(self.advisor_id)
                    .u64(self.terms.brief_window)
                    .seq_len(crate::identity::usize_to_u64(self.terms.grants.len())?);
                for grant in &self.terms.grants {
                    writer = writer.u32(grant.action.code()).u64(grant.max_per_proposal);
                }
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks that the mandate is canonical and that `mandate_id` matches its content.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind mandate
    /// identity, any error of [`AdvisoryMandate::derive`], and `MalformedIdentity` when the
    /// mandate differs from its re-derivation, such as for an unsorted grant list or another
    /// identity.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.mandate_id
            .require_kind(crate::identity::IdKind::AdvisoryMandate)?;
        let derived = self.clone().derive()?;
        if derived != *self {
            return Err(crate::error::CampaignError::MalformedIdentity);
        }
        Ok(())
    }
}
