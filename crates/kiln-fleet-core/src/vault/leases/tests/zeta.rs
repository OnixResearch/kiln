//! Tests for `ReportTouched`, `RegisterWaiter`, whole-repo renewal narrowing, and auto-carve sweeps.

use alloc::string::ToString;

fn grant_whole(
    holder: &super::super::FleetAgent,
    pinned: alloc::vec::Vec<alloc::string::String>,
) -> (super::super::FleetClaimRegistry, super::super::FleetClaim) {
    let ctx = super::context(super::NOW, &[], &[]);
    let (reg, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![super::scope("OnixResearch/kiln .")],
            holder: holder.clone(),
            purpose: "wide op".to_string(),
            lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            attempt: None,
            force_whole: true,
            whole_reason: Some("repo-wide cleanup".to_string()),
            pinned,
            known_units: alloc::vec::Vec::new(),
        },
        &ctx,
    );
    (reg, claim)
}

#[test]
fn report_touched_deduplicates_and_rejects_bad_paths_and_stale_fences() {
    let holder = super::agent("omp", "aspen3", "s-touch");
    let (reg, claim) = grant_whole(&holder, alloc::vec::Vec::new());
    let ctx = super::context(super::NOW + 1_000, &[], &[]);

    let Ok((reg, super::super::ClaimOutcome::Touched(updated), effects)) = super::super::decide(
        &reg,
        super::super::ClaimCommand::ReportTouched {
            identity: claim.identity.clone(),
            fence: claim.fence,
            files: alloc::vec![
                "./crates/kiln-core/src/lib.rs".to_string(),
                "crates/kiln-core/src/lib.rs".to_string(),
            ],
            pinned: alloc::vec!["docs/".to_string()],
        },
        &ctx,
    ) else {
        unreachable!("expected Touched");
    };
    assert!(effects.is_empty());
    assert_eq!(
        updated.touched,
        alloc::vec!["crates/kiln-core/src/lib.rs".to_string()]
    );
    assert_eq!(updated.pinned, alloc::vec!["docs".to_string()]);

    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::ReportTouched {
                identity: claim.identity.clone(),
                fence: claim.fence + 1,
                files: alloc::vec!["docs/a.md".to_string()],
                pinned: alloc::vec::Vec::new(),
            },
            &ctx,
        ),
        "fleet_claim_stale"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::ReportTouched {
                identity: claim.identity,
                fence: claim.fence,
                files: alloc::vec!["../escape".to_string()],
                pinned: alloc::vec::Vec::new(),
            },
            &ctx,
        ),
        "fleet_claim_touched"
    );
}

#[test]
fn whole_repo_renew_auto_narrows_and_enforces_limit_and_waiter_block() {
    let holder = super::agent("omp", "aspen3", "s-renew");
    let waiter = super::agent("claude", "aspen2", "s-wait");
    let ctx = super::context(super::NOW + 1_000, &[], &[]);

    let (reg_empty, empty_whole) = grant_whole(&holder, alloc::vec::Vec::new());
    assert_eq!(
        super::refused_code(
            &reg_empty,
            super::super::ClaimCommand::Renew {
                identity: empty_whole.identity,
                fence: empty_whole.fence,
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            },
            &ctx,
        ),
        "fleet_claim_whole_untouched"
    );

    let (reg_narrow, partial) = grant_whole(&holder, alloc::vec!["docs".to_string()]);
    let (reg_narrow, _, _) = super::super::decide(
        &reg_narrow,
        super::super::ClaimCommand::ReportTouched {
            identity: partial.identity.clone(),
            fence: partial.fence,
            files: alloc::vec!["crates/kiln-core/src/a.rs".to_string()],
            pinned: alloc::vec::Vec::new(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let Ok((_, super::super::ClaimOutcome::Narrowed(narrowed), _)) = super::super::decide(
        &reg_narrow,
        super::super::ClaimCommand::Renew {
            identity: partial.identity,
            fence: partial.fence,
            lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
        },
        &ctx,
    ) else {
        unreachable!("expected auto-narrow on <3 touched units");
    };
    assert!(!narrowed.scope.is_whole_repo());
    assert_eq!(narrowed.all_scopes().count(), 2);
    assert_eq!(narrowed.renew_count, 1);

    let (reg_wide, wide) = grant_whole(&holder, alloc::vec::Vec::new());
    let (reg_wide, _, _) = super::super::decide(
        &reg_wide,
        super::super::ClaimCommand::ReportTouched {
            identity: wide.identity.clone(),
            fence: wide.fence,
            files: alloc::vec![
                "crates/a/src/lib.rs".to_string(),
                "crates/b/src/lib.rs".to_string(),
                "crates/c/src/lib.rs".to_string(),
            ],
            pinned: alloc::vec::Vec::new(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());

    let (reg_blocked, _, _) = super::super::decide(
        &reg_wide,
        super::super::ClaimCommand::RegisterWaiter {
            claim_identity: wide.identity.clone(),
            waiter,
            requested_scope: super::scope("OnixResearch/kiln docs"),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::refused_code(
            &reg_blocked,
            super::super::ClaimCommand::Renew {
                identity: wide.identity.clone(),
                fence: wide.fence,
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            },
            &ctx,
        ),
        "fleet_claim_waiter_blocked"
    );

    let Ok((reg_renewed, super::super::ClaimOutcome::Renewed(renewed), _)) = super::super::decide(
        &reg_wide,
        super::super::ClaimCommand::Renew {
            identity: wide.identity.clone(),
            fence: wide.fence,
            lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
        },
        &ctx,
    ) else {
        unreachable!("expected Renewed on >=3 touched units");
    };
    assert_eq!(renewed.renew_count, 1);
    assert_eq!(
        super::refused_code(
            &reg_renewed,
            super::super::ClaimCommand::Renew {
                identity: wide.identity,
                fence: wide.fence,
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            },
            &super::context(super::NOW + 2_000, &[], &[]),
        ),
        "fleet_claim_whole_renew_limit"
    );
}

#[test]
fn register_waiter_and_sweep_auto_carve_after_grace_and_legacy_registry_decodes() {
    let holder = super::agent("omp", "aspen3", "s-holder");
    let waiter = super::agent("claude", "aspen2", "s-waiter");
    let (reg, claim) = grant_whole(&holder, alloc::vec!["crates/kiln-fleet".to_string()]);
    let ctx = super::context(super::NOW + 1_000, &[], &[]);

    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::RegisterWaiter {
                claim_identity: claim.identity.clone(),
                waiter: holder.clone(),
                requested_scope: super::scope("OnixResearch/kiln crates/kiln-fleet"),
            },
            &ctx,
        ),
        "fleet_claim_waiter"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::RegisterWaiter {
                claim_identity: claim.identity.clone(),
                waiter: waiter.clone(),
                requested_scope: super::scope("OnixResearch/other docs"),
            },
            &ctx,
        ),
        "fleet_claim_waiter"
    );

    let Ok((reg, super::super::ClaimOutcome::WaiterRegistered(entry), effects)) =
        super::super::decide(
            &reg,
            super::super::ClaimCommand::RegisterWaiter {
                claim_identity: claim.identity.clone(),
                waiter: waiter.clone(),
                requested_scope: super::scope("OnixResearch/kiln crates/kiln-fleet"),
            },
            &ctx,
        )
    else {
        unreachable!("expected WaiterRegistered");
    };
    assert_eq!(
        entry.auto_carve_at_ms,
        super::NOW + 1_000 + super::super::AUTO_CARVE_GRACE_MS
    );
    assert_eq!(reg.waiter_count(), 1);
    assert!(matches!(
        effects.as_slice(),
        [super::super::ClaimEffect::WaiterPing { .. }]
    ));

    let (reg_before, _, eff_before) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Sweep,
        &super::context(entry.auto_carve_at_ms - 1, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(reg_before.waiter_count(), 1);
    assert!(eff_before.is_empty());

    let (reg_after, _, eff_after) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Sweep,
        &super::context(entry.auto_carve_at_ms, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(reg_after.waiter_count(), 0);
    assert!(matches!(
        eff_after.as_slice(),
        [super::super::ClaimEffect::CarveNotice { carved_units, .. }]
            if *carved_units == alloc::vec!["crates/kiln-fleet".to_string()]
    ));
    assert_eq!(
        reg_after
            .claims
            .get(&claim.identity)
            .map(|c| c.carved_units.clone()),
        Some(alloc::vec!["crates/kiln-fleet".to_string()])
    );

    let legacy_json = r#"{"claims":{},"next_fence":9}"#;
    let decoded: super::super::FleetClaimRegistry =
        serde_json::from_str(legacy_json).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded.next_fence, 9);
    assert_eq!(decoded.waiter_count(), 0);
}
