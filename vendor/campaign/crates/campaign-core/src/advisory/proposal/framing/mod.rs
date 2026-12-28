//! Canonical framing of an advisory proposal's identity.

/// Frame label of every proposal identity.
const FRAME_LABEL: &[u8] = b"advisory-proposal-v1";
const PRUNE_ABSENT: u32 = 0;
const PRUNE_PRESENT: u32 = 1;

/// Derives the proposal identity from its bindings and canonical action lists.
pub(super) fn derive_identity(
    proposal: &super::AdvisoryProposal,
) -> crate::error::CampaignResult<crate::identity::Id> {
    debug_assert_eq!(proposal.campaign_id.kind, crate::identity::IdKind::Campaign);
    debug_assert_eq!(
        proposal.brief_id.kind,
        crate::identity::IdKind::AdvisoryBrief
    );
    crate::identity::derive_id_with(
        crate::identity::IdKind::AdvisoryProposal,
        FRAME_LABEL,
        |writer| {
            let writer = writer
                .id(proposal.campaign_id)
                .id(proposal.state_id)
                .id(proposal.brief_id)
                .id(proposal.mandate_id)
                .id(proposal.advisor_id)
                .id(proposal.source_facts_id);
            let candidate_ids: alloc::vec::Vec<crate::identity::Id> = proposal
                .candidates
                .iter()
                .map(|record| record.candidate_id)
                .collect();
            let guidance_ids: alloc::vec::Vec<crate::identity::Id> = proposal
                .guidance
                .iter()
                .map(|record| record.guidance_id)
                .collect();
            let writer = crate::model::write_ids(writer, &candidate_ids)?;
            let writer = crate::model::write_ids(writer, &guidance_ids)?;
            let writer = write_removals(write_revisions(writer, proposal)?, proposal)?;
            Ok(writer.option_id(proposal.stop_reason_id))
        },
    )
}

/// Frames the revisions of a proposal.
fn write_revisions(
    mut writer: crate::identity::FrameWriter,
    proposal: &super::AdvisoryProposal,
) -> crate::error::CampaignResult<crate::identity::FrameWriter> {
    writer = writer.seq_len(crate::identity::usize_to_u64(proposal.revisions.len())?);
    for revision in &proposal.revisions {
        writer = writer
            .id(revision.candidate_id)
            .id(revision.successor.guidance_id)
            .id(revision.invalidated_guidance_id)
            .id(revision.reason_id);
    }
    Ok(writer)
}

/// Frames the retirements and the prune of a proposal.
fn write_removals(
    mut writer: crate::identity::FrameWriter,
    proposal: &super::AdvisoryProposal,
) -> crate::error::CampaignResult<crate::identity::FrameWriter> {
    writer = writer.seq_len(crate::identity::usize_to_u64(proposal.retirements.len())?);
    for retirement in &proposal.retirements {
        writer = writer.id(retirement.candidate_id).id(retirement.reason_id);
    }
    Ok(match &proposal.prune {
        None => writer.u32(PRUNE_ABSENT),
        Some(prune) => crate::model::write_ids(writer.u32(PRUNE_PRESENT), &prune.candidates)?
            .id(prune.reason_id),
    })
}
