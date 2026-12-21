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
            holder_pid: None,
            rex_block_id: None,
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

#[test]
fn chaos_regressions_widen_waiters_carve_protection_and_narrow_exclusion() {
    let holder = super::agent("omp", "aspen3", "s-holder");
    let other = super::agent("claude", "britton-desktop", "s-other");
    let ctx = super::context(super::NOW, &[], &[]);

    // 1. Widen preserves non-subsumed extra_scopes on multi-scope claims.
    let (reg, multi, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![
                super::scope("OnixResearch/kiln crates/a/sub"),
                super::scope("OnixResearch/kiln crates/b"),
            ],
            holder: holder.clone(),
            purpose: "multi-unit".to_string(),
            lease_ms: super::super::MIN_CLAIM_LEASE_MS * 10,
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: alloc::vec::Vec::new(),
            known_units: alloc::vec::Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        &ctx,
    );
    let Ok((reg_w, super::super::ClaimOutcome::Widened(widened), _)) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Widen {
            identity: multi.identity.clone(),
            fence: multi.fence,
            new_scope: super::scope("OnixResearch/kiln crates/a"),
            lease_ms: super::super::MIN_CLAIM_LEASE_MS * 10,
        },
        &ctx,
    ) else {
        unreachable!("expected Widened");
    };
    assert!(widened.covers_scope(&super::scope("OnixResearch/kiln crates/a/sub")));
    assert!(widened.covers_scope(&super::scope("OnixResearch/kiln crates/b")));

    // 2. Widen/Narrow migrates overlapping waiters and never leaves orphaned waiters on retired IDs.
    let (reg_wait, _, _) = super::super::decide(
        &reg_w,
        super::super::ClaimCommand::RegisterWaiter {
            claim_identity: widened.identity.clone(),
            waiter: other.clone(),
            requested_scope: super::scope("OnixResearch/kiln crates/a/sub"),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let Ok((reg_n, super::super::ClaimOutcome::Narrowed(narrowed), _)) = super::super::decide(
        &reg_wait,
        super::super::ClaimCommand::Narrow {
            identity: widened.identity.clone(),
            fence: widened.fence,
            new_scope: super::scope("OnixResearch/kiln crates/a/sub"),
        },
        &ctx,
    ) else {
        unreachable!("expected Narrowed");
    };
    assert!(
        reg_n
            .waiters
            .iter()
            .all(|w| w.claim_identity == narrowed.identity)
    );
    assert_eq!(reg_n.waiters.len(), 1);

    // 3. Promoting a repeatedly renewed narrow claim to whole-repo clamps renew_count to MAX_WHOLE_REPO_RENEWALS.
    let (reg_narrow, mut narrow_claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln crates/a", &holder),
        &ctx,
    );
    let mut reg_nr = reg_narrow;
    for step in 1..=3u64 {
        let Ok((next, super::super::ClaimOutcome::Renewed(renewed), _)) = super::super::decide(
            &reg_nr,
            super::super::ClaimCommand::Renew {
                identity: narrow_claim.identity.clone(),
                fence: narrow_claim.fence,
                lease_ms: super::super::MIN_CLAIM_LEASE_MS * 10,
            },
            &super::context(super::NOW + step * 1_000, &[], &[]),
        ) else {
            unreachable!("narrow renew should succeed");
        };
        reg_nr = next;
        narrow_claim = renewed;
    }
    assert_eq!(narrow_claim.renew_count, 3);
    // Unforced ClaimCommand::Widen targeting `.` must fail closed.
    assert_eq!(
        super::refused_code(
            &reg_nr,
            super::super::ClaimCommand::Widen {
                identity: narrow_claim.identity.clone(),
                fence: narrow_claim.fence,
                new_scope: super::scope("OnixResearch/kiln ."),
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            },
            &super::context(super::NOW + 4_000, &[], &[]),
        ),
        "fleet_claim_whole_refused"
    );
    let Ok((_, super::super::ClaimOutcome::Widened(promoted_whole), _)) = super::super::decide(
        &reg_nr,
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![super::scope("OnixResearch/kiln .")],
            holder: holder.clone(),
            purpose: "promote to whole".to_string(),
            lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
            attempt: None,
            force_whole: true,
            whole_reason: Some("workspace refactor".to_string()),
            pinned: alloc::vec::Vec::new(),
            known_units: alloc::vec::Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        &super::context(super::NOW + 4_000, &[], &[]),
    ) else {
        unreachable!("explicit force_whole promotion should succeed");
    };
    assert!(promoted_whole.renew_count <= super::super::MAX_WHOLE_REPO_RENEWALS);
    assert!(promoted_whole.fence > narrow_claim.fence);

    // 4. Sweep NEVER auto-carves an actively touched unit out from under the holder.
    let (reg_whole, whole) = grant_whole(&holder, alloc::vec::Vec::new());
    let (reg_whole, _, _) = super::super::decide(
        &reg_whole,
        super::super::ClaimCommand::ReportTouched {
            identity: whole.identity.clone(),
            fence: whole.fence,
            files: alloc::vec!["crates/a/lib.rs".to_string()],
            pinned: alloc::vec::Vec::new(),
        },
        &super::context(super::NOW + 500, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    let Ok((reg_whole, super::super::ClaimOutcome::WaiterRegistered(waiter_entry), _)) =
        super::super::decide(
            &reg_whole,
            super::super::ClaimCommand::RegisterWaiter {
                claim_identity: whole.identity.clone(),
                waiter: other.clone(),
                requested_scope: super::scope("OnixResearch/kiln crates/a"),
            },
            &super::context(super::NOW + 1_000, &[], &[]),
        )
    else {
        unreachable!("expected WaiterRegistered");
    };
    let (reg_swept, _, eff_swept) = super::super::decide(
        &reg_whole,
        super::super::ClaimCommand::Sweep,
        &super::context(waiter_entry.auto_carve_at_ms, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(eff_swept.is_empty());
    assert!(
        reg_swept
            .claims
            .get(&whole.identity)
            .is_some_and(|c| c.carved_units.is_empty())
    );

    // 5. After another agent carves crates/b, holder cannot ReportTouched or Narrow into crates/b.
    let (reg_carved, _, _) = super::granted(
        &reg_swept,
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![super::scope("OnixResearch/kiln crates/b")],
            holder: other,
            purpose: "carve b".to_string(),
            lease_ms: super::super::MIN_CLAIM_LEASE_MS * 10,
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: alloc::vec::Vec::new(),
            known_units: alloc::vec::Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        &super::context(waiter_entry.auto_carve_at_ms + 1_000, &[], &[]),
    );
    let carved_whole_fence = reg_carved
        .claims
        .get(&whole.identity)
        .map_or(0, |c| c.fence);
    assert!(carved_whole_fence > whole.fence);
    assert_eq!(
        super::refused_code(
            &reg_carved,
            super::super::ClaimCommand::ReportTouched {
                identity: whole.identity.clone(),
                fence: whole.fence,
                files: alloc::vec!["crates/b/mod.rs".to_string()],
                pinned: alloc::vec::Vec::new(),
            },
            &super::context(waiter_entry.auto_carve_at_ms + 2_000, &[], &[]),
        ),
        "fleet_claim_stale"
    );
    assert_eq!(
        super::refused_code(
            &reg_carved,
            super::super::ClaimCommand::ReportTouched {
                identity: whole.identity.clone(),
                fence: carved_whole_fence,
                files: alloc::vec!["crates/b/mod.rs".to_string()],
                pinned: alloc::vec::Vec::new(),
            },
            &super::context(waiter_entry.auto_carve_at_ms + 2_000, &[], &[]),
        ),
        "fleet_claim_carved"
    );
    assert_eq!(
        super::refused_code(
            &reg_carved,
            super::super::ClaimCommand::Narrow {
                identity: whole.identity,
                fence: carved_whole_fence,
                new_scope: super::scope("OnixResearch/kiln crates/b"),
            },
            &super::context(waiter_entry.auto_carve_at_ms + 2_000, &[], &[]),
        ),
        "fleet_claim_narrow"
    );
}
