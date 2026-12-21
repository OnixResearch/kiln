//! Unit tests for claim holder liveness metadata, grace-window orphan detection, and reaping.

use alloc::string::ToString;

fn acquire_with_liveness(
    scope_text: &str,
    holder: &super::super::FleetAgent,
    holder_pid: Option<u32>,
    rex_block_id: Option<&str>,
) -> super::super::ClaimCommand {
    super::super::ClaimCommand::AcquireSet {
        scopes: alloc::vec![super::scope(scope_text)],
        holder: holder.clone(),
        purpose: "liveness slice".to_string(),
        lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
        attempt: None,
        force_whole: false,
        whole_reason: None,
        pinned: alloc::vec::Vec::new(),
        known_units: alloc::vec::Vec::new(),
        holder_pid,
        rex_block_id: rex_block_id.map(ToString::to_string),
    }
}

fn liveness_cmd(
    host: &str,
    live_pids: &[u32],
    live_rex_blocks: &[&str],
    grace_ms: Option<u64>,
) -> super::super::ClaimCommand {
    super::super::ClaimCommand::ReportLiveness {
        host: host.to_string(),
        live_pids: live_pids.to_vec(),
        live_rex_blocks: live_rex_blocks.iter().map(ToString::to_string).collect(),
        grace_ms,
    }
}

#[test]
fn legacy_claim_and_acquire_set_json_deserialize_without_liveness_fields() {
    let legacy_claim = serde_json::json!({
        "identity": super::content('e').as_str(),
        "scope": {
            "target": { "repository": "onixresearch/kiln" },
            "path": { "path": "crates/kiln-fleet-core" }
        },
        "holder": { "tool": "omp", "host": "aspen3", "session": "s-legacy" },
        "purpose": "legacy",
        "fence": 11,
        "granted_ms": super::NOW,
        "expires_ms": super::NOW + 60_000,
        "state": "open",
        "attempt": null,
        "claim_mirror": "pending",
        "release_mirror": "pending"
    });
    let claim: super::super::FleetClaim =
        serde_json::from_value(legacy_claim).unwrap_or_else(|_| unreachable!());
    assert_eq!(claim.holder_pid, None);
    assert_eq!(claim.rex_block_id, None);
    assert_eq!(claim.last_heartbeat_ms, None);
    assert_eq!(claim.orphaned_since_ms, None);
    assert!(!claim.is_orphaned());
    assert!(!claim.has_liveness_identity());

    let legacy_cmd = serde_json::json!({
        "acquire_set": {
            "scopes": [{
                "target": { "repository": "onixresearch/kiln" },
                "path": { "path": "crates/kiln-fleet-core" }
            }],
            "holder": { "tool": "omp", "host": "aspen3", "session": "s-legacy" },
            "purpose": "legacy",
            "lease_ms": 60_000,
            "attempt": null
        }
    });
    let cmd: super::super::ClaimCommand =
        serde_json::from_value(legacy_cmd).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        cmd,
        super::super::ClaimCommand::AcquireSet {
            holder_pid: None,
            rex_block_id: None,
            ..
        }
    ));
}

#[test]
fn orphan_grace_window_transitions_alive_missing_reappear_and_reap() {
    let holder = super::agent("omp", "aspen3", "s-live");
    let waiter = super::agent("claude", "aspen2", "s-wait");
    let t0 = super::NOW;
    let (reg, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        acquire_with_liveness(
            "OnixResearch/kiln crates/kiln-fleet-core",
            &holder,
            Some(4242),
            Some("rex-blk-42"),
        ),
        &super::context(t0, &[], &[]),
    );
    assert_eq!(claim.holder_pid, Some(4242));
    assert_eq!(claim.rex_block_id.as_deref(), Some("rex-blk-42"));
    assert_eq!(claim.last_heartbeat_ms, Some(t0));
    assert_eq!(claim.orphaned_since_ms, None);

    // Record mirror message id so reaping produces a PostRelease effect.
    let (reg, _, _) = super::super::decide(
        &reg,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: super::super::MirrorStatus::Posted {
                message_id: Some("<claim@aspen3>".to_string()),
            },
        },
        &super::context(t0 + 100, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());

    // Queue a waiter so we verify reaping cleans up waiters.
    let (reg, _, _) = super::super::decide(
        &reg,
        super::super::ClaimCommand::RegisterWaiter {
            claim_identity: claim.identity.clone(),
            waiter,
            requested_scope: super::scope("OnixResearch/kiln crates/kiln-fleet-core"),
        },
        &super::context(t0 + 200, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(reg.waiter_count(), 1);

    // 1. Alive sighting refreshes last_heartbeat_ms and keeps orphaned_since_ms None.
    let t1 = t0 + 5_000;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval1), eff1)) =
        super::super::decide(
            &reg,
            liveness_cmd("aspen3", &[4242], &[], None),
            &super::context(t1, &[], &[]),
        )
    else {
        unreachable!("expected LivenessEvaluated");
    };
    assert!(eff1.is_empty());
    assert_eq!(eval1.alive, alloc::vec![claim.identity.clone()]);
    assert!(eval1.orphaned.is_empty());
    assert!(eval1.reaped.is_empty());
    let seen = reg
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(seen.last_heartbeat_ms, Some(t1));
    assert_eq!(seen.orphaned_since_ms, None);

    // 2. First missing sighting stamps orphaned_since_ms = Some(t2) and keeps claim Open.
    let t2 = t1 + 10_000;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval2), eff2)) =
        super::super::decide(
            &reg,
            liveness_cmd("aspen3", &[9999], &["rex-blk-other"], None),
            &super::context(t2, &[], &[]),
        )
    else {
        unreachable!("expected LivenessEvaluated");
    };
    assert!(eff2.is_empty());
    assert_eq!(eval2.orphaned, alloc::vec![claim.identity.clone()]);
    assert!(eval2.reaped.is_empty());
    let marked = reg
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(marked.state, super::super::ClaimState::Open);
    assert_eq!(marked.orphaned_since_ms, Some(t2));
    assert!(marked.is_orphaned());

    // 3. Reappearing (via rex_block_id alone) clears orphaned_since_ms.
    let t3 = t2 + 30_000;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval3), _)) = super::super::decide(
        &reg,
        liveness_cmd("aspen3", &[], &["rex-blk-42"], None),
        &super::context(t3, &[], &[]),
    ) else {
        unreachable!("expected LivenessEvaluated");
    };
    assert_eq!(eval3.alive, alloc::vec![claim.identity.clone()]);
    let recovered = reg
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(recovered.orphaned_since_ms, None);
    assert_eq!(recovered.last_heartbeat_ms, Some(t3));

    // 4. Missing again stamps a fresh orphaned_since_ms = Some(t4).
    let t4 = t3 + 5_000;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval4), _)) = super::super::decide(
        &reg,
        liveness_cmd("aspen3", &[], &[], None),
        &super::context(t4, &[], &[]),
    ) else {
        unreachable!("expected LivenessEvaluated");
    };
    assert_eq!(eval4.orphaned, alloc::vec![claim.identity.clone()]);

    // 5. Still missing 1ms before grace window expires -> remains Open, keeps original orphaned_since_ms.
    let t5 = t4 + super::super::DEFAULT_ORPHAN_GRACE_MS - 1;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval5), eff5)) =
        super::super::decide(
            &reg,
            liveness_cmd("aspen3", &[], &[], None),
            &super::context(t5, &[], &[]),
        )
    else {
        unreachable!("expected LivenessEvaluated");
    };
    assert!(eff5.is_empty());
    assert_eq!(eval5.orphaned, alloc::vec![claim.identity.clone()]);
    assert!(eval5.reaped.is_empty());
    let still_open = reg
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(still_open.state, super::super::ClaimState::Open);
    assert_eq!(still_open.orphaned_since_ms, Some(t4));

    // 6. Missing at exact grace window boundary -> reaped with note "holder_orphaned".
    let t6 = t4 + super::super::DEFAULT_ORPHAN_GRACE_MS;
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval6), eff6)) =
        super::super::decide(
            &reg,
            liveness_cmd("aspen3", &[], &[], None),
            &super::context(t6, &[], &[]),
        )
    else {
        unreachable!("expected LivenessEvaluated");
    };
    assert_eq!(eval6.reaped, alloc::vec![claim.identity.clone()]);
    assert!(eval6.orphaned.is_empty());
    assert_eq!(reg.waiter_count(), 0);
    let reaped = reg
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        reaped.state,
        super::super::ClaimState::Released {
            at_ms: t6,
            note: super::super::ORPHANED_RELEASE_REASON.to_string(),
        }
    );
    assert!(matches!(
        eff6.as_slice(),
        [super::super::ClaimEffect::PostRelease { body, .. }]
            if body.contains(super::super::ORPHANED_RELEASE_REASON)
    ));
}

#[test]
fn renew_and_touch_clear_orphaned_status() {
    let holder = super::agent("omp", "aspen3", "s-renew-clear");
    let t0 = super::NOW;
    let (reg, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        acquire_with_liveness("OnixResearch/kiln crates/a", &holder, Some(777), None),
        &super::context(t0, &[], &[]),
    );
    let (reg, _, _) = super::super::decide(
        &reg,
        liveness_cmd("aspen3", &[], &[], None),
        &super::context(t0 + 1_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        reg.claims
            .get(&claim.identity)
            .is_some_and(super::super::FleetClaim::is_orphaned)
    );

    // Renew clears orphaned_since_ms.
    let Ok((reg_renewed, super::super::ClaimOutcome::Renewed(renewed), _)) = super::super::decide(
        &reg,
        super::super::ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: claim.fence,
            lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
        },
        &super::context(t0 + 2_000, &[], &[]),
    ) else {
        unreachable!("expected Renewed");
    };
    assert_eq!(renewed.orphaned_since_ms, None);
    assert_eq!(renewed.last_heartbeat_ms, Some(t0 + 2_000));

    // Mark orphaned again, then ReportTouched clears it too.
    let (reg_orphaned, _, _) = super::super::decide(
        &reg_renewed,
        liveness_cmd("aspen3", &[], &[], None),
        &super::context(t0 + 3_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    let Ok((_, super::super::ClaimOutcome::Touched(touched), _)) = super::super::decide(
        &reg_orphaned,
        super::super::ClaimCommand::ReportTouched {
            identity: claim.identity,
            fence: claim.fence,
            files: alloc::vec!["crates/a/src/lib.rs".to_string()],
            pinned: alloc::vec::Vec::new(),
        },
        &super::context(t0 + 4_000, &[], &[]),
    ) else {
        unreachable!("expected Touched");
    };
    assert_eq!(touched.orphaned_since_ms, None);
    assert_eq!(touched.last_heartbeat_ms, Some(t0 + 4_000));
}

#[test]
fn claims_without_liveness_identity_and_other_hosts_are_never_marked_orphaned() {
    let legacy_holder = super::agent("omp", "aspen3", "s-no-liveness");
    let remote_holder = super::agent("codex", "aspen1", "s-remote");
    let t0 = super::NOW;
    let (reg, legacy_claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        acquire_with_liveness("OnixResearch/kiln crates/a", &legacy_holder, None, None),
        &super::context(t0, &[], &[]),
    );
    let (reg, remote_claim, _) = super::granted(
        &reg,
        acquire_with_liveness(
            "OnixResearch/kiln crates/b",
            &remote_holder,
            Some(555),
            Some("rex-remote"),
        ),
        &super::context(t0, &[], &[]),
    );

    // Report completely empty liveness on aspen3 with grace_ms = 0:
    // neither legacy_claim (no pid/rex_block_id) nor remote_claim (different host) is touched.
    let Ok((reg, super::super::ClaimOutcome::LivenessEvaluated(eval), effects)) =
        super::super::decide(
            &reg,
            liveness_cmd("aspen3", &[], &[], Some(0)),
            &super::context(t0 + 120_000, &[], &[]),
        )
    else {
        unreachable!("expected LivenessEvaluated");
    };
    assert!(effects.is_empty());
    assert!(eval.alive.is_empty());
    assert!(eval.orphaned.is_empty());
    assert!(eval.reaped.is_empty());

    let kept_legacy = reg
        .claims
        .get(&legacy_claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(kept_legacy.state, super::super::ClaimState::Open);
    assert_eq!(kept_legacy.orphaned_since_ms, None);

    let kept_remote = reg
        .claims
        .get(&remote_claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(kept_remote.state, super::super::ClaimState::Open);
    assert_eq!(kept_remote.orphaned_since_ms, None);
}

#[test]
fn liveness_validation_rejects_zero_pid_and_invalid_block_ids() {
    let holder = super::agent("omp", "aspen3", "s-bad");
    let ctx = super::context(super::NOW, &[], &[]);
    let reg = super::super::FleetClaimRegistry::default();
    assert_eq!(
        super::refused_code(
            &reg,
            acquire_with_liveness("OnixResearch/kiln crates/a", &holder, Some(0), None),
            &ctx,
        ),
        "fleet_claim_liveness"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            acquire_with_liveness(
                "OnixResearch/kiln crates/a",
                &holder,
                None,
                Some("bad block"),
            ),
            &ctx,
        ),
        "fleet_claim_liveness"
    );
    assert_eq!(
        super::refused_code(&reg, liveness_cmd("", &[], &[], None), &ctx),
        "fleet_claim_liveness"
    );
    assert_eq!(
        super::refused_code(
            &reg,
            liveness_cmd("aspen3", &[], &["bad block"], None),
            &ctx
        ),
        "fleet_claim_liveness"
    );
}
