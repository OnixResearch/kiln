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
