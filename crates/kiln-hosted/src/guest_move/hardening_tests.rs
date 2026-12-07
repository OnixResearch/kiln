//! Negative and fault-injection coverage for guest mobility: epoch-scoped
//! reconnect, monotonic fencing across pause -> stream -> resume, and clean
//! mid-flight rollback to the source host without split-brain ownership.

use super::tests::{MockPorts, RevokeBehavior, durable_db, request, source};
use super::*;

const VOTERS: [&str; 3] = ["britton-desktop", "aspen3", "aspen1"];

fn run(
    db: &mut Connection,
    ports: &mut MockPorts,
    src: &GuestMoveSource,
    req: &GuestMoveRequest,
    now_ms: u64,
) -> Result<GuestMoveState, String> {
    let mut aspen = ports.clone();
    let mut lattice = ports.clone();
    execute_move(db, &mut aspen, &mut lattice, ports, src, req, now_ms)
}

fn calls(ports: &MockPorts) -> Vec<String> {
    ports.calls.borrow().clone()
}

fn durable_outcome(db: &Connection, plan: &ContentId) -> Result<String, String> {
    db.query_row(
        "SELECT outcome FROM hosted_guest_move WHERE plan=?1",
        [plan.as_str()],
        |row| row.get(0),
    )
    .map_err(|e| e.to_string())
}

fn molten() -> Result<MoltenAspenPlacementFence, String> {
    MoltenAspenPlacementFence::new(
        VOTERS.iter().map(|v| (*v).to_owned()).collect(),
        "britton-desktop",
        vec![],
    )
}

fn molten_move() -> (GuestMoveSource, GuestMoveRequest) {
    let mut src = source();
    src.source_host = "britton-desktop".to_owned();
    let mut req = request(&src);
    req.destination = "aspen3".to_owned();
    (src, req)
}

fn step_diagnostic(state: &GuestMoveState, kind: GuestMoveStepKind) -> String {
    state
        .step(kind)
        .and_then(|step| step.diagnostic.clone())
        .unwrap_or_default()
}

fn assert_source_still_owns(state: &GuestMoveState) {
    assert!(!state.source_retired());
    assert!(state.aspen_grant.is_none(), "grant must be revoked");
    assert!(state.source_fence.is_none(), "source fence must be cleared");
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn stale_or_future_reconnect_epoch_is_rejected_and_rolled_back() -> Result<(), String> {
    // source() is at placement epoch 1, so the only admissible epoch is 2.
    for epoch in [0, 1, 3, u64::MAX] {
        let (_dir, mut db) = durable_db()?;
        let mut ports = MockPorts {
            reconnect_epoch: Some(epoch),
            ..Default::default()
        };
        let src = source();
        let req = request(&src);
        let state = run(&mut db, &mut ports, &src, &req, 100)?;

        assert_eq!(state.outcome, GuestMoveOutcome::Aborted, "epoch={epoch}");
        assert_eq!(
            state.step(GuestMoveStepKind::Reconnect).map(|s| s.status),
            Some(GuestMoveStepStatus::Failed),
            "epoch={epoch}"
        );
        assert!(
            step_diagnostic(&state, GuestMoveStepKind::Reconnect)
                .starts_with("guest_move_stale_epoch:"),
            "epoch={epoch}"
        );
        assert!(
            state.reconnect.is_none(),
            "stale session must not be recorded"
        );
        assert_source_still_owns(&state);
        let seen = calls(&ports);
        assert!(seen.iter().any(|c| c == "aspen_revoke"), "epoch={epoch}");
        assert!(
            !seen
                .iter()
                .any(|c| c == "aspen_fence" || c == "retire_source"),
            "stale epoch must never fence or retire the source: {seen:?}"
        );
        assert_eq!(durable_outcome(&db, &state.plan.identity)?, "aborted");
    }
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn reconnect_failure_rolls_back_then_a_higher_fence_move_succeeds() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts {
        fail_reconnect: true,
        ..Default::default()
    };
    let src = source();
    let req = request(&src);
    let state = run(&mut db, &mut ports, &src, &req, 100)?;
    assert_eq!(state.outcome, GuestMoveOutcome::Aborted);
    assert_source_still_owns(&state);
    assert_eq!(
        calls(&ports),
        vec![
            "pause",
            "checkpoint",
            "transfer",
            "aspen_grant",
            "restore",
            "reconnect",
            "aspen_revoke"
        ]
    );

    // The rolled-back move no longer blocks the source; a fresh, higher-fence
    // request completes.
    let mut retry_src = source();
    retry_src.fence = 6;
    let retry_req = request(&retry_src);
    let mut healthy = MockPorts::default();
    let retried = run(&mut db, &mut healthy, &retry_src, &retry_req, 200)?;
    assert_eq!(retried.outcome, GuestMoveOutcome::Completed);
    assert!(retried.source_retired());
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn restore_failure_revokes_the_destination_grant_and_never_retires_source() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts {
        fail_restore: true,
        ..Default::default()
    };
    let src = source();
    let req = request(&src);
    let state = run(&mut db, &mut ports, &src, &req, 100)?;
    assert_eq!(state.outcome, GuestMoveOutcome::RestoreFailedPaused);
    assert_source_still_owns(&state);
    let seen = calls(&ports);
    assert_eq!(seen.last().map(String::as_str), Some("aspen_revoke"));
    assert!(
        !seen
            .iter()
            .any(|c| c == "reconnect" || c == "retire_source")
    );
    assert_eq!(
        durable_outcome(&db, &state.plan.identity)?,
        "restore_failed_paused"
    );
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn unconfirmed_rollback_stays_uncertain_until_aspen_reports_source_ownership() -> Result<(), String>
{
    for behavior in [RevokeBehavior::LostReply, RevokeBehavior::Fail] {
        let (_dir, mut db) = durable_db()?;
        let mut ports = MockPorts {
            fail_reconnect: true,
            revoke: behavior,
            ..Default::default()
        };
        let src = source();
        let req = request(&src);
        let state = run(&mut db, &mut ports, &src, &req, 100)?;
        assert_eq!(state.outcome, GuestMoveOutcome::Uncertain, "{behavior:?}");
        assert!(state.aspen_grant.is_some(), "{behavior:?}");
        assert!(!state.source_retired(), "{behavior:?}");
        assert!(
            step_diagnostic(&state, GuestMoveStepKind::Reconnect)
                .contains("guest_move_rollback_unconfirmed:"),
            "{behavior:?}"
        );

        // A duplicate move is refused while ownership is unresolved.
        let duplicate = run(&mut db, &mut ports, &src, &req, 101);
        assert!(
            duplicate
                .err()
                .is_some_and(|e| e.starts_with("guest_move_duplicate_source:")),
            "{behavior:?}"
        );

        // Aspen still names the destination: reconcile must not resolve it.
        let before = calls(&ports).len();
        let still = reconcile_move(&mut db, &ports, &ports, &ports, &state.plan.identity, 102)?;
        assert_eq!(still.outcome, GuestMoveOutcome::Uncertain, "{behavior:?}");
        assert_eq!(calls(&ports).len(), before, "reconcile repeats no effect");

        // Once Aspen natively reports source ownership the failure is final.
        let native = MockPorts {
            native_source_owned: true,
            ..ports.clone()
        };
        let resolved = reconcile_move(
            &mut db,
            &native,
            &native,
            &native,
            &state.plan.identity,
            103,
        )?;
        assert_eq!(resolved.outcome, GuestMoveOutcome::Aborted, "{behavior:?}");
        assert_source_still_owns(&resolved);
        assert_eq!(durable_outcome(&db, &state.plan.identity)?, "aborted");
    }
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn replaying_a_journaled_plan_is_refused_and_never_rewinds_the_journal() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts::default();
    let src = source();
    let req = request(&src);
    let done = run(&mut db, &mut ports, &src, &req, 100)?;
    assert_eq!(done.outcome, GuestMoveOutcome::Completed);
    let effects = calls(&ports).len();

    let replay = run(&mut db, &mut ports, &src, &req, 200);
    assert!(
        replay
            .err()
            .is_some_and(|e| e.starts_with("guest_move_replay:")),
        "completed plan must not re-execute"
    );
    assert_eq!(calls(&ports).len(), effects, "replay must cause no effect");
    assert_eq!(durable_outcome(&db, &done.plan.identity)?, "completed");
    let reloaded = load_move(&db, &done.plan.identity)?.ok_or("journal row must survive")?;
    assert!(reloaded.source_retired());
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn reconcile_refuses_a_stale_native_reconnect_epoch() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts {
        lost_on_step: Some(GuestMoveStepKind::Reconnect),
        ..Default::default()
    };
    let src = source();
    let req = request(&src);
    let lost = run(&mut db, &mut ports, &src, &req, 100)?;
    assert_eq!(lost.outcome, GuestMoveOutcome::Uncertain);

    let stale = MockPorts {
        native_reconnect_epoch: Some(1),
        ..ports.clone()
    };
    let refused = reconcile_move(&mut db, &ports, &stale, &ports, &lost.plan.identity, 101)?;
    assert_eq!(refused.outcome, GuestMoveOutcome::Uncertain);
    assert_eq!(
        refused.step(GuestMoveStepKind::Reconnect).map(|s| s.status),
        Some(GuestMoveStepStatus::Uncertain)
    );
    assert!(
        step_diagnostic(&refused, GuestMoveStepKind::Reconnect)
            .starts_with("guest_move_stale_epoch:")
    );
    assert!(refused.reconnect.is_none());
    assert!(!refused.source_retired());

    let resolved = reconcile_move(&mut db, &ports, &ports, &ports, &lost.plan.identity, 102)?;
    assert_eq!(
        resolved
            .step(GuestMoveStepKind::Reconnect)
            .map(|s| s.status),
        Some(GuestMoveStepStatus::Observed)
    );
    Ok(())
}

// r[verify kiln.aspen_molten.consensus_coordination.scenario]
#[test]
fn molten_mid_flight_failure_returns_single_ownership_to_source_at_a_higher_token()
-> Result<(), String> {
    let cases = [
        (true, false, None, GuestMoveOutcome::RestoreFailedPaused),
        (false, true, None, GuestMoveOutcome::Aborted),
        (false, false, Some(9), GuestMoveOutcome::Aborted),
    ];
    for (fail_restore, fail_reconnect, reconnect_epoch, expected) in cases {
        let (_dir, mut db) = durable_db()?;
        let mut aspen = molten()?;
        let mut runtime = MockPorts {
            fail_restore,
            fail_reconnect,
            reconnect_epoch,
            ..Default::default()
        };
        let mut lattice = runtime.clone();
        let (src, req) = molten_move();
        let state = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut runtime,
            &src,
            &req,
            100,
        )?;
        assert_eq!(state.outcome, expected);
        assert_source_still_owns(&state);

        let lock = aspen
            .active_lock(&src.attempt, &src.session)
            .ok_or("placement lock must exist")?;
        assert_eq!(lock.owner, "britton-desktop", "exactly one owner: source");
        assert!(
            lock.token > req.fence,
            "rollback token {} must exceed destination token {}",
            lock.token,
            req.fence
        );
        assert_eq!(
            aspen.read_native_placement(&state.plan)?,
            NativePlacementObservation::SourceOwned
        );
        assert!(!calls(&runtime).iter().any(|c| c == "retire_source"));
    }
    Ok(())
}

// r[verify kiln.aspen_molten.consensus_coordination.scenario]
#[test]
fn molten_revoke_fences_the_stale_destination_grant_and_is_idempotent() -> Result<(), String> {
    let mut aspen = molten()?;
    let (src, req) = molten_move();
    let admission = aspen.admit_destination(&req.destination, &src.profile)?;
    let plan = plan_guest_move(&src, &req, &admission, &[])
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let StepReply::Confirmed(grant) = aspen.grant_destination_placement(&plan)? else {
        return Err("grant must be confirmed".into());
    };
    let destination_token = aspen
        .active_lock(&src.attempt, &src.session)
        .ok_or("destination lock")?
        .token;

    let StepReply::Confirmed(_) = aspen.revoke_destination_placement(&plan, &grant)? else {
        return Err("revoke must be confirmed".into());
    };
    let lock = aspen
        .active_lock(&src.attempt, &src.session)
        .ok_or("source lock")?;
    assert_eq!(lock.owner, "britton-desktop");
    assert!(lock.token > destination_token);
    let source_token = lock.token;

    // The destination's old grant is stale and can no longer fence the source.
    match aspen.fence_source_resources(&plan, &grant)? {
        StepReply::Failed { cause } => assert!(cause.starts_with("guest_move_stale_fence:")),
        other => return Err(format!("stale grant must not fence source: {other:?}")),
    }
    // A retried revoke after a lost reply is idempotent and keeps one owner.
    let StepReply::Confirmed(_) = aspen.revoke_destination_placement(&plan, &grant)? else {
        return Err("retried revoke must be confirmed".into());
    };
    let after = aspen
        .active_lock(&src.attempt, &src.session)
        .ok_or("source lock")?;
    assert_eq!(after.owner, "britton-desktop");
    assert_eq!(after.token, source_token, "idempotent retry mints no token");
    Ok(())
}

// r[verify kiln.aspen_molten.consensus_coordination.scenario]
#[test]
fn molten_revoke_without_quorum_fails_closed_and_keeps_one_owner() -> Result<(), String> {
    let mut aspen = molten()?;
    let (src, req) = molten_move();
    let admission = aspen.admit_destination(&req.destination, &src.profile)?;
    let plan = plan_guest_move(&src, &req, &admission, &[])
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let StepReply::Confirmed(grant) = aspen.grant_destination_placement(&plan)? else {
        return Err("grant must be confirmed".into());
    };

    aspen.set_node_partitioned("aspen3", true);
    aspen.set_node_partitioned("aspen1", true);
    match aspen.revoke_destination_placement(&plan, &grant)? {
        StepReply::Failed { cause } => {
            assert!(cause.starts_with("guest_move_quorum_unavailable:"));
        }
        other => return Err(format!("quorum loss must fail the revoke: {other:?}")),
    }
    assert_eq!(
        aspen
            .active_lock(&src.attempt, &src.session)
            .ok_or("lock")?
            .owner,
        "aspen3",
        "unconfirmed revoke must not move ownership"
    );
    assert!(aspen.read_native_placement(&plan).is_err());

    aspen.set_node_partitioned("aspen3", false);
    aspen.set_node_partitioned("aspen1", false);
    let StepReply::Confirmed(_) = aspen.revoke_destination_placement(&plan, &grant)? else {
        return Err("healed quorum must confirm the revoke".into());
    };
    assert_eq!(
        aspen
            .active_lock(&src.attempt, &src.session)
            .ok_or("lock")?
            .owner,
        "britton-desktop"
    );
    Ok(())
}

// r[verify kiln.aspen_molten.consensus_coordination.scenario]
#[test]
fn fencing_tokens_advance_across_successive_moves_and_stale_replays_fail_closed()
-> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut aspen = molten()?;
    let mut runtime = MockPorts::default();
    let mut lattice = runtime.clone();

    // Move 1: britton-desktop -> aspen3 at fence 5.
    let (src1, req1) = molten_move();
    let first = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &src1,
        &req1,
        100,
    )?;
    assert_eq!(first.outcome, GuestMoveOutcome::Completed);
    let token1 = aspen
        .active_lock(&src1.attempt, &src1.session)
        .ok_or("lock after move 1")?
        .token;

    // Move 2: aspen3 -> aspen1 carrying the token it holds as its fence.
    let mut src2 = source();
    src2.source_host = "aspen3".to_owned();
    src2.fence = token1;
    src2.placement_version = 2;
    let mut req2 = request(&src2);
    req2.destination = "aspen1".to_owned();
    let second = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &src2,
        &req2,
        200,
    )?;
    assert_eq!(second.outcome, GuestMoveOutcome::Completed);
    let lock2 = aspen
        .active_lock(&src1.attempt, &src1.session)
        .ok_or("lock after move 2")?;
    assert_eq!(lock2.owner, "aspen1");
    assert!(
        lock2.token > token1,
        "token must strictly advance across moves"
    );
    let lock2_token = lock2.token;

    // A stale replay of move 1 is refused by the journal before any effect...
    let effects = calls(&runtime).len();
    let replay = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &src1,
        &req1,
        300,
    );
    assert!(
        replay
            .err()
            .is_some_and(|e| e.starts_with("guest_move_replay:"))
    );
    assert_eq!(calls(&runtime).len(), effects);

    // ...and independently by Aspen if the journal were bypassed.
    let admission = aspen.admit_destination(&req1.destination, &src1.profile)?;
    let stale_plan = plan_guest_move(&src1, &req1, &admission, &[])
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    match aspen.grant_destination_placement(&stale_plan)? {
        StepReply::Failed { cause } => assert!(
            cause.starts_with("guest_move_stale_fence:"),
            "unexpected cause: {cause}"
        ),
        other => return Err(format!("stale replay must not be granted: {other:?}")),
    }

    // A move whose claimed source is not the current lock owner is refused
    // before the destination is restored.
    let mut forged = source();
    forged.source_host = "britton-desktop".to_owned();
    forged.fence = lock2_token;
    forged.placement_version = 3;
    let mut forged_req = request(&forged);
    forged_req.destination = "aspen3".to_owned();
    let refused = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &forged,
        &forged_req,
        400,
    )?;
    assert_eq!(refused.outcome, GuestMoveOutcome::Aborted);
    assert!(!refused.source_retired());
    assert!(
        step_diagnostic(&refused, GuestMoveStepKind::Restore).contains("not by source"),
        "diagnostic: {}",
        step_diagnostic(&refused, GuestMoveStepKind::Restore)
    );
    assert_eq!(
        aspen
            .active_lock(&src1.attempt, &src1.session)
            .ok_or("lock after refusal")?
            .owner,
        "aspen1",
        "refused forged move leaves a single owner"
    );
    Ok(())
}
