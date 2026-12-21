use alloc::string::ToString;

fn widen_to_whole(
    reg: &super::super::FleetClaimRegistry,
    claim: &super::super::FleetClaim,
    ctx: &super::super::ClaimContext<'_>,
) -> (super::super::FleetClaimRegistry, super::super::ClaimOutcome) {
    let whole = super::scope("OnixResearch/kiln .");
    // Unforced ClaimCommand::Widen targeting `.` must fail closed.
    assert_eq!(
        super::refused_code(
            reg,
            super::super::ClaimCommand::Widen {
                identity: claim.identity.clone(),
                fence: claim.fence,
                lease_ms: super::super::default_lease_for(&whole),
                new_scope: whole.clone(),
            },
            ctx,
        ),
        "fleet_claim_whole_refused"
    );
    let (next, outcome, _) = super::super::decide(
        reg,
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![whole.clone()],
            holder: claim.holder.clone(),
            purpose: claim.purpose.clone(),
            lease_ms: super::super::default_lease_for(&whole),
            attempt: None,
            force_whole: true,
            whole_reason: Some("workspace widen".to_string()),
            pinned: alloc::vec::Vec::new(),
            known_units: alloc::vec::Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    (next, outcome)
}

#[test]
fn subsumption_narrowing_and_atomic_widening_preserve_locks() {
    let holder = super::agent("omp", "britton-desktop", "s1");
    let other = super::agent("codex", "aspen3", "s2");
    let ctx = super::context(super::NOW, &[], &[]);

    let (reg, whole, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln .", &holder),
        &ctx,
    );
    assert_eq!(
        super::outcome(
            &reg,
            super::acquire_command("OnixResearch/kiln crates/kiln-core", &holder),
            &ctx
        ),
        super::super::ClaimOutcome::Existing(whole.clone())
    );

    let (reg, narrowed_out, _) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Narrow {
            identity: whole.identity,
            fence: whole.fence,
            new_scope: super::scope("OnixResearch/kiln crates/kiln-core"),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let super::super::ClaimOutcome::Narrowed(narrowed) = narrowed_out else {
        unreachable!("expected Narrowed");
    };
    assert!(narrowed.expires_ms <= whole.expires_ms);
    let (reg, other_docs, _) = super::granted(
        &reg,
        super::acquire_command("OnixResearch/kiln docs", &other),
        &ctx,
    );
    assert_eq!(
        super::refused_code(
            &reg,
            super::acquire_command("OnixResearch/kiln .", &holder),
            &ctx
        ),
        "fleet_claim_overclaim"
    );

    let (after_conflict, widen_conflict) = widen_to_whole(&reg, &narrowed, &ctx);
    assert!(matches!(
        widen_conflict,
        super::super::ClaimOutcome::Conflict(_)
    ));
    assert_eq!(after_conflict, reg);

    let (reg, _, _) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Release {
            identity: other_docs.identity,
            fence: other_docs.fence,
            note: "done".to_string(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let (reg, widened_out) = widen_to_whole(&reg, &narrowed, &ctx);
    assert!(matches!(
        widened_out,
        super::super::ClaimOutcome::Widened(_)
    ));
    assert_eq!(reg.live(super::NOW).count(), 1);
}

#[test]
fn holder_whole_target_and_whole_machine_bounds_are_enforced() {
    let holder = super::agent("omp", "britton-desktop", "s1");
    let ctx = super::context(super::NOW, &[], &[]);
    let (reg, _, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln .", &holder),
        &ctx,
    );
    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::Acquire {
                scope: super::scope("britton-desktop system"),
                holder: holder.clone(),
                purpose: "deploy".to_string(),
                lease_ms: super::super::MAX_WHOLE_MACHINE_LEASE_MS + 1,
                attempt: None,
            },
            &ctx,
        ),
        "fleet_claim_lease"
    );
    let (reg, _, _) = super::granted(
        &reg,
        super::acquire_command("britton-desktop system", &holder),
        &ctx,
    );
    assert_eq!(
        super::refused_code(&reg, super::acquire_command("aspen3 system", &holder), &ctx),
        "fleet_claim_holder_limit"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            super::acquire_command("OnixResearch/lattice .", &holder),
            &ctx
        ),
        "fleet_claim_holder_limit"
    );
    assert!(matches!(
        super::outcome(
            &reg,
            super::acquire_command("OnixResearch/lattice crates/lattice-core", &holder),
            &ctx
        ),
        super::super::ClaimOutcome::Granted(_)
    ));
}

fn check_registry_rules(registry: &super::super::FleetClaimRegistry, now_ms: u64) {
    let live: alloc::vec::Vec<&super::super::FleetClaim> = registry.live(now_ms).collect();
    for (idx, left) in live.iter().enumerate() {
        for right in live.iter().skip(idx + 1) {
            assert!(!crate::scope::overlaps(&left.scope, &right.scope));
        }
        assert!(left.expires_ms.saturating_sub(now_ms) <= super::super::max_lease_for(&left.scope));
        assert!(left.fence < registry.next_fence);
    }
    let mut counts: alloc::collections::BTreeMap<&super::super::FleetAgent, (usize, usize, usize)> =
        alloc::collections::BTreeMap::new();
    for claim in &live {
        let entry = counts.entry(&claim.holder).or_insert((0, 0, 0));
        entry.0 += 1;
        if claim.scope.is_whole() {
            entry.1 += 1;
        }
        if claim.scope.is_whole_machine() {
            entry.2 += 1;
        }
    }
    for (total, whole, whole_machine) in counts.values().copied() {
        assert!(total <= super::super::MAX_OPEN_CLAIMS_PER_HOLDER);
        assert!(whole <= super::super::MAX_WHOLE_CLAIMS_PER_HOLDER);
        assert!(whole_machine <= super::super::MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER);
    }
}

fn explore_claim_transitions(
    reg: &super::super::FleetClaimRegistry,
    now_ms: u64,
    scopes: &[crate::scope::FleetScope],
    queue: &mut alloc::collections::VecDeque<(super::super::FleetClaimRegistry, u64)>,
) {
    let ctx = super::context(now_ms, &[], &[]);
    for claim in reg.claims.values() {
        if let Ok((next, _, _)) = super::super::decide(
            reg,
            super::super::ClaimCommand::Release {
                identity: claim.identity.clone(),
                fence: claim.fence,
                note: "rel".to_string(),
            },
            &ctx,
        ) {
            check_registry_rules(&next, now_ms);
        }
        for sc in scopes {
            match super::super::decide(
                reg,
                super::super::ClaimCommand::Widen {
                    identity: claim.identity.clone(),
                    fence: claim.fence,
                    new_scope: sc.clone(),
                    lease_ms: super::super::default_lease_for(sc),
                },
                &ctx,
            ) {
                Ok((next, super::super::ClaimOutcome::Widened(_), _)) => {
                    check_registry_rules(&next, now_ms);
                    if reg.next_fence <= 4 && queue.len() < 512 {
                        queue.push_back((next, now_ms));
                    }
                }
                Ok((next, super::super::ClaimOutcome::Conflict(_), _)) => assert_eq!(next, *reg),
                Ok(_) | Err(_) => {}
            }
            if let Ok((next, super::super::ClaimOutcome::Narrowed(narrowed), _)) =
                super::super::decide(
                    reg,
                    super::super::ClaimCommand::Narrow {
                        identity: claim.identity.clone(),
                        fence: claim.fence,
                        new_scope: sc.clone(),
                    },
                    &ctx,
                )
            {
                assert!(narrowed.expires_ms <= claim.expires_ms);
                check_registry_rules(&next, now_ms);
            }
        }
    }
}

#[test]
fn claim_state_machine_invariants_hold_under_exhaustive_bfs() {
    let scopes = [
        super::scope("o/r ."),
        super::scope("o/r a"),
        super::scope("o/r a/b"),
        super::scope("o/r c"),
        super::scope("m1 system"),
        super::scope("m2 system"),
    ];
    let holders = [
        super::agent("omp", "h1", "s1"),
        super::agent("codex", "h2", "s2"),
    ];
    let mut queue = alloc::collections::VecDeque::with_capacity(512);
    queue.push_back((super::super::FleetClaimRegistry::default(), super::NOW));

    let mut explored = 0usize;
    while let Some((reg, now_ms)) = queue.pop_front() {
        check_registry_rules(&reg, now_ms);
        explored += 1;
        if explored >= 120 {
            break;
        }
        let ctx = super::context(now_ms, &[], &[]);
        if reg.next_fence <= 4 {
            for holder in &holders {
                for sc in &scopes {
                    let cmd = super::super::ClaimCommand::Acquire {
                        scope: sc.clone(),
                        holder: holder.clone(),
                        purpose: "bfs".to_string(),
                        lease_ms: super::super::default_lease_for(sc),
                        attempt: None,
                    };
                    if let Ok((next, super::super::ClaimOutcome::Granted(_), _)) =
                        super::super::decide(&reg, cmd, &ctx)
                    {
                        check_registry_rules(&next, now_ms);
                        if queue.len() < 512 {
                            queue.push_back((next, now_ms));
                        }
                    }
                }
            }
        }
        explore_claim_transitions(&reg, now_ms, &scopes, &mut queue);
        let far = now_ms + super::super::MAX_CLAIM_LEASE_MS + super::super::MS_PER_MINUTE;
        let (swept, _, _) = super::super::decide(
            &reg,
            super::super::ClaimCommand::Sweep,
            &super::context(far, &[], &[]),
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(swept.live(far).count(), 0);
    }
}
