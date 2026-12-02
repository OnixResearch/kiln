use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.claims] r[verify kiln.fleet.claims.scenario.lease]
fn stale_fences_and_bad_durations_are_refused() {
    let holder = super::agent("omp", "aspen3", "s1");
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln docs", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    let ctx = super::context(super::NOW + 1_000, &[], &[]);
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: claim.fence - 1,
                lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
            },
            &ctx
        ),
        "fleet_claim_stale"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::Release {
                identity: claim.identity.clone(),
                fence: claim.fence + 1,
                note: alloc::string::String::new(),
            },
            &ctx
        ),
        "fleet_claim_stale"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::Renew {
                identity: super::content('f'),
                fence: claim.fence,
                lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
            },
            &ctx
        ),
        "fleet_claim_unknown"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::Renew {
                identity: claim.identity,
                fence: claim.fence,
                lease_ms: super::super::MAX_CLAIM_LEASE_MS + 1,
            },
            &ctx
        ),
        "fleet_claim_lease"
    );
}

fn assert_sweep_expires_once(
    registry: &super::super::FleetClaimRegistry,
    claim: &super::super::FleetClaim,
    expires_ms: u64,
) {
    let late = super::context(expires_ms, &[], &[]);
    let (registry, swept, effects) =
        super::super::decide(registry, super::super::ClaimCommand::Sweep, &late)
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        swept,
        super::super::ClaimOutcome::Swept(alloc::vec![claim.identity.clone()])
    );
    assert!(matches!(
        effects.as_slice(),
        [super::super::ClaimEffect::PostRelease { subject, body, references: Some(parent), .. }]
            if subject == "RELEASE onixresearch/kiln docs"
                && body.contains(super::super::EXPIRED_RELEASE_REASON)
                && parent == "<expired-claim@kiln>"
    ));
    let (_, swept, effects) =
        super::super::decide(&registry, super::super::ClaimCommand::Sweep, &late)
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        swept,
        super::super::ClaimOutcome::Swept(alloc::vec::Vec::new())
    );
    assert!(effects.is_empty());
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::Release {
                identity: claim.identity.clone(),
                fence: claim.fence,
                note: alloc::string::String::new(),
            },
            &late
        ),
        "fleet_claim_stale"
    );
}

#[test]
fn renew_and_sweep_expire_claimed_locks() {
    let holder = super::agent("omp", "aspen3", "s1");
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln docs", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    let ctx = super::context(super::NOW + 1_000, &[], &[]);
    let (registry, _, _) = super::super::decide(
        &registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: super::super::MirrorStatus::Posted {
                message_id: Some("<expired-claim@kiln>".to_string()),
            },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let Ok((registry, super::super::ClaimOutcome::Renewed(renewed), effects)) =
        super::super::decide(
            &registry,
            super::super::ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: claim.fence,
                lease_ms: super::super::MAX_CLAIM_LEASE_MS,
            },
            &ctx,
        )
    else {
        unreachable!()
    };
    assert_eq!(
        renewed.expires_ms,
        super::NOW + 1_000 + super::super::MAX_CLAIM_LEASE_MS
    );
    assert!(effects.is_empty());
    let (unchanged, swept, effects) =
        super::super::decide(&registry, super::super::ClaimCommand::Sweep, &ctx)
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(unchanged, registry);
    assert_eq!(
        swept,
        super::super::ClaimOutcome::Swept(alloc::vec::Vec::new())
    );
    assert!(effects.is_empty());
    assert_sweep_expires_once(&registry, &claim, renewed.expires_ms);
}

#[test]
// r[verify kiln.fleet.mirror] r[verify kiln.fleet.mirror.scenario.articles]
fn claim_article_mirroring_enforces_immutability() {
    let holder = super::agent("claude", "aspen3", "0b8d3f5e-6c1a-4c2e-9d7f-2f6e1b0a9c11");
    let (registry, claim, effects) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln docs", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    let [
        super::super::ClaimEffect::PostClaim {
            identity,
            subject,
            body,
        },
    ] = effects.as_slice()
    else {
        unreachable!()
    };
    assert_eq!(identity, &claim.identity);
    assert_eq!(subject, "CLAIM onixresearch/kiln docs");
    assert!(body.contains("purpose: fleet slice"));
    assert!(body.contains("expected lease: 60 minutes"));
    assert!(body.contains("— kiln on britton-desktop for claude on aspen3, session 0b8d3f5e-6c1"));
    assert_eq!(
        super::super::pending_mirror_effects(&registry, super::COORDINATOR),
        Ok(effects)
    );

    let ctx = super::context(super::NOW + 1, &[], &[]);
    let posted = super::super::MirrorStatus::Posted {
        message_id: Some("<claim@kiln>".to_string()),
    };
    let (registry, recorded, effects) = super::super::decide(
        &registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: posted.clone(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(recorded, super::super::ClaimOutcome::Recorded);
    assert!(effects.is_empty());
    assert!(
        super::super::pending_mirror_effects(&registry, super::COORDINATOR)
            .unwrap_or_else(|_| unreachable!())
            .is_empty()
    );
    let mirror = |status| super::super::ClaimCommand::MirrorObserved {
        identity: claim.identity.clone(),
        release: false,
        status,
    };
    assert_eq!(
        super::refused_code(&registry, mirror(super::super::MirrorStatus::Failed), &ctx),
        "fleet_claim_mirror"
    );
    assert!(matches!(
        super::super::decide(&registry, mirror(posted), &ctx),
        Ok((_, super::super::ClaimOutcome::Recorded, _))
    ));
}
