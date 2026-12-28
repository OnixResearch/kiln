const LABEL_RESULT: &[u8] = b"result";

const LABEL_RESERVATION: &[u8] = b"child-reservation";

const LABEL_DISCOVERY: &[u8] = b"discovery";

#[derive(Clone, Debug, Eq, PartialEq)]
/// One child moment a result reports, with the exploration payload that produced it.
///
/// The consumer supplies `child_moment_id` and `event_payload_id`; [`Self::derive`] fills in the
/// reservation and discovery identities.
// `ChildObservation` is the published Campaign core API name of a reported child moment.
pub struct ChildObservation {
    /// Reservation binding this child to the campaign and selection that produced it, so its
    /// identity is fixed before the parent moment commits (`r[campaign.fd.reservation]`).
    pub reservation_id: crate::identity::Id,
    /// `ChildMoment` identity of the discovered moment; siblings of one result are distinct forks.
    pub child_moment_id: crate::identity::Id,
    /// Stable discovery identity over the campaign, child, and payload, shared by every path that
    /// finds the same child.
    pub discovery_id: crate::identity::Id,
    /// `EventPayload` identity of the exploration event that reached the child; one payload binds
    /// to one child.
    pub event_payload_id: crate::identity::Id,
}

impl ChildObservation {
    /// Derives `reservation_id` for the given campaign and selection and the selection-independent
    /// `discovery_id`.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `child_moment_id` is not a
    /// `ChildMoment` identity or `event_payload_id` is not an `EventPayload` identity.
    // r[impl campaign.fd.reservation]
    // r[impl campaign.fork]
    pub fn derive(
        mut self,
        campaign_id: crate::identity::Id,
        selection_id: crate::identity::Id,
    ) -> crate::error::CampaignResult<Self> {
        self.child_moment_id
            .require_kind(crate::identity::IdKind::ChildMoment)?;
        self.event_payload_id
            .require_kind(crate::identity::IdKind::EventPayload)?;
        self.reservation_id = crate::identity::derive_id_with(
            crate::identity::IdKind::ChildReservation,
            LABEL_RESERVATION,
            |mut writer| {
                writer = writer.id(campaign_id);
                writer = writer.id(selection_id);
                writer = writer.id(self.child_moment_id);
                writer = writer.id(self.event_payload_id);
                Ok(writer)
            },
        )?;
        self.discovery_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Discovery,
            LABEL_DISCOVERY,
            |mut writer| {
                writer = writer.id(campaign_id);
                writer = writer.id(self.child_moment_id);
                writer = writer.id(self.event_payload_id);
                Ok(writer)
            },
        )?;
        Ok(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Opaque reference to a consumer finding, with the consumer's priority facts for it.
///
/// Campaign never interprets a finding; findings count toward the campaign finding bound and act
/// on planning only through an explicit stopping rule's finding limit.
// r[impl campaign.findings]
pub struct FindingRef {
    /// `Finding` identity, opaque to Campaign; a re-reported finding repeats its first facts.
    pub finding_id: crate::identity::Id,
    /// `SourceFacts` identity of the consumer-supplied priority facts for the finding.
    pub priority_facts_id: crate::identity::Id,
}

impl FindingRef {
    /// Checks the identity kinds of both references.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `finding_id` is not a `Finding`
    /// identity or `priority_facts_id` is not a `SourceFacts` identity.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.finding_id
            .require_kind(crate::identity::IdKind::Finding)?;
        self.priority_facts_id
            .require_kind(crate::identity::IdKind::SourceFacts)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// What one executed selection produced, as the consumer reports it (`r[campaign.observations]`).
///
/// Admission binds it to a published outstanding selection, settling that selection, and checks
/// its children, findings, and derived records against the admitted bounds.
// r[impl campaign.observations]
// `ResultObservation` is the published Campaign core API name of a consumer-reported result.
pub struct ResultObservation {
    /// Result identity, derived by [`Self::derive`] over every other field.
    pub result_id: crate::identity::Id,
    /// Campaign the result belongs to.
    pub campaign_id: crate::identity::Id,
    /// Outstanding selection this result settles.
    pub selection_id: crate::identity::Id,
    /// Parent moment of the selection; must match the outstanding selection.
    pub parent_moment_id: crate::identity::Id,
    /// Operation the consumer executed; must match the outstanding selection.
    pub operation_id: crate::identity::Id,
    /// Consumer adapter reporting the result; must be the campaign's admitted adapter.
    pub adapter_id: crate::identity::Id,
    /// `EventPayload` identity of the result's own exploration event, distinct from every child
    /// payload.
    pub payload_id: crate::identity::Id,
    /// Child moments discovered, in canonical child-moment order; may be empty.
    pub children: alloc::vec::Vec<ChildObservation>,
    /// Finding references, in canonical finding order; may be empty.
    pub findings: alloc::vec::Vec<FindingRef>,
    /// Optional consumer `DerivedRecord` identities bound to the result, in canonical order.
    pub derived_records: alloc::vec::Vec<crate::identity::Id>,
    /// Optional consumer-reported reward on the integer scale 0 through 65535.
    /// A missing reward contributes no sample; it is not a sample of zero.
    pub reward: Option<u16>,
}

impl ResultObservation {
    /// Sorts children, findings, and derived records into canonical order and derives
    /// `result_id`; equal results in any input order get equal identities.
    ///
    /// It validates nothing; result admission checks the observation against the frontier.
    ///
    /// # Errors
    ///
    /// Returns `ArithmeticOverflow` when a list length has no `u64` representation.
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.children.sort_by_key(|child| child.child_moment_id);
        self.findings.sort_by_key(|finding| finding.finding_id);
        self.derived_records.sort();
        self.result_id = crate::identity::derive_id_with(
            crate::identity::IdKind::Result,
            LABEL_RESULT,
            |mut writer| {
                writer = writer.id(self.campaign_id);
                writer = writer.id(self.selection_id);
                writer = writer.id(self.parent_moment_id);
                writer = writer.id(self.operation_id);
                writer = writer.id(self.adapter_id);
                writer = writer.id(self.payload_id);
                writer = writer.seq_len(crate::identity::usize_to_u64(self.children.len())?);
                for child in &self.children {
                    writer = writer.id(child.reservation_id);
                    writer = writer.id(child.child_moment_id);
                    writer = writer.id(child.discovery_id);
                    writer = writer.id(child.event_payload_id);
                }
                writer = writer.seq_len(crate::identity::usize_to_u64(self.findings.len())?);
                for finding in &self.findings {
                    writer = writer.id(finding.finding_id);
                    writer = writer.id(finding.priority_facts_id);
                }
                writer = writer.seq_len(crate::identity::usize_to_u64(self.derived_records.len())?);
                for record in &self.derived_records {
                    writer = writer.id(*record);
                }
                if let Some(reward) = self.reward {
                    writer = writer.u32(u32::from(reward));
                }
                Ok(writer)
            },
        )?;
        Ok(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Control event that admits one result against the frontier state it settles.
pub struct ResultEvent {
    /// Control event identity, derived over the kind, campaign, state, and `result_id`.
    pub event_id: crate::identity::Id,
    /// Campaign the event belongs to.
    pub campaign_id: crate::identity::Id,
    /// Frontier state the result was admitted against.
    pub state_before_id: crate::identity::Id,
    /// The admitted result.
    pub observation: ResultObservation,
}
