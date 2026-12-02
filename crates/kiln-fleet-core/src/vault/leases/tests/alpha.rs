use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.claims]
fn same_holder_subsumption_and_other_tool_conflict() {
    let mine = super::agent("omp", "aspen3", "s-mine");
    let (registry, first, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln crates", &mine),
        &super::context(super::NOW, &[], &[]),
    );
    assert_eq!(
        super::super::decide(
            &registry,
            super::acquire_command("onixresearch/kiln crates/", &mine),
            &super::context(super::NOW + 1, &[], &[])
        ),
        Ok((
            registry.clone(),
            super::super::ClaimOutcome::Existing(first.clone()),
            alloc::vec::Vec::new()
        ))
    );
    assert_eq!(
        super::super::decide(
            &registry,
            super::acquire_command("OnixResearch/kiln crates/kiln-core", &mine),
            &super::context(super::NOW + 2, &[], &[])
        ),
        Ok((
            registry.clone(),
            super::super::ClaimOutcome::Existing(first),
            alloc::vec::Vec::new()
        ))
    );
    assert!(matches!(
        super::outcome(
            &registry,
            super::acquire_command(
                "OnixResearch/kiln crates",
                &super::agent("claude", "aspen3", "s-mine")
            ),
            &super::context(super::NOW + 3, &[], &[])
        ),
        super::super::ClaimOutcome::Conflict(super::super::ClaimConflict::Claim { .. })
    ));
}

#[test]
fn expired_own_attempt_and_stale_foreign_do_not_conflict() {
    let mine = super::agent("omp", "aspen3", "s-mine");
    let other = super::agent("codex", "aspen1", "s-other");
    let (registry, first, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln crates", &mine),
        &super::context(super::NOW, &[], &[]),
    );
    assert!(matches!(
        super::super::decide(
            &registry,
            super::acquire_command("OnixResearch/kiln crates", &other),
            &super::context(
                first.expires_ms + super::super::DEFAULT_CLAIM_LEASE_MS,
                &[],
                &[]
            )
        ),
        Ok((_, super::super::ClaimOutcome::Granted(_), _))
    ));
    let attempts = [super::super::AttemptScope {
        attempt: super::content('a'),
        scope: super::scope("OnixResearch/kiln src"),
    }];
    let command = super::super::ClaimCommand::Acquire {
        scope: super::scope("OnixResearch/kiln src/lib.rs"),
        holder: other.clone(),
        purpose: "attempt work".to_string(),
        lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
        attempt: Some(super::content('a')),
    };
    let (_, own, _) = super::granted(
        &registry,
        command,
        &super::context(super::NOW, &attempts, &[]),
    );
    assert_eq!(own.attempt, Some(super::content('a')));
    let foreign = [super::super::ForeignClaim {
        scope: super::scope("aspen3 system"),
        message_id: "<old@aspen3>".to_string(),
        author: "aspen3".to_string(),
        date_unix_ms: super::NOW - super::super::FOREIGN_CLAIM_STALE_MS - 1,
    }];
    assert!(matches!(
        super::super::decide(
            &registry,
            super::acquire_command("aspen3 system", &other),
            &super::context(super::NOW, &[], &foreign)
        ),
        Ok((_, super::super::ClaimOutcome::Granted(_), _))
    ));
}

fn acquire_with(
    holder: super::super::FleetAgent,
    purpose: &str,
    lease_ms: u64,
) -> super::super::ClaimCommand {
    super::super::ClaimCommand::Acquire {
        scope: super::scope("OnixResearch/kiln docs"),
        holder,
        purpose: purpose.to_string(),
        lease_ms,
        attempt: None,
    }
}

#[test]
// r[verify kiln.fleet.claims]
fn malformed_holder_and_purpose_acquisitions_are_refused() {
    let registry = super::super::FleetClaimRegistry::default();
    let ctx = super::context(super::NOW, &[], &[]);
    let holder = super::agent("omp", "aspen3", "s1");
    let lease = super::super::DEFAULT_CLAIM_LEASE_MS;
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(super::agent("omp", "aspen 3", "s1"), "x", lease),
            &ctx
        ),
        "fleet_claim_holder"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(super::agent("", "aspen3", "s1"), "x", lease),
            &ctx
        ),
        "fleet_claim_holder"
    );
    assert_eq!(
        super::refused_code(&registry, acquire_with(holder.clone(), "", lease), &ctx),
        "fleet_claim_purpose"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(
                holder.clone(),
                &"p".repeat(super::super::MAX_PURPOSE_BYTES + 1),
                lease
            ),
            &ctx
        ),
        "fleet_claim_purpose"
    );
    assert_eq!(
        super::refused_code(&registry, acquire_with(holder, "a\nb", lease), &ctx),
        "fleet_claim_purpose"
    );
}

#[test]
fn malformed_lease_mirror_scope_and_cap_are_refused() {
    let registry = super::super::FleetClaimRegistry::default();
    let ctx = super::context(super::NOW, &[], &[]);
    let holder = super::agent("omp", "aspen3", "s1");
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(holder.clone(), "x", super::super::MIN_CLAIM_LEASE_MS - 1),
            &ctx
        ),
        "fleet_claim_lease"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(holder.clone(), "x", super::super::MAX_CLAIM_LEASE_MS + 1),
            &ctx
        ),
        "fleet_claim_lease"
    );
    assert_eq!(
        super::refused_code(
            &registry,
            acquire_with(
                holder.clone(),
                "token ghp_abc",
                super::super::DEFAULT_CLAIM_LEASE_MS
            ),
            &ctx
        ),
        "fleet_claim_mirror"
    );
    let uncanonical = super::super::ClaimCommand::Acquire {
        scope: crate::scope::FleetScope {
            target: crate::FleetTarget::Repository("OnixResearch/kiln".to_string()),
            path: crate::ScopePath::Whole,
        },
        holder,
        purpose: "x".to_string(),
        lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
        attempt: None,
    };
    assert_eq!(
        super::refused_code(&registry, uncanonical, &ctx),
        "fleet_scope"
    );

    let mut full = super::super::FleetClaimRegistry::default();
    for index in 0..super::super::MAX_OPEN_FLEET_CLAIMS {
        let h = super::agent("omp", "aspen3", &alloc::format!("s{index}"));
        let (next, _, _) = super::granted(
            &full,
            super::acquire_command(&alloc::format!("OnixResearch/kiln path{index}"), &h),
            &ctx,
        );
        full = next;
    }
    assert_eq!(
        super::refused_code(
            &full,
            super::acquire_command(
                "OnixResearch/kiln last",
                &super::agent("omp", "aspen3", "last")
            ),
            &ctx
        ),
        "fleet_claim_limit"
    );
}
