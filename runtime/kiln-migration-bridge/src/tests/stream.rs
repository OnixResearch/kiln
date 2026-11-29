//! Delivered and crossed-plan streams.
use super::*;

// r[verify kiln.hosted.bridge.direct] r[verify kiln.hosted.bridge.direct.scenario.delivered]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bridge_carries_exact_bidirectional_bytes_and_records_both_outcomes() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(DEADLINE_MS)?;
    let mut target = fixture.service(&plan, Side::Target)?;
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
    let responses = sender.await??;
    let received = destination.await??;
    assert_eq!(received, u64::from(ROUNDS) * MESSAGE_BYTES as u64);
    assert_eq!(responses, RESPONSE.repeat(usize::from(ROUNDS)));
    for (outcome, side) in [
        (&source_outcome, Side::Source),
        (&target_outcome, Side::Target),
    ] {
        let outcome = outcome.as_ref().map_err(|error| error.to_string())?;
        assert_eq!(outcome.verdict, Verdict::Delivered, "{side:?} {outcome:?}");
        assert!(!outcome.placement_committed);
        assert_eq!(outcome.plan_identity, source.identity());
        let receipt = outcome
            .receipt
            .as_ref()
            .ok_or("delivered without evidence")?;
        assert_eq!(receipt.path, "direct-loopback");
        assert_eq!(receipt.automatic_retry_count, 0);
        assert!(receipt.cleanup_observed);
        assert_eq!(marker_count(&fixture.state(side), "consumed-")?, 1);
        assert_eq!(marker_count(&fixture.state(side), "outcome-")?, 1);
    }
    let source_receipt = source_outcome
        .map_err(|error| error.to_string())?
        .receipt
        .ok_or("no receipt")?;
    assert_eq!(source_receipt.sent_bytes, received);
    assert_eq!(
        source_receipt.received_bytes,
        (RESPONSE.len() * usize::from(ROUNDS)) as u64
    );
    Ok(())
}

// r[verify kiln.hosted.bridge.direct.scenario.refused]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crossed_plan_is_refused_before_consumption_or_socket_use() -> TestResult {
    let fixture = Fixture::new()?;
    let plan = fixture.plan(SHORT_DEADLINE_MS)?;
    let mut crossed = plan.clone();
    crossed.source_endpoint.id = iroh::SecretKey::from_bytes(&OTHER_SECRET)
        .public()
        .as_bytes()
        .to_owned();
    let mut target = fixture.service(&plan, Side::Target)?;
    let mut source = fixture.service(&crossed, Side::Source)?;
    let destination = tokio::spawn(target_vmm(fixture.target_vmm_listener()?, |_| {}));
    let (source_cancel, source_watch) = never()?;
    let (target_cancel, target_watch) = never()?;
    let target_stop = target_cancel.clone();
    let source_side = bridge(
        &mut source,
        &mut target,
        OTHER_SECRET,
        (source_watch, target_watch),
    );
    let stopper = async {
        tokio::time::sleep(std::time::Duration::from_millis(SHORT_DEADLINE_MS / 2)).await;
        let _sent = target_stop.send(true);
    };
    let (result, ()) = tokio::join!(source_side, stopper);
    let (source_outcome, target_outcome) = result?;
    drop((source_cancel, target_cancel));
    for outcome in [&source_outcome, &target_outcome] {
        // Refused with evidence, or denied before the transport ran.
        assert_ne!(verdict(outcome), Some(Verdict::Delivered), "{outcome:?}");
        assert_ne!(
            verdict(outcome),
            Some(Verdict::ReconcileRequired),
            "{outcome:?}"
        );
    }
    for side in [Side::Source, Side::Target] {
        assert_eq!(marker_count(&fixture.state(side), "consumed-")?, 0);
    }
    assert!(
        !destination.is_finished(),
        "destination VMM socket was opened"
    );
    destination.abort();
    Ok(())
}
