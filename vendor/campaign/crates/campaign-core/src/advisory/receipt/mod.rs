//! Bounded receipts that bind an admitted advisory proposal to its control events.

/// Frame label of every advisory receipt identity.
const FRAME_LABEL: &[u8] = b"advisory-receipt-v1";

const CODE_ADVICE_QUALITY: u32 = 1;
const CODE_ADVISOR_IDENTITY: u32 = 2;

/// Number of advisory non-claims every advisory receipt lists.
// `ADVISORY_NON_CLAIM_COUNT` is the published Campaign core API name of the non-claim count.
pub const ADVISORY_NON_CLAIM_COUNT: usize = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
/// One claim that an advisory receipt explicitly does not make, beyond the Campaign
/// [`NonClaim`](crate::model::NonClaim)s it also lists.
// r[impl campaign.advisory.receipts.non_claims]
// `AdvisoryNonClaim` is the published Campaign core API name of one advisory non-claim.
pub enum AdvisoryNonClaim {
    /// The receipt does not claim that the advice is sound, useful, or better than the order the
    /// planner would follow without it.
    AdviceQuality,
    /// The receipt does not claim that the named advisor produced the proposal, or that the
    /// advisor is who its identity names.
    AdvisorIdentity,
}

impl AdvisoryNonClaim {
    /// Every advisory non-claim in canonical receipt order; every advisory receipt lists exactly
    /// these.
    pub const ALL: [Self; ADVISORY_NON_CLAIM_COUNT] = [Self::AdviceQuality, Self::AdvisorIdentity];

    /// Stable wire code framed into advisory receipt identities.
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "ADVISORY owns the closed non-claim vocabulary; a new non-claim needs an explicit wire code"
        )
    )]
    pub const fn code(self) -> u32 {
        match self {
            Self::AdviceQuality => CODE_ADVICE_QUALITY,
            Self::AdvisorIdentity => CODE_ADVISOR_IDENTITY,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// Bounded structural receipt of one admitted advisory proposal.
///
/// It binds the proposal to the exact control events review admitted for it, so a host can show
/// which advice produced which log entries; the events themselves stay ordinary and replay
/// without the receipt.
// r[impl campaign.advisory.receipts]
// `AdvisoryReceipt` is the published Campaign core API name of the advisory receipt.
pub struct AdvisoryReceipt {
    /// Content identity derived by [`derive_advisory_receipt_id`].
    pub receipt_id: crate::identity::Id,
    /// Campaign identity.
    pub campaign_id: crate::identity::Id,
    /// Advisor the proposal named.
    pub advisor_id: crate::identity::Id,
    /// Mandate the proposal was admitted under.
    pub mandate_id: crate::identity::Id,
    /// Brief the proposal was made from.
    pub brief_id: crate::identity::Id,
    /// The admitted proposal.
    pub proposal_id: crate::identity::Id,
    /// Opaque consumer identity of the advisor output the proposal was converted from.
    pub source_facts_id: crate::identity::Id,
    /// Admission policy derived from the host's admission rule for the proposal's batch.
    pub admission_policy_id: crate::identity::Id,
    /// Host's declared coalescing policy for the proposal's batch.
    pub coalescing_policy_id: crate::identity::Id,
    /// Frontier state the proposal was reviewed against.
    pub state_before_id: crate::identity::Id,
    /// Frontier state after every admitted event.
    pub state_after_id: crate::identity::Id,
    /// Admitted control event identities in publication order.
    pub event_ids: alloc::vec::Vec<crate::identity::Id>,
    /// Canonical Campaign non-claims; always exactly `NonClaim::ALL`.
    pub non_claims: alloc::vec::Vec<crate::model::NonClaim>,
    /// Canonical advisory non-claims; always exactly [`AdvisoryNonClaim::ALL`].
    pub advisory_non_claims: alloc::vec::Vec<AdvisoryNonClaim>,
}

/// Derives the advisory receipt identity from every bound fact.
///
/// # Errors
///
/// Returns `MissingIdentity` or `CrossedIdentity` for a missing or wrong-kind identity,
/// `UnchangedState` for a receipt without events, `InvalidReceiptClaim` when the receipt does not
/// list exactly the canonical Campaign and advisory non-claims, and `ArithmeticOverflow` when a
/// list length has no `u64` representation.
// r[impl campaign.advisory.receipts]
// r[impl campaign.advisory.receipts.deterministic]
// `derive_advisory_receipt_id` is the published Campaign core API name of the receipt derivation.
pub fn derive_advisory_receipt_id(
    receipt: &AdvisoryReceipt,
) -> crate::error::CampaignResult<crate::identity::Id> {
    validate_kinds(receipt)?;
    if receipt.non_claims.as_slice() != crate::model::NonClaim::ALL.as_slice()
        || receipt.advisory_non_claims.as_slice() != AdvisoryNonClaim::ALL.as_slice()
    {
        return Err(crate::error::CampaignError::InvalidReceiptClaim);
    }
    debug_assert_eq!(receipt.non_claims.len(), crate::model::NON_CLAIM_COUNT);
    debug_assert_eq!(receipt.advisory_non_claims.len(), ADVISORY_NON_CLAIM_COUNT);
    crate::identity::derive_id_with(crate::identity::IdKind::Receipt, FRAME_LABEL, |writer| {
        let mut writer = writer
            .id(receipt.campaign_id)
            .id(receipt.advisor_id)
            .id(receipt.mandate_id)
            .id(receipt.brief_id)
            .id(receipt.proposal_id)
            .id(receipt.source_facts_id)
            .id(receipt.admission_policy_id)
            .id(receipt.coalescing_policy_id)
            .id(receipt.state_before_id)
            .id(receipt.state_after_id);
        writer = crate::model::write_ids(writer, &receipt.event_ids)?;
        writer = writer.seq_len(crate::identity::usize_to_u64(receipt.non_claims.len())?);
        for non_claim in &receipt.non_claims {
            writer = writer.u32(non_claim.code());
        }
        writer = writer.seq_len(crate::identity::usize_to_u64(
            receipt.advisory_non_claims.len(),
        )?);
        for non_claim in &receipt.advisory_non_claims {
            writer = writer.u32(non_claim.code());
        }
        Ok(writer)
    })
}

/// Checks that an advisory receipt lists exactly the canonical non-claims and that its identity
/// matches its content.
///
/// # Errors
///
/// Returns `MissingIdentity` or `CrossedIdentity` for an absent or wrong-kind receipt identity,
/// any error of [`derive_advisory_receipt_id`], and `MalformedIdentity` when the receipt
/// identity differs from the re-derived one.
// r[impl campaign.advisory.receipts.non_claims]
// `validate_advisory_receipt` is the published Campaign core API name of the receipt check.
pub fn validate_advisory_receipt(receipt: &AdvisoryReceipt) -> crate::error::CampaignResult<()> {
    receipt
        .receipt_id
        .require_kind(crate::identity::IdKind::Receipt)?;
    if derive_advisory_receipt_id(receipt)? != receipt.receipt_id {
        return Err(crate::error::CampaignError::MalformedIdentity);
    }
    Ok(())
}

fn validate_kinds(receipt: &AdvisoryReceipt) -> crate::error::CampaignResult<()> {
    let required = [
        (receipt.campaign_id, crate::identity::IdKind::Campaign),
        (receipt.advisor_id, crate::identity::IdKind::Advisor),
        (receipt.mandate_id, crate::identity::IdKind::AdvisoryMandate),
        (receipt.brief_id, crate::identity::IdKind::AdvisoryBrief),
        (
            receipt.proposal_id,
            crate::identity::IdKind::AdvisoryProposal,
        ),
        (
            receipt.source_facts_id,
            crate::identity::IdKind::SourceFacts,
        ),
        (
            receipt.admission_policy_id,
            crate::identity::IdKind::AdmissionPolicy,
        ),
        (
            receipt.coalescing_policy_id,
            crate::identity::IdKind::CoalescingPolicy,
        ),
        (receipt.state_before_id, crate::identity::IdKind::State),
        (receipt.state_after_id, crate::identity::IdKind::State),
    ];
    for (id, kind) in required {
        id.require_kind(kind)?;
    }
    if receipt.event_ids.is_empty() {
        return Err(crate::error::CampaignError::UnchangedState);
    }
    for event_id in &receipt.event_ids {
        event_id.require_kind(crate::identity::IdKind::Event)?;
    }
    debug_assert!(!receipt.event_ids.is_empty());
    debug_assert_eq!(
        receipt.proposal_id.kind,
        crate::identity::IdKind::AdvisoryProposal
    );
    Ok(())
}
