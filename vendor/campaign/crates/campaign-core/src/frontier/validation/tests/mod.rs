//! Lineage checks over situations no control lineage reaches, built through the test-only
//! fixture.

/// A candidate under a known moment at depth `u64::MAX` would sit at an unrepresentable depth:
/// intake answers `ArithmeticOverflow` instead of wrapping. No lineage reaches that depth, so the
/// moment is added through the test-only fixture.
#[test]
// r[verify campaign.budgets.overflow]
fn a_candidate_under_a_moment_at_the_deepest_depth_overflows() -> crate::error::CampaignResult<()> {
    let deep_parent = crate::frontier::fixture::id(crate::identity::IdKind::ChildMoment, b"deep");
    let state =
        crate::frontier::fixture::admitted()?.with_known_moment(crate::frontier::KnownMoment {
            moment_id: deep_parent,
            depth: u64::MAX,
        });
    assert_eq!(state.known_moment_depth(deep_parent), Some(u64::MAX));
    let mut record = crate::frontier::fixture::candidate(&state, b"deep");
    record.parent_moment_id = deep_parent;
    assert_eq!(
        crate::frontier::fixture::candidate_event(&state, record),
        Err(crate::error::CampaignError::ArithmeticOverflow)
    );
    let shallow = crate::frontier::fixture::candidate(&state, b"shallow");
    assert!(crate::frontier::fixture::candidate_event(&state, shallow).is_ok());
    Ok(())
}
