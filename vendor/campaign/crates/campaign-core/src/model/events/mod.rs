mod content;

const LABEL_EVENT: &[u8] = b"control-event";

#[derive(Clone, Debug, Eq, PartialEq)]
/// Kind tag of a control event; [`derive_event_id`] frames its stable code so equal inputs of
/// different kinds never share an event identity.
pub enum ControlEventKind {
    /// Tag of [`CampaignControlEvent::CampaignAdmitted`].
    CampaignAdmitted,
    /// Tag of [`CampaignControlEvent::CandidatesAdmitted`].
    CandidatesAdmitted,
    /// Tag of [`CampaignControlEvent::GuidanceAdmitted`].
    GuidanceAdmitted,
    /// Tag of [`CampaignControlEvent::SelectionPublished`].
    SelectionPublished,
    /// Tag of [`CampaignControlEvent::ResultObserved`].
    ResultObserved,
    /// Tag of [`CampaignControlEvent::UnobservedClosed`].
    UnobservedClosed,
    /// Tag of [`CampaignControlEvent::CandidateRetired`].
    CandidateRetired,
    /// Tag of [`CampaignControlEvent::CandidatesPruned`].
    CandidatesPruned,
    /// Tag of [`CampaignControlEvent::StopAccepted`].
    StopAccepted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// One entry of a campaign's control log; replaying the lineage in order rebuilds the frontier.
///
/// The core decides every event; the host publishes it to the Choregraph control branch.
pub enum CampaignControlEvent {
    /// The lineage's root: admits the campaign's bounds, policies, and roots.
    CampaignAdmitted {
        /// Control event identity.
        event_id: crate::identity::Id,
        /// Campaign admission payload.
        admission: super::admission::CampaignAdmission,
    },
    /// Admits a candidate batch to the frontier.
    CandidatesAdmitted(super::candidates::CandidateBatchEvent),
    /// Admits a guidance record scoring one candidate.
    GuidanceAdmitted(super::guidance::GuidanceEvent),
    /// Publishes a selection; once durable, the consumer may execute its operation.
    SelectionPublished(super::publication::SelectionEvent),
    /// Settles an outstanding selection with its result.
    ResultObserved(super::observation::ResultEvent),
    /// Settles an outstanding selection without a result, acknowledging the uncertainty.
    UnobservedClosed(super::termination::ClosureEvent),
    /// Retires one candidate from future selection.
    CandidateRetired(super::termination::RetirementEvent),
    /// Prunes candidates from the frontier under a prune plan.
    CandidatesPruned(super::pruning::PruneEvent),
    /// Records the campaign's terminal stop; no selection follows.
    StopAccepted(super::stopping::StopEvent),
}

impl CampaignControlEvent {
    /// Returns the event's control event identity.
    #[must_use]
    pub fn event_id(&self) -> crate::identity::Id {
        match self {
            Self::CampaignAdmitted { event_id, .. } => *event_id,
            Self::CandidatesAdmitted(event) => event.event_id,
            Self::GuidanceAdmitted(event) => event.event_id,
            Self::SelectionPublished(event) => event.event_id,
            Self::ResultObserved(event) => event.event_id,
            Self::UnobservedClosed(event) => event.event_id,
            Self::CandidateRetired(event) => event.event_id,
            Self::CandidatesPruned(event) => event.event_id,
            Self::StopAccepted(event) => event.event_id,
        }
    }

    /// Returns the frontier state the event applies to, or `None` for the campaign admission
    /// root, which has no prior state.
    #[must_use]
    pub fn state_before_id(&self) -> Option<crate::identity::Id> {
        match self {
            Self::CampaignAdmitted { .. } => None,
            Self::CandidatesAdmitted(event) => Some(event.state_before_id),
            Self::GuidanceAdmitted(event) => Some(event.state_before_id),
            Self::SelectionPublished(event) => Some(event.decision.state_before_id),
            Self::ResultObserved(event) => Some(event.state_before_id),
            Self::UnobservedClosed(event) => Some(event.state_before_id),
            Self::CandidateRetired(event) => Some(event.state_before_id),
            Self::CandidatesPruned(event) => Some(event.state_before_id),
            Self::StopAccepted(event) => Some(event.state_before_id),
        }
    }
}

/// Derives a control event identity from its kind, campaign, prior state, and the
/// kind-specific identities in the caller's order.
///
/// # Errors
///
/// Returns `MissingIdentity` or `CrossedIdentity` when `campaign_id` is absent or not a campaign
/// identity, and `ArithmeticOverflow` when the length of `ids` has no `u64` representation.
pub fn derive_event_id(
    kind: &ControlEventKind,
    campaign_id: crate::identity::Id,
    state_before_id: crate::identity::Id,
    ids: &[crate::identity::Id],
) -> crate::error::CampaignResult<crate::identity::Id> {
    campaign_id.require_kind(crate::identity::IdKind::Campaign)?;
    crate::identity::derive_id_with(crate::identity::IdKind::Event, LABEL_EVENT, |mut writer| {
        writer = writer.u32(event_kind_code(kind));
        writer = writer.id(campaign_id);
        writer = writer.id(state_before_id);
        writer = writer.seq_len(crate::identity::usize_to_u64(ids.len())?);
        for id in ids {
            writer = writer.id(*id);
        }
        Ok(writer)
    })
}

const EVENT_CAMPAIGN: u32 = 1;

const EVENT_CANDIDATE: u32 = 2;

const EVENT_GUIDANCE: u32 = 3;

const EVENT_SELECTION: u32 = 4;

const EVENT_RESULT: u32 = 5;

const EVENT_CLOSURE: u32 = 6;

const EVENT_RETIREMENT: u32 = 7;

const EVENT_PRUNE: u32 = 8;

const EVENT_STOP: u32 = 9;

const fn event_kind_code(kind: &ControlEventKind) -> u32 {
    match kind {
        ControlEventKind::CampaignAdmitted => EVENT_CAMPAIGN,
        ControlEventKind::CandidatesAdmitted => EVENT_CANDIDATE,
        ControlEventKind::GuidanceAdmitted => EVENT_GUIDANCE,
        ControlEventKind::SelectionPublished => EVENT_SELECTION,
        ControlEventKind::ResultObserved => EVENT_RESULT,
        ControlEventKind::UnobservedClosed => EVENT_CLOSURE,
        ControlEventKind::CandidateRetired => EVENT_RETIREMENT,
        ControlEventKind::CandidatesPruned => EVENT_PRUNE,
        ControlEventKind::StopAccepted => EVENT_STOP,
    }
}
