use alloc::string::ToString;

fn seeded_watchdog_run() -> (
    super::super::SwarmRun,
    crate::claims::FleetClaimRegistry,
    crate::claims::FleetClaim,
) {
    let run = super::create_run(super::base_config());
    let (claims, granted_claim) = super::acquire_claim(
        "OnixResearch/kiln crates/kiln-core/src/fleet",
        "antigravity",
        "aspen3",
        "swarm-author",
        60_000,
    );
    let mut author_req = super::spawn_request(
        "author",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
    );
    author_req.claim_identity = Some(granted_claim.identity.clone());
    author_req.claim_fence = Some(granted_claim.fence);
    let (run, _, _) = super::super::admit_spawn(&run, None, author_req, &claims, 1_100)
        .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request("verifier", super::super::SwarmRole::Verifier, None),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    (run, claims, granted_claim)
}

#[test]
// r[verify kiln.fleet.swarm.watchdog]
// r[verify kiln.fleet.swarm.watchdog.scenario.wake_deadlock_stale]
fn watchdog_detects_deadlocks_and_wakes_mentioned_members() {
    let (run, claims, _) = seeded_watchdog_run();
    let head = run.board.head_seq();
    let (deadlocked, _) = super::super::update_member_state(
        &run,
        "author",
        super::super::SwarmMemberState::Waiting { since_seq: head },
        0,
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (deadlocked, _) = super::super::update_member_state(
        &deadlocked,
        "verifier",
        super::super::SwarmMemberState::Waiting { since_seq: head },
        0,
        1_300,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));

    let actions = super::super::evaluate_watchdog(&deadlocked, &claims, 2_000);
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::DeadlockEscalation { waiting_members, .. }]
        if waiting_members == &alloc::vec!["author".to_string(), "verifier".to_string()]
    ));

    let (with_mention, post) = super::super::post_to_board(
        &deadlocked,
        super::super::BoardPostInput {
            sender: "author".to_string(),
            kind: super::super::BoardPostKind::Handoff,
            mentions: alloc::vec![super::super::MentionTarget::Member("verifier".to_string())],
            body: "Ready for verification".to_string(),
            in_reply_to: None,
            candidate_commit: Some(super::commit('d')),
            now_ms: 2_100,
        },
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let actions = super::super::evaluate_watchdog(&with_mention, &claims, 2_200);
    assert!(matches!(
        actions.as_slice(),
        [super::super::WatchdogAction::WakeMember { member, unread_seqs, .. }]
        if member == "verifier" && unread_seqs == &alloc::vec![post.seq]
    ));
    let (woken, _, wd_post) =
        super::super::record_watchdog_pass(&with_mention, &claims, true, 2_200)
            .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(
        woken.members.get("verifier").map(|member| &member.state),
        Some(&super::super::SwarmMemberState::Working)
    );
    assert_eq!(
        wd_post.map(|entry| entry.kind),
        Some(super::super::BoardPostKind::Watchdog)
    );
}

#[test]
// r[verify kiln.fleet.swarm.watchdog]
// r[verify kiln.fleet.swarm.watchdog.scenario.wake_deadlock_stale]
fn watchdog_escalates_stale_observations_and_invalid_claims() {
    let (run, claims, granted_claim) = seeded_watchdog_run();

    let stale_actions = super::super::evaluate_watchdog(&run, &claims, 100_000);
    assert!(stale_actions.iter().any(|action| matches!(
        action,
        super::super::WatchdogAction::StaleObservationEscalation { member, .. }
            if member == "author"
    )));

    let missing_claim_actions =
        super::super::evaluate_watchdog(&run, &crate::claims::FleetClaimRegistry::default(), 2_000);
    assert!(missing_claim_actions.iter().any(|action| matches!(
        action,
        super::super::WatchdogAction::StaleObservationEscalation { member, .. }
            if member == "author"
    )));

    let mut wrong_fence_run = run;
    if let Some(author) = wrong_fence_run.members.get_mut("author") {
        author.claim_fence = Some(granted_claim.fence + 1);
    }
    let wrong_fence_actions = super::super::evaluate_watchdog(&wrong_fence_run, &claims, 2_000);
    assert!(wrong_fence_actions.iter().any(|action| matches!(
        action,
        super::super::WatchdogAction::StaleObservationEscalation { member, .. }
            if member == "author"
    )));
}
