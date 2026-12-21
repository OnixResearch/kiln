//! Tests for `AcquireSet`, whole-repo caps/refusals, idempotent widening, and auto-carving.

use alloc::string::ToString;

fn set_cmd(
    scopes: &[&str],
    holder: &super::super::FleetAgent,
    lease_ms: u64,
) -> super::super::ClaimCommand {
    super::super::ClaimCommand::AcquireSet {
        scopes: scopes.iter().map(|text| super::scope(text)).collect(),
        holder: holder.clone(),
        purpose: "narrow slice".to_string(),
        lease_ms,
        attempt: None,
        force_whole: false,
        whole_reason: None,
        pinned: alloc::vec::Vec::new(),
        known_units: alloc::vec::Vec::new(),
        holder_pid: None,
        rex_block_id: None,
    }
}

fn whole_set_cmd(
    holder: &super::super::FleetAgent,
    force_whole: bool,
    reason: Option<&str>,
    pinned: &[&str],
    known_units: &[&str],
) -> super::super::ClaimCommand {
    super::super::ClaimCommand::AcquireSet {
        scopes: alloc::vec![super::scope("OnixResearch/kiln .")],
        holder: holder.clone(),
        purpose: "workspace fmt".to_string(),
        lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
        attempt: None,
        force_whole,
        whole_reason: reason.map(ToString::to_string),
        pinned: pinned.iter().map(ToString::to_string).collect(),
        known_units: known_units.iter().map(ToString::to_string).collect(),
        holder_pid: None,
        rex_block_id: None,
    }
}

#[test]
fn whole_repo_lease_cap_and_force_whole_policy_are_enforced() {
    let holder = super::agent("omp", "aspen3", "s-whole");
    let ctx = super::context(super::NOW, &[], &[]);
    let reg = super::super::FleetClaimRegistry::default();
    let whole = super::scope("OnixResearch/kiln .");
    let cap = super::super::MAX_WHOLE_REPO_LEASE_MS;

    assert_eq!(super::super::max_lease_for(&whole), cap);
    assert_eq!(super::super::default_lease_for(&whole), cap);
    assert_eq!(
        super::refused_code(
            &reg,
            super::super::ClaimCommand::Acquire {
                scope: whole,
                holder: holder.clone(),
                purpose: "too long".to_string(),
                lease_ms: cap + 1,
                attempt: None,
            },
            &ctx,
        ),
        "fleet_claim_lease"
    );
    assert_eq!(
        super::refused_code(&reg, whole_set_cmd(&holder, false, None, &[], &[]), &ctx),
        "fleet_claim_whole_reason"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            whole_set_cmd(&holder, false, Some("fmt"), &[], &["crates/kiln-core"]),
            &ctx,
        ),
        "fleet_claim_whole_refused"
    );

    let (reg, granted, _) = super::granted(
        &reg,
        whole_set_cmd(
            &holder,
            true,
            Some("workspace-wide fmt"),
            &["crates/kiln-core"],
            &["crates/kiln-core"],
        ),
        &ctx,
    );
    assert_eq!(granted.whole_reason.as_deref(), Some("workspace-wide fmt"));
    assert_eq!(reg.whole_open_count(super::NOW), 1);
}

#[test]
fn acquire_set_validates_bounds_and_idempotently_widens_same_session() {
    let holder = super::agent("omp", "aspen3", "s-multi");
    let other = super::agent("codex", "aspen1", "s-other");
    let ctx = super::context(super::NOW, &[], &[]);
    let lease = super::super::DEFAULT_CLAIM_LEASE_MS;
    let reg = super::super::FleetClaimRegistry::default();

    assert_eq!(
        super::refused_code(&reg, set_cmd(&[], &holder, lease), &ctx),
        "fleet_claim_scopes"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            set_cmd(
                &["OnixResearch/kiln a", "OnixResearch/other b"],
                &holder,
                lease
            ),
            &ctx,
        ),
        "fleet_claim_scopes"
    );
    let (reg, first, _) = super::granted(
        &reg,
        set_cmd(
            &["OnixResearch/kiln crates/a", "OnixResearch/kiln crates/b"],
            &holder,
            lease,
        ),
        &ctx,
    );
    assert_eq!(first.extra_scopes.len(), 1);
    assert_eq!(
        super::outcome(
            &reg,
            set_cmd(&["OnixResearch/kiln crates/b"], &holder, lease),
            &ctx
        ),
        super::super::ClaimOutcome::Existing(first.clone())
    );
    let (reg, _, _) = super::granted(
        &reg,
        set_cmd(&["OnixResearch/kiln crates/taken"], &other, lease),
        &ctx,
    );
    assert!(matches!(
        super::outcome(
            &reg,
            set_cmd(&["OnixResearch/kiln crates/taken"], &holder, lease),
            &ctx
        ),
        super::super::ClaimOutcome::Conflict(super::super::ClaimConflict::Claim { .. })
    ));
    let Ok((reg, super::super::ClaimOutcome::Widened(widened), _)) = super::super::decide(
        &reg,
        super::super::ClaimCommand::AcquireSet {
            scopes: alloc::vec![super::scope("OnixResearch/kiln crates/c")],
            holder,
            purpose: "add unit".to_string(),
            lease_ms: lease,
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: alloc::vec!["docs".to_string()],
            known_units: alloc::vec::Vec::new(),
            holder_pid: None,
            rex_block_id: None,
        },
        &ctx,
    ) else {
        unreachable!("expected Widened");
    };
    assert_eq!(widened.identity, first.identity);
    assert!(widened.fence > first.fence);
    assert_eq!(widened.all_scopes().count(), 3);
    assert_eq!(widened.pinned, alloc::vec!["docs".to_string()]);
    assert_eq!(reg.live(super::NOW).count(), 2);
}

#[test]
fn immediate_auto_carve_grants_untouched_units_and_protects_touched_or_pinned() {
    let holder_a = super::agent("omp", "aspen3", "s-a");
    let holder_b = super::agent("claude", "aspen2", "s-b");
    let holder_c = super::agent("codex", "aspen1", "s-c");
    let ctx = super::context(super::NOW, &[], &[]);
    let lease = super::super::DEFAULT_CLAIM_LEASE_MS;

    let (reg, whole, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        whole_set_cmd(&holder_a, true, Some("rename"), &["crates/kiln-core"], &[]),
        &ctx,
    );
    let (reg, _, _) = super::super::decide(
        &reg,
        super::super::ClaimCommand::ReportTouched {
            identity: whole.identity.clone(),
            fence: whole.fence,
            files: alloc::vec!["crates/kiln-impl-core/src/lib.rs".to_string()],
            pinned: alloc::vec::Vec::new(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());

    // Before CARVE_GRACE_MS elapses, carving untouched units MUST be refused with Conflict.
    let before_grace = super::context(super::NOW + super::super::CARVE_GRACE_MS - 1, &[], &[]);
    assert!(matches!(
        super::outcome(
            &reg,
            set_cmd(&["OnixResearch/kiln crates/kiln-fleet"], &holder_b, lease),
            &before_grace,
        ),
        super::super::ClaimOutcome::Conflict(super::super::ClaimConflict::Claim { .. })
    ));

    // At/after CARVE_GRACE_MS, untouched unit is carved and whole claim's fence is bumped.
    let after_grace = super::context(super::NOW + super::super::CARVE_GRACE_MS, &[], &[]);
    let (reg, carved_b, effects) = super::granted(
        &reg,
        set_cmd(&["OnixResearch/kiln crates/kiln-fleet"], &holder_b, lease),
        &after_grace,
    );
    assert_eq!(
        carved_b.scope,
        super::scope("OnixResearch/kiln crates/kiln-fleet")
    );
    assert!(effects.iter().any(|effect| matches!(
        effect,
        super::super::ClaimEffect::CarveNotice { claim_identity, carved_units, .. }
            if *claim_identity == whole.identity
                && *carved_units == alloc::vec!["crates/kiln-fleet".to_string()]
    )));
    for blocked in [
        &["OnixResearch/kiln crates/kiln-core"][..],
        &["OnixResearch/kiln crates/kiln-impl-core"][..],
        &[
            "OnixResearch/kiln docs",
            "OnixResearch/kiln crates/kiln-core",
        ][..],
    ] {
        assert!(matches!(
            super::outcome(&reg, set_cmd(blocked, &holder_c, lease), &after_grace),
            super::super::ClaimOutcome::Conflict(super::super::ClaimConflict::Claim { .. })
        ));
    }
    let updated_whole = reg
        .claims
        .get(&whole.identity)
        .unwrap_or_else(|| unreachable!("whole claim missing"));
    assert_eq!(
        updated_whole.carved_units,
        alloc::vec!["crates/kiln-fleet".to_string()]
    );
    assert!(updated_whole.fence > whole.fence);
}
