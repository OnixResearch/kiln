fn bound_execution_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
) -> super::super::ImplementationDispatchPlan {
    let mut bound = super::plan(work, attempt);
    let policy = super::content('1');
    let reference = |id: &str| crate::inventory::FactRef {
        source: "provider-v1".into(),
        id: id.into(),
    };
    let needs = crate::inventory::WorkNeeds {
        work_version: attempt.work_identity.as_str().into(),
        task_family: "feature".into(),
        output_contract: "candidate-v1".into(),
        definition: reference("definition"),
        profile_revision: "worker-v1".into(),
        policy_ref: policy.as_str().into(),
        harness: "omp-jsonl".into(),
        tools: alloc::vec!["edit".into()],
        sandbox: "bubblewrap".into(),
        execution_backend: "cpu-linux".into(),
        model_backend: "remote-api".into(),
        context_tokens: 1024,
        execution_resources: alloc::vec![crate::inventory::ResourceRequirement {
            unit: "cpu".into(),
            amount: 1,
        }],
        modalities: alloc::vec!["text".into()],
        model_artifact: Some("model-v1".into()),
        qualification_subject: "subject".into(),
        qualification_corpus: "corpus".into(),
        qualification_protocol: "v1".into(),
    };
    bound.execution = Some(super::super::DispatchExecutionBindings {
        native_request_profile: None,
        requirements: crate::inventory::WorkNeedsAttachment::new(
            attempt.work_identity.clone(),
            work.revision,
            policy,
            needs,
        )
        .unwrap_or_else(|_| unreachable!()),
        attempt: crate::inventory::AttemptBinding {
            work_version: attempt.work_identity.as_str().into(),
            attempt: attempt.identity.as_str().into(),
            fence: attempt.fence,
            worker: reference("worker"),
            execution_grant: reference("cpu-grant"),
            model_services: alloc::vec![reference("shared-model")],
            request_admissions: alloc::vec![reference("request-grant")],
        },
    });
    bound.workspace.network = true;
    bound
}

fn assert_crossed_and_mutated_plans_refused(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    ledger: &mut crate::AttemptLedger,
    bound: &super::super::ImplementationDispatchPlan,
    digest: &crate::types::ContentId,
) {
    let mut crossed = bound.clone();
    crossed
        .execution
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .attempt
        .fence += 1;
    assert!(super::super::admit_dispatch_plan(work, attempt, &crossed).is_err());
    let mut missing = bound.clone();
    missing
        .execution
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .attempt
        .request_admissions
        .clear();
    assert!(super::super::admit_dispatch_plan(work, attempt, &missing).is_err());
    let mut changed = bound.clone();
    changed.workspace.identity = super::content('e');
    assert_ne!(
        super::super::admit_dispatch_plan(work, attempt, &changed)
            .unwrap_or_else(|_| unreachable!()),
        *digest
    );
    let mut no_network = bound.clone();
    no_network.workspace.network = false;
    assert_ne!(
        super::super::admit_dispatch_plan(work, attempt, &no_network)
            .unwrap_or_else(|_| unreachable!()),
        *digest
    );
    assert!(
        ledger
            .reserve_dispatch_plan(work, &attempt.identity, attempt.fence, 2, &changed)
            .is_err()
    );
    assert_eq!(ledger.dispatch_plan(&attempt.identity), Some(bound));
}

fn assert_request_binding_and_transport(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    ledger: &mut crate::AttemptLedger,
    bound: &super::super::ImplementationDispatchPlan,
    digest: &crate::types::ContentId,
) {
    let request_a = super::content('a');
    let sealed = ledger
        .bind_dispatch_request(work, &attempt.identity, attempt.fence, 2, &request_a)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(sealed.plan, *digest);
    assert!(
        sealed
            .validate_for(&attempt.identity, attempt.fence, digest, &request_a)
            .is_ok()
    );
    assert!(
        sealed
            .validate_for(
                &attempt.identity,
                attempt.fence,
                digest,
                &super::content('b')
            )
            .is_err()
    );
    assert!(
        ledger
            .bind_dispatch_request(
                work,
                &attempt.identity,
                attempt.fence,
                3,
                &super::content('b')
            )
            .is_err()
    );
    let mut native_profile_changed = bound.clone();
    native_profile_changed
        .execution
        .as_mut()
        .unwrap_or_else(|| unreachable!())
        .native_request_profile = Some(super::content('c'));
    let native_digest = super::super::admit_dispatch_plan(work, attempt, &native_profile_changed)
        .unwrap_or_else(|_| unreachable!());
    assert!(
        sealed
            .validate_for(&attempt.identity, attempt.fence, &native_digest, &request_a)
            .is_err()
    );
    assert!(
        ledger
            .reserve_dispatch_plan(
                work,
                &attempt.identity,
                attempt.fence,
                3,
                &native_profile_changed
            )
            .is_err()
    );
    assert!(
        !ledger
            .begin_dispatch_transport(&attempt.identity, attempt.fence, 4, digest)
            .unwrap_or_else(|_| unreachable!())
    );
    assert!(
        ledger
            .begin_dispatch_transport(&attempt.identity, attempt.fence, 5, digest)
            .unwrap_or_else(|_| unreachable!())
    );
}

#[test]
fn exact_worker_model_and_request_bindings_survive_reservation_and_reject_crossing() {
    let work = super::work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&work, 0, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let bound = bound_execution_plan(&work, &attempt);
    let digest = super::super::admit_dispatch_plan(&work, &attempt, &bound)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &bound)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(ledger.dispatch_plan(&attempt.identity), Some(&bound));
    assert_request_binding_and_transport(&work, &attempt, &mut ledger, &bound, &digest);
    assert_crossed_and_mutated_plans_refused(&work, &attempt, &mut ledger, &bound, &digest);
}

#[test]
fn queued_rebind_refuses_sealed_or_started_transport_and_preserves_plan_controls()
-> crate::types::CoreResult<()> {
    let work = super::interactive_work();
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger.claim(&work, 0, crate::DEFAULT_LEASE_MS)?;
    let old = super::interactive_plan(&work, &attempt);
    let reservation =
        ledger.reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 1, &old)?;
    let request = crate::fleet_move::MoveRequest {
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        reservation: reservation.effect_id,
        destination: "destination".into(),
    };
    assert!(
        ledger
            .rebind_queued_dispatch(&work, &request, 2, old.workspace.identity.clone())
            .is_err()
    );
    let mut rebind_won = ledger.clone();
    let moved = rebind_won.rebind_queued_dispatch(&work, &request, 2, super::content('c'))?;
    let mut expected = old.clone();
    expected.workspace.identity = super::content('c');
    assert_eq!(rebind_won.dispatch_plan(&attempt.identity), Some(&expected));
    assert_ne!(moved.plan, reservation.plan);
    assert!(
        rebind_won
            .begin_dispatch_transport(&attempt.identity, attempt.fence, 2, &reservation.plan)
            .is_err()
    );

    ledger.bind_dispatch_request(
        &work,
        &attempt.identity,
        attempt.fence,
        2,
        &super::content('a'),
    )?;
    assert!(
        ledger
            .rebind_queued_dispatch(&work, &request, 2, super::content('c'))
            .is_err()
    );
    assert!(!ledger.begin_dispatch_transport(
        &attempt.identity,
        attempt.fence,
        2,
        &reservation.plan
    )?);
    assert!(
        ledger
            .rebind_queued_dispatch(&work, &request, 2, super::content('c'))
            .is_err()
    );
    assert_eq!(ledger.dispatch_plan(&attempt.identity), Some(&old));
    Ok(())
}
