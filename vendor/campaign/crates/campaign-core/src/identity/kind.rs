#[cfg(test)]
mod tests;

/// Length in bytes of every identity digest: one BLAKE3 output.
pub const DIGEST_LENGTH: usize = 32;
/// Identity framing version that `FrameWriter` hashes into every transcript after the
/// `onix.campaign.id` domain and the kind code; a new framing would take a new version.
pub const ID_VERSION_ONE: u32 = 1;

const KIND_ABSENT: u8 = 0;
const KIND_CAMPAIGN: u8 = 1;
const KIND_PROJECTION: u8 = 2;
const KIND_GRAPH: u8 = 3;
const KIND_CONTROL_BRANCH: u8 = 4;
const KIND_HEAD: u8 = 5;
const KIND_POLICY: u8 = 6;
const KIND_GUIDANCE_PROFILE: u8 = 7;
const KIND_ENTROPY_PROFILE: u8 = 8;
const KIND_BUDGET_PROFILE: u8 = 9;
const KIND_ADAPTER: u8 = 10;
const KIND_CONTROL_DOMAIN: u8 = 11;
const KIND_ROOT_MOMENT: u8 = 12;
const KIND_OPERATION_PROFILE: u8 = 13;
const KIND_OPERATION_SCHEMA: u8 = 14;
const KIND_COST_PROFILE: u8 = 15;
const KIND_CANDIDATE: u8 = 16;
const KIND_GUIDANCE_RECORD: u8 = 17;
const KIND_STATE: u8 = 18;
const KIND_SELECTION: u8 = 19;
const KIND_OPERATION: u8 = 20;
const KIND_EVENT: u8 = 21;
const KIND_RESULT: u8 = 22;
const KIND_CHILD_RESERVATION: u8 = 23;
const KIND_CHILD_MOMENT: u8 = 24;
const KIND_FINDING: u8 = 25;
const KIND_REASON: u8 = 26;
const KIND_ENTROPY_TICKET: u8 = 27;
const KIND_RECEIPT: u8 = 28;
const KIND_CACHE: u8 = 29;
const KIND_SCHEDULING_PROFILE: u8 = 30;
const KIND_ADMISSION_POLICY: u8 = 31;
const KIND_COALESCING_POLICY: u8 = 32;
const KIND_SOURCE_FACTS: u8 = 33;
const KIND_EVENT_PAYLOAD: u8 = 34;
const KIND_PRUNE_PLAN: u8 = 35;
const KIND_STOP: u8 = 36;
const KIND_DISCOVERY: u8 = 37;
const KIND_RESOURCE_DIMENSION: u8 = 38;
const KIND_SELECTION_PROFILE: u8 = 39;
const KIND_REQUEST: u8 = 40;
const KIND_DERIVED_RECORD: u8 = 41;
const KIND_RELAXATION: u8 = 42;
const KIND_INVALIDATION: u8 = 43;
const KIND_RETENTION_PROFILE: u8 = 44;
const KIND_ADMISSION_OUTCOMES: u8 = 45;
const KIND_ROLE_PROJECTION: u8 = 46;
const KIND_COST_RESERVATION: u8 = 47;
const KIND_ADVISOR: u8 = 48;
const KIND_ADVISORY_MANDATE: u8 = 49;
const KIND_ADVISORY_BRIEF: u8 = 50;
const KIND_ADVISORY_PROPOSAL: u8 = 51;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
/// Kind tag of an [`Id`]: which Campaign concept an identity denotes.
///
/// The kind's [`code`](Self::code) is hashed into every identity transcript, so equal content
/// under two kinds gives different digests, and [`Id::require_kind`] refuses an identity of
/// another kind with `CrossedIdentity`. Declaration order is the canonical order across kinds.
// `IdKind` is the published Campaign core API name of the identity kind tag.
pub enum IdKind {
    /// No identity: a field the caller has not supplied or the core has not derived yet, such as
    /// `campaign_id` before admission derives it. `require_kind` refuses it with `MissingIdentity`.
    Absent = KIND_ABSENT,
    /// One admitted campaign, derived by the core from its admission facts.
    Campaign = KIND_CAMPAIGN,
    /// A Campaign projection of a Choregraph control history, or the projection schema it follows.
    Projection = KIND_PROJECTION,
    /// The Choregraph graph that holds a campaign's control history.
    Graph = KIND_GRAPH,
    /// The Choregraph branch that carries a campaign's control events.
    ControlBranch = KIND_CONTROL_BRANCH,
    /// The control-branch head that a projection binding selects.
    Head = KIND_HEAD,
    /// A Campaign policy, compiled policy implementation, or operation-generation profile.
    Policy = KIND_POLICY,
    /// The guidance profile under which guidance records are admitted and ordered.
    GuidanceProfile = KIND_GUIDANCE_PROFILE,
    /// The explicit entropy source that exploratory selection draws tickets from.
    EntropyProfile = KIND_ENTROPY_PROFILE,
    /// A budget profile, including the content identity of the admitted exploration bounds.
    BudgetProfile = KIND_BUDGET_PROFILE,
    /// The history or source adapter that produced a projection, candidate, or guidance record.
    Adapter = KIND_ADAPTER,
    /// The control-history domain bound into a campaign's admission and projection envelope.
    ControlDomain = KIND_CONTROL_DOMAIN,
    /// A root moment that the campaign is admitted from.
    RootMoment = KIND_ROOT_MOMENT,
    /// A consumer operation profile that a candidate binds.
    OperationProfile = KIND_OPERATION_PROFILE,
    /// An operation schema that the admission allows candidates to declare.
    OperationSchema = KIND_OPERATION_SCHEMA,
    /// A candidate's declared cost profile.
    CostProfile = KIND_COST_PROFILE,
    /// A reusable candidate (an option to try) in the frontier.
    Candidate = KIND_CANDIDATE,
    /// One admitted guidance record: a candidate's integer ranks at one generation.
    GuidanceRecord = KIND_GUIDANCE_RECORD,
    /// One frontier state, chained from the admission over every applied control event.
    State = KIND_STATE,
    /// One selection decision (a pick) of a candidate.
    Selection = KIND_SELECTION,
    /// The operation a selection generates; distinct for every selection of the same candidate.
    Operation = KIND_OPERATION,
    /// One Campaign control event (a log entry); also the identity of an unobserved closure.
    Event = KIND_EVENT,
    /// A consumer's result observation for one selection.
    Result = KIND_RESULT,
    /// The reservation of one child moment that a result reports.
    ChildReservation = KIND_CHILD_RESERVATION,
    /// A child moment that a result discovered.
    ChildMoment = KIND_CHILD_MOMENT,
    /// A finding that a result reports; Campaign counts findings but does not judge them.
    Finding = KIND_FINDING,
    /// A bounded reason for a stop, retirement, prune, or unobserved closure.
    Reason = KIND_REASON,
    /// One explicit entropy ticket supplied to exploratory selection.
    EntropyTicket = KIND_ENTROPY_TICKET,
    /// A structural receipt projected for a decision, refusal, or control event.
    Receipt = KIND_RECEIPT,
    /// A derived frontier cache bound to the exact projection it was computed from.
    Cache = KIND_CACHE,
    /// A declared scheduling policy bound into a selection profile.
    SchedulingProfile = KIND_SCHEDULING_PROFILE,
    /// A candidate admission policy, derived from its admission rule.
    AdmissionPolicy = KIND_ADMISSION_POLICY,
    /// A declared duplicate-coalescing policy.
    CoalescingPolicy = KIND_COALESCING_POLICY,
    /// Opaque consumer facts that a guidance record or child observation was ranked from.
    SourceFacts = KIND_SOURCE_FACTS,
    /// The opaque consumer payload of a result event.
    EventPayload = KIND_EVENT_PAYLOAD,
    /// A planned pruning of retained candidates.
    PrunePlan = KIND_PRUNE_PLAN,
    /// A stop decision.
    Stop = KIND_STOP,
    /// A frontier discovery reported by guidance or by a result observation.
    Discovery = KIND_DISCOVERY,
    /// One consumer resource budget dimension.
    ResourceDimension = KIND_RESOURCE_DIMENSION,
    /// A content-addressed selection profile.
    SelectionProfile = KIND_SELECTION_PROFILE,
    /// A consumer request, such as a selection request.
    Request = KIND_REQUEST,
    /// A record derived from Campaign facts, such as a result's derived record, an admission
    /// refusal, or a frontier role.
    DerivedRecord = KIND_DERIVED_RECORD,
    /// A monotone guidance relaxation: a strictly improving successor of a guidance record.
    Relaxation = KIND_RELAXATION,
    /// An explicit invalidation of a candidate by retirement, pruning, or guidance revision.
    Invalidation = KIND_INVALIDATION,
    /// Declared retention (pruning) profile identity.
    RetentionProfile = KIND_RETENTION_PROFILE,
    /// Identity of one ordered candidate admission-outcome list.
    AdmissionOutcomes = KIND_ADMISSION_OUTCOMES,
    /// Identity of one frontier role projection.
    RoleProjection = KIND_ROLE_PROJECTION,
    /// Identity of one reserved-cost set.
    CostReservation = KIND_COST_RESERVATION,
    /// An external advisor, such as an AI campaign manager that a consumer runs; Campaign treats
    /// the identity as opaque and neither authenticates nor contacts the advisor.
    Advisor = KIND_ADVISOR,
    /// Advisory terms bound to one campaign and one advisor.
    AdvisoryMandate = KIND_ADVISORY_MANDATE,
    /// One bounded brief of a frontier state, projected for an advisor.
    AdvisoryBrief = KIND_ADVISORY_BRIEF,
    /// One advisor proposal, bound to the brief it was made from.
    AdvisoryProposal = KIND_ADVISORY_PROPOSAL,
}

impl IdKind {
    /// Stable one-byte code of the kind, framed into every identity transcript of this kind.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
/// A typed, versioned BLAKE3 identity: a kind tag and a 32-byte digest.
///
/// The core derives identities from canonical framed transcripts, so equal canonical content
/// gives equal identities. Identities order by kind, then digest; every canonical identity list
/// of the core uses this order.
pub struct Id {
    /// Concept this identity denotes; `Absent` when no identity is present.
    pub kind: IdKind,
    /// BLAKE3 digest of the identity transcript; all zeros for the absent identity.
    pub digest: [u8; DIGEST_LENGTH],
}

impl Id {
    /// Returns the absent identity: kind `Absent` and an all-zero digest.
    ///
    /// Callers leave identities that the core derives, such as a campaign or event identity,
    /// absent before the deriving call.
    #[must_use]
    pub const fn absent() -> Self {
        Self {
            kind: IdKind::Absent,
            digest: [0; DIGEST_LENGTH],
        }
    }

    /// Returns this identity when it has kind `kind`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` when the identity is absent and `CrossedIdentity` when it has
    /// another kind.
    // r[impl campaign.identity.missing]
    pub fn require_kind(self, kind: IdKind) -> crate::error::CampaignResult<Self> {
        if self.kind == IdKind::Absent {
            return Err(crate::error::CampaignError::MissingIdentity);
        }
        if self.kind != kind {
            return Err(crate::error::CampaignError::CrossedIdentity);
        }
        Ok(self)
    }

    /// Returns true when the identity has kind `Absent`.
    #[must_use]
    pub const fn is_absent(self) -> bool {
        matches!(self.kind, IdKind::Absent)
    }
}

impl core::fmt::Display for Id {
    /// Writes the identity kind and the lowercase hexadecimal digest, as in `Candidate:00ff…`.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::mutating_input_in_pure,
            reason = "IDENTITY owns diagnostic text; core::fmt::Display fixes the formatter sink, and formatting mutates no Campaign value"
        )
    )]
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{:?}:", self.kind)?;
        for byte in self.digest {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}
