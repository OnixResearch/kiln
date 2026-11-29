//! Revocation, cancellation and wrong-VMM faults after consumption.
use super::*;

// r[verify kiln.hosted.bridge.direct.scenario.uncertain]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_during_copy_is_uncertain_on_both_ends() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut target = fixture.service(&plan, Side::Target)?;
    let mut source = fixture.service(&plan, Side::Source)?;
    let revocation = fixture.state(Side::Target).join(REVOCATION_FILE);
    let destination = tokio::spawn(target_vmm(fixture.target_vmm_listener()?, move |round| {
        if round == 0 {
            let _created = std::fs::write(&revocation, b"revoked");
        }
    }));
    let sender = tokio::spawn(source_vmm(fixture.socket(Side::Source)));
    let (source_cancel, source_watch) = never()?;
    let (target_cancel, target_watch) = never()?;
    let (source_outcome, target_outcome) = bridge(
        &mut source,
        &mut target,
        SOURCE_SECRET,
        (source_watch, target_watch),
    )
    .await?;
    drop((source_cancel, target_cancel));
    assert_eq!(
        verdict(&target_outcome),
        Some(Verdict::ReconcileRequired),
        "{target_outcome:?}"
    );
    assert_eq!(
        verdict(&source_outcome),
        Some(Verdict::ReconcileRequired),
        "{source_outcome:?}"
    );
    assert!(
        sender.await?.is_err(),
        "source VMM completed despite revocation"
    );
    destination.abort();
    Ok(())
}

// r[verify kiln.hosted.bridge.direct.scenario.uncertain]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_mid_stream_is_uncertain_and_never_replays() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut target = fixture.service(&plan, Side::Target)?;
    let mut source = fixture.service(&plan, Side::Source)?;
    let (source_cancel, source_watch) = never()?;
    let stop = source_cancel.clone();
    // The destination accepts but stalls, so cancellation lands mid-stream.
    let listener = fixture.target_vmm_listener()?;
    let destination = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        // Bytes at the destination prove both ends consumed the operation.
        let mut first = [0_u8; 1];
        socket.read_exact(&mut first).await?;
        let _sent = stop.send(true);
        std::future::pending::<()>().await;
        drop(socket);
        Ok::<(), std::io::Error>(())
    });
    let sender = tokio::spawn(source_vmm(fixture.socket(Side::Source)));
    let (target_cancel, target_watch) = never()?;
    let (source_outcome, target_outcome) = bridge(
        &mut source,
        &mut target,
        SOURCE_SECRET,
        (source_watch, target_watch),
    )
    .await?;
    drop((source_cancel, target_cancel));
    assert_eq!(
        verdict(&source_outcome),
        Some(Verdict::ReconcileRequired),
        "{source_outcome:?}"
    );
    assert_eq!(
        verdict(&target_outcome),
        Some(Verdict::ReconcileRequired),
        "{target_outcome:?}"
    );
    let receipt = source_outcome
        .map_err(|error| error.to_string())?
        .receipt
        .ok_or("no receipt")?;
    assert_eq!(receipt.terminal, "cancelled");
    assert_eq!(receipt.automatic_retry_count, 0);
    destination.abort();
    sender.abort();
    // The consumed operation cannot run again on either host.
    let mut ledger = fixture.reservation(&plan, Side::Target)?;
    assert!(matches!(ledger.consume(&plan), Err(BridgeError::Denied(_))));
    Ok(())
}

/// Delegates to the real ledger but names a VMM pid that is not the peer.
#[derive(Debug)]
struct WrongProcess(OperatorReservation);

impl MigrationReservation for WrongProcess {
    fn expected(&self) -> BridgeExpectation {
        self.0.expected()
    }
    fn check_current(&mut self) -> Result<(), BridgeError> {
        self.0.check_current()
    }
    fn consume(&mut self, plan: &MigrationBridgePlan) -> Result<(), BridgeError> {
        self.0.consume(plan)
    }
    fn local_process(&self) -> LocalProcess {
        LocalProcess {
            uid: effective_uid(),
            pid: std::process::id().wrapping_add(1),
        }
    }
    fn observe(&mut self, outcome: &BridgeOutcome) -> Result<(), BridgeError> {
        self.0.observe(outcome)
    }
}

// r[verify kiln.hosted.bridge.direct.scenario.uncertain]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_vmm_peer_credentials_never_receive_bytes() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut target = MigrationService::prepare(
        plan.clone(),
        Side::Target,
        WrongProcess(fixture.reservation(&plan, Side::Target)?),
    )?;
    let mut source = fixture.service(&plan, Side::Source)?;
    let destination = tokio::spawn(target_vmm(fixture.target_vmm_listener()?, |_| {}));
    let sender = tokio::spawn(source_vmm(fixture.socket(Side::Source)));
    let (source_cancel, source_watch) = never()?;
    let (target_cancel, target_watch) = never()?;
    let (source_outcome, target_outcome) = bridge(
        &mut source,
        &mut target,
        SOURCE_SECRET,
        (source_watch, target_watch),
    )
    .await?;
    drop((source_cancel, target_cancel));
    assert_eq!(
        verdict(&target_outcome),
        Some(Verdict::ReconcileRequired),
        "{target_outcome:?}"
    );
    // The source may lose the preface race to the target's reset; either way
    // it never reports delivery.
    assert_ne!(
        verdict(&source_outcome),
        Some(Verdict::Delivered),
        "{source_outcome:?}"
    );
    let received = destination.await?;
    assert!(
        received.is_err(),
        "unadmitted VMM peer received migration bytes"
    );
    sender.abort();
    Ok(())
}
