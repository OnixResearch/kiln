//! Step-by-step execution driver for a validated guest move plan.

enum SubmissionPrep {
    Existing(Box<super::super::wire::GuestMoveStatus>),
    Ready(Box<super::exec::StepRun>),
}

fn validate_and_load_submission<P: super::super::port::GuestMoveProvider>(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    submission: &kiln_fleet_core::guest_move::GuestMoveSubmit,
    now_ms: u64,
    provider: &P,
) -> Result<SubmissionPrep, String> {
    let request = submission.request();
    request
        .validate()
        .map_err(|e| super::map_core_error(&e.code, &e.message))?;
    submission
        .plan
        .validate()
        .map_err(|e| super::map_core_error(&e.code, &e.message))?;

    let path = super::log::journal_path(service);
    let journal = super::log::load_journal(&path)?;
    if let Some(existing) = journal.moves.get(submission.plan.as_str()) {
        if existing.state.plan.request != request {
            return Err(
                "fleet_placement_changed: submitted request does not match the recorded guest move plan"
                    .into(),
            );
        }
        return Ok(SubmissionPrep::Existing(Box::new(
            super::super::wire::GuestMoveStatus::from_state(&existing.state, existing.updated_ms),
        )));
    }

    provider.check_available()?;
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused || controls.is_draining(&request.destination) {
        return Err(
            "fleet_placement_unavailable: fleet dispatch is paused or destination is draining"
                .into(),
        );
    }
    let source = provider.resolve_source(store, &request, now_ms)?;
    let admission = provider.admit_destination(service, &request.destination, &source.profile)?;
    let active = super::log::active_source_identities(&journal);
    let plan = kiln_fleet_core::guest_move::plan_guest_move(&source, &request, &admission, &active)
        .map_err(|e| super::map_core_error(&e.code, &e.message))?;
    if plan.identity != submission.plan {
        return Err(
            "fleet_placement_stale: exact plan identity no longer matches current source or destination state"
                .into(),
        );
    }

    let state = kiln_fleet_core::guest_move::GuestMoveState::new(plan)
        .map_err(|e| super::map_core_error(&e.code, &e.message))?;
    Ok(SubmissionPrep::Ready(Box::new(super::exec::StepRun {
        path,
        journal,
        state,
        checkpoint_evidence: None,
        now_ms,
    })))
}

fn run_restore_pre_grant<P: super::super::port::GuestMoveProvider>(
    run: &mut super::exec::StepRun,
    provider: &mut P,
) -> Result<Option<super::super::wire::GuestMoveStatus>, String> {
    match provider.grant_destination_placement(&run.state.plan)? {
        super::super::wire::ProviderStepReply::Confirmed(grant) => {
            run.state
                .record_aspen_grant(grant)
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(None)
        }
        super::super::wire::ProviderStepReply::LostReply { cause } => {
            run.state
                .mark_step_uncertain(
                    kiln_fleet_core::guest_move::GuestMoveStepKind::Restore,
                    &cause,
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
        super::super::wire::ProviderStepReply::Failed { cause } => {
            let final_cause =
                super::exec::attempt_source_rollback(provider, &run.state.plan, cause);
            let idx = kiln_fleet_core::guest_move::GuestMoveStepKind::Restore.index();
            if let Ok(idx) = usize::try_from(idx)
                && let Some(step) = run.state.plan.steps.get_mut(idx)
            {
                step.status = kiln_fleet_core::guest_move::GuestMoveStepStatus::Failed;
                step.diagnostic = Some(final_cause);
            }
            run.state.outcome = kiln_fleet_core::guest_move::GuestMoveOutcome::Aborted;
            run.persist()?;
            Ok(Some(run.status()))
        }
    }
}

fn run_retire_pre_fence<P: super::super::port::GuestMoveProvider>(
    run: &mut super::exec::StepRun,
    provider: &mut P,
) -> Result<Option<super::super::wire::GuestMoveStatus>, String> {
    let grant = run
        .state
        .aspen_grant
        .clone()
        .ok_or("fleet_placement_source: Aspen placement grant missing")?;
    match provider.fence_source_resources(&run.state.plan, &grant)? {
        super::super::wire::ProviderStepReply::Confirmed(fence_receipt) => {
            run.state
                .record_source_fence(fence_receipt)
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(None)
        }
        super::super::wire::ProviderStepReply::LostReply { cause }
        | super::super::wire::ProviderStepReply::Failed { cause } => {
            run.state
                .mark_step_uncertain(
                    kiln_fleet_core::guest_move::GuestMoveStepKind::RetireSource,
                    &cause,
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
    }
}

// r[impl kiln.sdlc.guest_move]
// r[impl kiln.sdlc.guest_move.scenario.restored]
// r[impl kiln.sdlc.guest_move.scenario.uncertain]
pub fn submit_with_provider<P: super::super::port::GuestMoveProvider>(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    submission: kiln_fleet_core::guest_move::GuestMoveSubmit,
    now_ms: u64,
    provider: &mut P,
) -> Result<super::super::wire::GuestMoveStatus, String> {
    let mut run = match validate_and_load_submission(service, store, &submission, now_ms, provider)?
    {
        SubmissionPrep::Existing(status) => return Ok(*status),
        SubmissionPrep::Ready(run) => *run,
    };
    run.persist()?;

    let fence = submission.fence;
    let placement_version = submission.placement_version;
    for kind in kiln_fleet_core::guest_move::GuestMoveStepKind::ORDERED {
        if kind == kiln_fleet_core::guest_move::GuestMoveStepKind::Restore
            && let Some(early) = run_restore_pre_grant(&mut run, provider)?
        {
            return Ok(early);
        }
        if kind == kiln_fleet_core::guest_move::GuestMoveStepKind::RetireSource
            && let Some(early) = run_retire_pre_fence(&mut run, provider)?
        {
            return Ok(early);
        }
        let effect = run
            .state
            .begin_step(kind, fence, placement_version)
            .map_err(|e| super::map_core_error(&e.code, &e.message))?;
        run.persist()?;

        if let Some(early) = super::exec::dispatch_move_step(&mut run, provider, kind, &effect)? {
            return Ok(early);
        }
        run.persist()?;
    }

    Ok(run.status())
}
