//! The state identity chains the control lineage and reads nothing else.

/// The label every chained state identity is framed under, pinned here so a relabelled chain fails.
const PINNED_LABEL: &[u8] = b"frontier-state-chain-v1";
const RANK_HIGH: i64 = 20;
const RANK_LOW: i64 = 10;
/// A lineage differing only in its guidance rank shares the admission and candidate states.
const SHARED_BY_RERANKED: usize = 2;
/// A lineage differing in its candidate shares only the admission state.
const SHARED_BY_RELABELLED: usize = 1;

/// The chain framing of `fields`, derived independently of the core's chain functions.
fn framed(fields: &[crate::identity::Id]) -> crate::identity::Id {
    crate::identity::derive_id(crate::identity::IdKind::State, PINNED_LABEL, fields)
}

/// The fixture admission, one admitted candidate, and its guidance, applied one event at a time;
/// returns every event with the state after it.
fn lineage(
    label: &[u8],
    rank: i64,
) -> crate::error::CampaignResult<
    alloc::vec::Vec<(
        crate::model::CampaignControlEvent,
        crate::frontier::FrontierState,
    )>,
> {
    let admission = crate::frontier::fixture::admission_event()?;
    let admitted = crate::frontier::reconstruct(core::slice::from_ref(&admission))?;
    let record = crate::frontier::fixture::candidate(&admitted, label);
    let batch = crate::frontier::fixture::candidate_event(&admitted, record)?;
    let with_candidate = crate::frontier::apply_control_event(admitted.clone(), &batch)?;
    let candidate_id = with_candidate.candidates()[0].candidate.candidate_id;
    let guidance = crate::frontier::fixture::guidance_event(&with_candidate, candidate_id, rank)?;
    let guided = crate::frontier::apply_control_event(with_candidate.clone(), &guidance)?;
    assert_eq!(guided.control_event_count(), 3);
    assert_eq!(guided.guidance_record_count(), 1);
    Ok(alloc::vec![
        (admission, admitted),
        (batch, with_candidate),
        (guidance, guided),
    ])
}

#[test]
// r[verify campaign.frontier.chained_identity]
fn the_admission_state_identity_frames_exactly_the_admission_event_identity()
-> crate::error::CampaignResult<()> {
    let admission = crate::frontier::fixture::admission_event()?;
    let state = crate::frontier::reconstruct(core::slice::from_ref(&admission))?;
    assert_eq!(state.state_id(), framed(&[admission.event_id()]));
    assert_eq!(
        state.state_id(),
        super::admission_state_id(admission.event_id())
    );
    assert_eq!(super::LABEL_FRONTIER_STATE_CHAIN, PINNED_LABEL);
    assert_eq!(state.state_id().kind, crate::identity::IdKind::State);
    Ok(())
}

#[test]
// r[verify campaign.frontier.chained_identity]
// r[verify campaign.frontier.equal]
fn each_applied_event_frames_exactly_the_previous_identity_and_the_event_identity()
-> crate::error::CampaignResult<()> {
    let steps = lineage(b"chain-candidate", RANK_HIGH)?;
    for pair in steps.windows(2) {
        let (_, previous) = &pair[0];
        let (event, next) = &pair[1];
        assert_eq!(event.state_before_id(), Some(previous.state_id()));
        assert_eq!(
            next.state_id(),
            framed(&[previous.state_id(), event.event_id()])
        );
        assert_eq!(
            next.state_id(),
            super::next_state_id(previous.state_id(), event.event_id())
        );
    }
    let events: alloc::vec::Vec<crate::model::CampaignControlEvent> =
        steps.iter().map(|(event, _)| event.clone()).collect();
    let rebuilt = crate::frontier::reconstruct(&events)?;
    assert_eq!(steps.last().map(|(_, state)| state), Some(&rebuilt));
    Ok(())
}

#[test]
// r[verify campaign.frontier.chained_identity]
// r[verify campaign.frontier.equal]
fn equal_lineages_give_equal_identities_and_different_lineages_do_not()
-> crate::error::CampaignResult<()> {
    let first = lineage(b"chain-candidate", RANK_HIGH)?;
    let second = lineage(b"chain-candidate", RANK_HIGH)?;
    assert_eq!(first, second);
    let reranked = lineage(b"chain-candidate", RANK_LOW)?;
    let relabelled = lineage(b"chain-other", RANK_HIGH)?;
    for (other, shared_prefix) in [
        (&reranked, SHARED_BY_RERANKED),
        (&relabelled, SHARED_BY_RELABELLED),
    ] {
        let first_ids = first.iter().map(|(_, state)| state.state_id());
        let other_ids = other.iter().map(|(_, state)| state.state_id());
        let equal_ids = first_ids
            .zip(other_ids)
            .take_while(|(left, right)| left == right)
            .count();
        assert_eq!(equal_ids, shared_prefix);
        assert_ne!(
            first.last().map(|(_, state)| state.state_id()),
            other.last().map(|(_, state)| state.state_id())
        );
    }
    Ok(())
}
