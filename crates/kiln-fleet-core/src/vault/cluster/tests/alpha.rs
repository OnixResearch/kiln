use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.swarm.delegation]
// r[verify kiln.fleet.swarm.delegation.scenario.scope_widening]
fn scope_widening_outside_envelope_is_refused() {
    let run = super::create_run(super::base_config());
    let claims = crate::claims::FleetClaimRegistry::default();

    for widened in [
        "OnixResearch/kiln .",
        "OnixResearch/kiln crates",
        "OnixResearch/kiln crates/kiln-corex",
        "OnixResearch/kiln docs",
        "OnixResearch/other crates/kiln-core",
        "aspen3 system",
    ] {
        let err = super::super::admit_spawn(
            &run,
            None,
            super::spawn_request("author-bad", super::super::SwarmRole::Author, Some(widened)),
            &claims,
            1_100,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected refusal for {widened}"));
        assert_eq!(err.code, "fleet_swarm_scope_widening", "{widened}");
    }

    let (next, member, post) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request(
            "author-core",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(member.name, "author-core");
    assert_eq!(
        member.scope,
        Some(super::scope("onixresearch/kiln crates/kiln-core/src/fleet"))
    );
    assert_eq!(post.seq, 1);
    assert_eq!(post.kind, super::super::BoardPostKind::Brief);
    assert_eq!(next.active_member_count(), 1);
}

#[test]
// r[verify kiln.fleet.swarm.delegation]
// r[verify kiln.fleet.swarm.delegation.scenario.verifier_read_only]
fn verifier_cannot_hold_write_scope_or_claim() {
    let run = super::create_run(super::base_config());
    let claims = crate::claims::FleetClaimRegistry::default();

    let mut with_scope = super::spawn_request(
        "verifier",
        super::super::SwarmRole::Verifier,
        Some("OnixResearch/kiln crates/kiln-core"),
    );
    let err = super::super::admit_spawn(&run, None, with_scope.clone(), &claims, 1_100)
        .err()
        .unwrap_or_else(|| unreachable!("expected verifier scope refusal"));
    assert_eq!(err.code, "fleet_swarm_verifier_scope");

    with_scope.scope = None;
    with_scope.claim_identity = Some(super::content('a'));
    let err = super::super::admit_spawn(&run, None, with_scope.clone(), &claims, 1_100)
        .err()
        .unwrap_or_else(|| unreachable!("expected verifier claim refusal"));
    assert_eq!(err.code, "fleet_swarm_verifier_scope");

    with_scope.claim_identity = None;
    with_scope.claim_fence = Some(7);
    let err = super::super::admit_spawn(&run, None, with_scope, &claims, 1_100)
        .err()
        .unwrap_or_else(|| unreachable!("expected verifier fence refusal"));
    assert_eq!(err.code, "fleet_swarm_verifier_scope");

    let (_, verifier, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request("verifier", super::super::SwarmRole::Verifier, None),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(verifier.role, super::super::SwarmRole::Verifier);
    assert!(verifier.scope.is_none());
    assert!(verifier.claim_identity.is_none());
}

fn assert_admit_err(
    run: &super::super::SwarmRun,
    request: super::super::SpawnMemberRequest,
    claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
    expected_code: &str,
) {
    let err = super::super::admit_spawn(run, None, request, claims, now_ms)
        .err()
        .unwrap_or_else(|| unreachable!("expected refusal {expected_code}"));
    assert_eq!(err.code, expected_code);
}

#[test]
// r[verify kiln.fleet.swarm.delegation]
// r[verify kiln.fleet.swarm.delegation.scenario.overlap_and_bounds]
fn external_and_intra_swarm_author_scope_overlaps_are_refused() {
    let run = super::create_run(super::base_config());
    let (claims, external_claim) = super::acquire_claim(
        "OnixResearch/kiln crates/kiln-core/src/build",
        "omp",
        "aspen2",
        "other-session",
        600_000,
    );

    assert_admit_err(
        &run,
        super::spawn_request(
            "author-build",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/build/graph.rs"),
        ),
        &claims,
        1_100,
        "fleet_swarm_claim_conflict",
    );

    let mut forged = super::spawn_request(
        "author-forged",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/kiln-core/src/build/graph.rs"),
    );
    forged.claim_identity = Some(external_claim.identity);
    forged.claim_fence = Some(external_claim.fence);
    assert_admit_err(
        &run,
        forged.clone(),
        &claims,
        1_100,
        "fleet_swarm_claim_conflict",
    );

    forged.host = "aspen2".to_string();
    forged.claim_fence = Some(external_claim.fence + 99);
    assert_admit_err(&run, forged, &claims, 1_100, "fleet_swarm_claim_conflict");

    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request(
            "author-fleet",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_admit_err(
        &run,
        super::spawn_request(
            "author-fleet-sub",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet/swarm"),
        ),
        &claims,
        1_300,
        "fleet_swarm_scope_conflict",
    );
}

#[test]
// r[verify kiln.fleet.swarm.delegation]
// r[verify kiln.fleet.swarm.delegation.scenario.overlap_and_bounds]
fn concurrency_cap_and_exhausted_budget_refuse_spawns() {
    let mut config = super::base_config();
    config.max_concurrency = 2;
    config.budget_ceiling_units = 100;
    let run = super::create_run(config);
    let claims = crate::claims::FleetClaimRegistry::default();

    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request(
            "author-fleet",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_200,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request("verifier", super::super::SwarmRole::Verifier, None),
        &claims,
        1_400,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));

    let third = super::spawn_request(
        "author-third",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/kiln-core/src/types"),
    );
    assert_admit_err(
        &run,
        third.clone(),
        &claims,
        1_500,
        "fleet_swarm_concurrency",
    );

    let (run, _) = super::super::update_member_state(
        &run,
        "author-fleet",
        super::super::SwarmMemberState::Retired,
        100,
        1_600,
    )
    .unwrap_or_else(|error| unreachable!("{error:?}"));
    assert_eq!(run.budget.remaining(), 0);
    assert_admit_err(&run, third, &claims, 1_700, "fleet_swarm_budget");
}

#[test]
fn admit_and_watchdog_respect_widened_extra_scopes_and_carved_units() {
    let now_ms = 1_000_000;
    let mut cfg = super::base_config();
    cfg.envelope.allowed_scopes = alloc::vec![super::scope("onixresearch/kiln .")];
    let run = super::create_run(cfg);

    let ctx = crate::claims::ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let ext_holder = crate::claims::FleetAgent {
        tool: "omp".to_string(),
        host: "aspen2".to_string(),
        session: "ext-widened".to_string(),
    };
    let scope_a = super::scope("onixresearch/kiln crates/a");
    let scope_b = super::scope("onixresearch/kiln crates/b");
    let acq_set = crate::claims::ClaimCommand::AcquireSet {
        scopes: alloc::vec![scope_a.clone(), scope_b.clone()],
        holder: ext_holder,
        purpose: "widened claim".to_string(),
        lease_ms: 600_000,
        attempt: None,
        force_whole: false,
        whole_reason: None,
        pinned: alloc::vec::Vec::new(),
        known_units: alloc::vec::Vec::new(),
        holder_pid: None,
        rex_block_id: None,
    };
    let (reg_widened, widened_claim) = match crate::claims::decide(
        &crate::claims::FleetClaimRegistry::default(),
        acq_set,
        &ctx,
    ) {
        Ok((reg, crate::claims::ClaimOutcome::Granted(claim), _)) => (reg, claim),
        other => unreachable!("{other:?}"),
    };

    // Unbound author overlapping external widened `extra_scopes` MUST be refused.
    assert_admit_err(
        &run,
        super::spawn_request(
            "author-overlap-extra",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/b/src"),
        ),
        &reg_widened,
        now_ms,
        "fleet_swarm_claim_conflict",
    );

    // Author bound to the widened claim on its `extra_scopes` unit MUST be admitted.
    let mut bound_extra = super::spawn_request(
        "author-extra-bound",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/b"),
    );
    bound_extra.host = "aspen2".to_string();
    bound_extra.claim_identity = Some(widened_claim.identity.clone());
    bound_extra.claim_fence = Some(widened_claim.fence);
    assert!(super::super::admit_spawn(&run, None, bound_extra, &reg_widened, now_ms).is_ok());

    // Whole-repo claim carved on `crates/b`: carved holder may spawn, original whole-claim
    // member working on `crates/b` is flagged by watchdog, and stale binding is refused even
    // after the carved-out claim releases.
    let whole_holder = crate::claims::FleetAgent {
        tool: "omp".to_string(),
        host: "aspen1".to_string(),
        session: "whole-sess".to_string(),
    };
    let carver_holder = crate::claims::FleetAgent {
        tool: "omp".to_string(),
        host: "aspen3".to_string(),
        session: "carver-sess".to_string(),
    };
    let acq_whole = crate::claims::ClaimCommand::AcquireSet {
        scopes: alloc::vec![super::scope("onixresearch/kiln .")],
        holder: whole_holder,
        purpose: "whole repo".to_string(),
        lease_ms: crate::claims::MAX_WHOLE_REPO_LEASE_MS,
        attempt: None,
        force_whole: true,
        whole_reason: Some("mechanical format".to_string()),
        pinned: alloc::vec::Vec::new(),
        known_units: alloc::vec!["crates/a".to_string(), "crates/b".to_string()],
        holder_pid: None,
        rex_block_id: None,
    };
    let (reg_whole, whole_claim) = match crate::claims::decide(
        &crate::claims::FleetClaimRegistry::default(),
        acq_whole,
        &ctx,
    ) {
        Ok((reg, crate::claims::ClaimOutcome::Granted(claim), _)) => (reg, claim),
        other => unreachable!("{other:?}"),
    };
    let mut pre_carve = super::spawn_request(
        "author-whole",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/b"),
    );
    pre_carve.host = "aspen1".to_string();
    pre_carve.claim_identity = Some(whole_claim.identity.clone());
    pre_carve.claim_fence = Some(whole_claim.fence);
    let (mut run_with_whole, _, _) =
        super::super::admit_spawn(&run, None, pre_carve, &reg_whole, now_ms)
            .unwrap_or_else(|e| unreachable!("{e:?}"));

    let carve_ms = now_ms + crate::claims::AUTO_CARVE_GRACE_MS + 10;
    let carve_ctx = crate::claims::ClaimContext {
        now_ms: carve_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let carve_cmd = crate::claims::ClaimCommand::AcquireSet {
        scopes: alloc::vec![scope_b],
        holder: carver_holder,
        purpose: "carve b".to_string(),
        lease_ms: 600_000,
        attempt: None,
        force_whole: false,
        whole_reason: None,
        pinned: alloc::vec::Vec::new(),
        known_units: alloc::vec::Vec::new(),
        holder_pid: None,
        rex_block_id: None,
    };
    let (reg_carved, carved_claim) =
        match crate::claims::decide(&reg_whole, carve_cmd, &carve_ctx) {
            Ok((reg, crate::claims::ClaimOutcome::Granted(claim), _)) => (reg, claim),
            other => unreachable!("{other:?}"),
        };

    // Carver bound to its freshly carved claim MUST be admitted without false conflict.
    let mut carver_req = super::spawn_request(
        "author-carver",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/b"),
    );
    carver_req.host = "aspen3".to_string();
    carver_req.claim_identity = Some(carved_claim.identity.clone());
    carver_req.claim_fence = Some(carved_claim.fence);
    assert!(super::super::admit_spawn(&run, None, carver_req, &reg_carved, carve_ms).is_ok());

    // Watchdog MUST flag `author-whole` whose bound whole-repo claim lost `crates/b`.
    if let Some(member) = run_with_whole.members.get_mut("author-whole") {
        member.observed_ms = carve_ms;
    }
    let actions = super::super::evaluate_watchdog(&run_with_whole, &reg_carved, carve_ms);
    assert!(actions.iter().any(|a| matches!(
        a,
        super::super::WatchdogAction::StaleObservationEscalation { member, .. }
            if member == "author-whole"
    )));

    // Even after the carver releases, binding `crates/b` to `whole_claim` MUST still fail.
    let (reg_after_release, _, _) = crate::claims::decide(
        &reg_carved,
        crate::claims::ClaimCommand::Release {
            identity: carved_claim.identity,
            fence: carved_claim.fence,
            note: "done".to_string(),
        },
        &carve_ctx,
    )
    .unwrap_or_else(|e| unreachable!("{e:?}"));
    let mut stale_bind = super::spawn_request(
        "author-stale-carved",
        super::super::SwarmRole::Author,
        Some("OnixResearch/kiln crates/b"),
    );
    stale_bind.host = "aspen1".to_string();
    stale_bind.claim_identity = Some(whole_claim.identity);
    stale_bind.claim_fence = Some(whole_claim.fence);
    assert_admit_err(
        &run,
        stale_bind,
        &reg_after_release,
        carve_ms,
        "fleet_swarm_claim_conflict",
    );
}

#[test]
fn paused_quota_transition_never_regresses_member_read_cursor() {
    let run = super::create_run(super::base_config());
    let claims = crate::claims::FleetClaimRegistry::default();
    let (run, _, _) = super::super::admit_spawn(
        &run,
        None,
        super::spawn_request(
            "author-cursor",
            super::super::SwarmRole::Author,
            Some("OnixResearch/kiln crates/kiln-core/src/fleet"),
        ),
        &claims,
        1_100,
    )
    .unwrap_or_else(|e| unreachable!("{e:?}"));
    let (run, post) = super::super::post_to_board(
        &run,
        super::super::BoardPostInput {
            sender: "author-cursor".to_string(),
            kind: super::super::BoardPostKind::Status,
            mentions: alloc::vec::Vec::new(),
            body: "status update".to_string(),
            in_reply_to: None,
            candidate_commit: None,
            now_ms: 1_200,
        },
    )
    .unwrap_or_else(|e| unreachable!("{e:?}"));
    let run = super::super::advance_read_cursor(&run, "author-cursor", post.seq)
        .unwrap_or_else(|e| unreachable!("{e:?}"));

    let (_, paused_member) = super::super::update_member_state(
        &run,
        "author-cursor",
        super::super::SwarmMemberState::PausedQuota {
            checkpoint_commit: None,
            board_cursor: 0,
            reason: "429 quota".to_string(),
            paused_ms: 1_300,
        },
        0,
        1_300,
    )
    .unwrap_or_else(|e| unreachable!("{e:?}"));
    assert_eq!(paused_member.last_read_seq, post.seq);
    assert!(matches!(
        paused_member.state,
        super::super::SwarmMemberState::PausedQuota { board_cursor, .. } if board_cursor == post.seq
    ));
}
