fn sample_work() -> crate::types::CoreResult<(
    Option<crate::types::ExternalRef>,
    crate::implementation::ImplementationWork,
)> {
    let base = Some(crate::types::ExternalRef::new(
        "git",
        "commit",
        &"1".repeat(40),
    )?);
    let work = crate::implementation::ImplementationWork {
        schema: crate::implementation::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "operator".into(),
        repository: "onix/kiln".into(),
        project: "kiln".into(),
        base: base.clone(),
        title: "move work".into(),
        requested_outcome: "implement".into(),
        acceptance: alloc::vec![crate::implementation::AcceptanceObligation {
            id: "accept".into(),
            statement: "accept".into(),
        }],
        dependencies: alloc::vec![],
        permitted_paths: alloc::vec!["src".into()],
        permitted_effects: alloc::collections::BTreeSet::from([
            "write_source".into(),
            crate::implementation::INTERACTIVE_AGENT_EFFECT.into(),
        ]),
        verification_profile: crate::support::content_identity(b"verify")?,
        budget: crate::implementation::WorkBudget {
            attempts: 3,
            minutes_per_attempt: 60,
        },
        terminal_policy: crate::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: alloc::vec![crate::implementation::SourceRef {
            kind: crate::implementation::WorkSourceKind::GitHubIssue,
            source: crate::types::ExternalRef::new("github", "issue", "onix/kiln#1")?,
            native_id: "onix/kiln#1".into(),
            version: crate::support::content_identity(b"src")?,
        }],
    };
    Ok((base, work))
}

fn make_plan(
    work: &crate::implementation::ImplementationWork,
    base: &Option<crate::types::ExternalRef>,
    attempt: &crate::implementation::ImplementationAttempt,
    ws: &[u8],
) -> crate::types::CoreResult<crate::implementation::ImplementationDispatchPlan> {
    Ok(crate::implementation::ImplementationDispatchPlan {
        schema: crate::implementation::DISPATCH_PLAN_SCHEMA.into(),
        work_identity: attempt.work_identity.clone(),
        work_revision: work.revision,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: base.clone(),
        workspace: crate::implementation::DispatchWorkspace {
            isolation: crate::implementation::WorkspaceIsolation::InteractiveWorktree,
            identity: crate::support::content_identity(ws)?,
            network: true,
            credentials: true,
            projection: None,
        },
        provider_profile: crate::types::ProviderProfileId::new(
            crate::implementation::INTERACTIVE_PROVIDER_PROFILE,
        )?,
        permitted_paths: work.permitted_paths.clone(),
        permitted_effects: work.permitted_effects.clone(),
        controls: crate::implementation::DispatchControls {
            cancel: true,
            pause: false,
            resume: false,
        },
        deadline_minutes: 60,
        token_budget: 1_000,
        invocation_budget: 10,
        expected_output: crate::support::content_identity(b"output")?,
        execution: None,
    })
}

fn execution_bindings(
    work: &crate::implementation::ImplementationWork,
    exec_attempt: &crate::implementation::ImplementationAttempt,
) -> crate::types::CoreResult<crate::implementation::DispatchExecutionBindings> {
    let policy_id = crate::support::content_identity(b"policy")?;
    let reference = |id: &str| crate::inventory::FactRef {
        source: "provider-v1".into(),
        id: id.into(),
    };
    Ok(crate::implementation::DispatchExecutionBindings {
        native_request_profile: None,
        requirements: crate::inventory::WorkNeedsAttachment::new(
            exec_attempt.work_identity.clone(),
            work.revision,
            policy_id.clone(),
            crate::inventory::WorkNeeds {
                work_version: exec_attempt.work_identity.as_str().into(),
                task_family: "feature".into(),
                output_contract: "candidate-v1".into(),
                definition: reference("definition"),
                profile_revision: "worker-v1".into(),
                policy_ref: policy_id.as_str().into(),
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
            },
        )
        .map_err(|msg| crate::support::refusal("test", "needs", msg))?,
        attempt: crate::inventory::AttemptBinding {
            work_version: exec_attempt.work_identity.as_str().into(),
            attempt: exec_attempt.identity.as_str().into(),
            fence: exec_attempt.fence,
            worker: reference("worker"),
            execution_grant: reference("cpu-grant"),
            model_services: alloc::vec![reference("shared-model")],
            request_admissions: alloc::vec![reference("request-grant")],
        },
    })
}

#[test]
fn canonical_split_order_never_admits_duplicate_attempts_or_single_host()
-> crate::types::CoreResult<()> {
    let first = super::SplitUnit {
        attempt: crate::support::content_identity(b"first")?,
        fence: 1,
        destination: "one".into(),
    };
    let mut second = super::SplitUnit {
        attempt: crate::support::content_identity(b"second")?,
        fence: 2,
        destination: "two".into(),
    };
    let ordered = super::SplitRequest {
        units: alloc::vec![first.clone(), second.clone()],
    };
    let reversed = super::SplitRequest {
        units: alloc::vec![second.clone(), first.clone()],
    };
    assert_eq!(ordered.ordered()?, reversed.ordered()?);

    second.destination = first.destination.clone();
    let single_host = super::SplitRequest {
        units: alloc::vec![first.clone(), second],
    };
    assert!(single_host.ordered().is_err());
    let mut duplicate = first.clone();
    duplicate.destination = "two".into();
    assert!(
        super::SplitRequest {
            units: alloc::vec![first, duplicate],
        }
        .ordered()
        .is_err()
    );
    Ok(())
}

#[test]
fn queued_move_source_allows_re_move_and_refuses_execution_bindings() -> crate::types::CoreResult<()>
{
    let (base, work) = sample_work()?;
    let mut ledger = crate::implementation::AttemptLedger::default();
    let attempt = ledger.claim(&work, 10, crate::implementation::DEFAULT_LEASE_MS)?;
    let plan = make_plan(&work, &base, &attempt, b"ws-1")?;
    let reservation =
        ledger.reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 11, &plan)?;
    ledger.bind_transport_start(&attempt.identity)?;
    let req = super::MoveRequest {
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        reservation: reservation.effect_id,
        destination: "aspen3".into(),
    };
    assert!(super::queued_move_source(&ledger, &work, &req, 12).is_ok());

    let mut exec_ledger = crate::implementation::AttemptLedger::default();
    let exec_attempt = exec_ledger.claim(&work, 10, crate::implementation::DEFAULT_LEASE_MS)?;
    let mut exec_plan = make_plan(&work, &base, &exec_attempt, b"ws-2")?;
    exec_plan.execution = Some(execution_bindings(&work, &exec_attempt)?);
    let exec_res = exec_ledger.reserve_dispatch_plan(
        &work,
        &exec_attempt.identity,
        exec_attempt.fence,
        11,
        &exec_plan,
    )?;
    let exec_req = super::MoveRequest {
        attempt: exec_attempt.identity,
        fence: exec_attempt.fence,
        reservation: exec_res.effect_id,
        destination: "aspen3".into(),
    };
    assert_eq!(
        super::queued_move_source(&exec_ledger, &work, &exec_req, 12)
            .err()
            .map(|e| e.code),
        Some("fleet_placement_source".into())
    );
    Ok(())
}

#[test]
fn queued_move_source_refuses_unresolved_prior_attempt() -> crate::types::CoreResult<()> {
    let (base, work) = sample_work()?;
    let mut prior_ledger = crate::implementation::AttemptLedger::default();
    let a1 = prior_ledger.claim(&work, 10, crate::implementation::DEFAULT_LEASE_MS)?;
    let p1 = make_plan(&work, &base, &a1, b"ws-3")?;
    let _r1 = prior_ledger.reserve_dispatch_plan(&work, &a1.identity, a1.fence, 11, &p1)?;
    prior_ledger.fail(
        &a1.identity,
        a1.fence,
        12,
        crate::implementation::FailureClass::Infrastructure,
        "tmp",
    )?;
    let a2 = prior_ledger.claim(&work, 13, crate::implementation::DEFAULT_LEASE_MS)?;
    let p2 = make_plan(&work, &base, &a2, b"ws-4")?;
    let r2 = prior_ledger.reserve_dispatch_plan(&work, &a2.identity, a2.fence, 14, &p2)?;
    let mut ledger_json = serde_json::to_value(&prior_ledger)
        .unwrap_or_else(|err| unreachable!("serialize ledger: {err}"));
    if let Some(failure_slot) = ledger_json
        .get_mut("attempts")
        .and_then(|attempts| attempts.get_mut(a1.identity.as_str()))
        .and_then(|attempt| attempt.get_mut("failure"))
    {
        *failure_slot = serde_json::to_value(crate::implementation::FailureClass::Unknown)
            .unwrap_or_else(|err| unreachable!("serialize failure class: {err}"));
    }
    let prior_ledger: crate::implementation::AttemptLedger = serde_json::from_value(ledger_json)
        .unwrap_or_else(|err| unreachable!("deserialize ledger: {err}"));
    let req2 = super::MoveRequest {
        attempt: a2.identity,
        fence: a2.fence,
        reservation: r2.effect_id,
        destination: "aspen3".into(),
    };
    assert_eq!(
        super::queued_move_source(&prior_ledger, &work, &req2, 15)
            .err()
            .map(|e| e.code),
        Some("fleet_placement_source".into())
    );
    Ok(())
}
