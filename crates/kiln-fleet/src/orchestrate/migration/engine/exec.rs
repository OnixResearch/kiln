//! Per-step provider dispatch, reply observation, and source rollback helpers.

pub(super) struct StepRun {
    pub(super) path: std::path::PathBuf,
    pub(super) journal: super::log::JournalFile,
    pub(super) state: kiln_fleet_core::guest_move::GuestMoveState,
    pub(super) checkpoint_evidence: Option<kiln_types::ContentId>,
    pub(super) now_ms: u64,
}

impl StepRun {
    pub(super) fn persist(&mut self) -> Result<(), String> {
        super::log::persist_entry(&self.path, &mut self.journal, &self.state, self.now_ms)
    }

    pub(super) fn status(&self) -> super::super::wire::GuestMoveStatus {
        super::super::wire::GuestMoveStatus::from_state(&self.state, self.now_ms)
    }
}

pub(super) fn attempt_source_rollback<P: super::super::port::GuestMoveCutover>(
    provider: &mut P,
    plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    cause: String,
) -> String {
    match provider.rollback_source(plan) {
        Ok(super::super::wire::ProviderStepReply::Confirmed(_)) => cause,
        Ok(super::super::wire::ProviderStepReply::Failed { cause: rb_cause })
        | Ok(super::super::wire::ProviderStepReply::LostReply { cause: rb_cause }) => {
            format!("{cause}; source rollback note: {rb_cause}")
        }
        Err(rb_err) => format!("{cause}; source rollback error: {rb_err}"),
    }
}

fn apply_content_reply<P: super::super::port::GuestMoveCutover>(
    run: &mut StepRun,
    provider: &mut P,
    kind: kiln_fleet_core::guest_move::GuestMoveStepKind,
    reply: super::super::wire::ProviderStepReply<kiln_types::ContentId>,
    should_rollback: bool,
) -> Result<Option<super::super::wire::GuestMoveStatus>, String> {
    match reply {
        super::super::wire::ProviderStepReply::Confirmed(evidence) => {
            if kind == kiln_fleet_core::guest_move::GuestMoveStepKind::Checkpoint {
                run.checkpoint_evidence = Some(evidence.clone());
            }
            run.state
                .observe_step(
                    kind,
                    kiln_fleet_core::guest_move::GuestMoveStepObservation::Confirmed { evidence },
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            Ok(None)
        }
        super::super::wire::ProviderStepReply::LostReply { cause } => {
            run.state
                .observe_step(
                    kind,
                    kiln_fleet_core::guest_move::GuestMoveStepObservation::LostReply { cause },
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
        super::super::wire::ProviderStepReply::Failed { cause } => {
            let final_cause = if should_rollback {
                attempt_source_rollback(provider, &run.state.plan, cause)
            } else {
                cause
            };
            run.state
                .observe_step(
                    kind,
                    kiln_fleet_core::guest_move::GuestMoveStepObservation::Failed {
                        cause: final_cause,
                    },
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
    }
}

fn apply_reconnect_reply(
    run: &mut StepRun,
    reply: super::super::wire::ProviderStepReply<
        kiln_fleet_core::guest_move::ReconnectConfirmation,
    >,
) -> Result<Option<super::super::wire::GuestMoveStatus>, String> {
    let kind = kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect;
    match reply {
        super::super::wire::ProviderStepReply::Confirmed(confirmation) => {
            run.state
                .record_reconnect(confirmation)
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            Ok(None)
        }
        super::super::wire::ProviderStepReply::LostReply { cause } => {
            run.state
                .observe_step(
                    kind,
                    kiln_fleet_core::guest_move::GuestMoveStepObservation::LostReply { cause },
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
        super::super::wire::ProviderStepReply::Failed { cause } => {
            run.state
                .observe_step(
                    kind,
                    kiln_fleet_core::guest_move::GuestMoveStepObservation::Failed { cause },
                )
                .map_err(|e| super::map_core_error(&e.code, &e.message))?;
            run.persist()?;
            Ok(Some(run.status()))
        }
    }
}

pub(super) fn dispatch_move_step<P: super::super::port::GuestMoveProvider>(
    run: &mut StepRun,
    provider: &mut P,
    kind: kiln_fleet_core::guest_move::GuestMoveStepKind,
    effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
) -> Result<Option<super::super::wire::GuestMoveStatus>, String> {
    match kind {
        kiln_fleet_core::guest_move::GuestMoveStepKind::Pause => {
            let reply = provider.pause_source(effect, &run.state.plan)?;
            apply_content_reply(run, provider, kind, reply, false)
        }
        kiln_fleet_core::guest_move::GuestMoveStepKind::Checkpoint => {
            let reply = provider.capture_checkpoint(effect, &run.state.plan)?;
            apply_content_reply(run, provider, kind, reply, true)
        }
        kiln_fleet_core::guest_move::GuestMoveStepKind::Transfer => {
            let ckpt = run
                .checkpoint_evidence
                .clone()
                .ok_or("fleet_placement_source: checkpoint evidence missing")?;
            let reply = provider.transfer_checkpoint(effect, &run.state.plan, &ckpt)?;
            apply_content_reply(run, provider, kind, reply, true)
        }
        kiln_fleet_core::guest_move::GuestMoveStepKind::Restore => {
            let grant = run
                .state
                .aspen_grant
                .clone()
                .ok_or("fleet_placement_source: Aspen placement grant missing")?;
            let reply = provider.restore_destination(effect, &run.state.plan, &grant)?;
            apply_content_reply(run, provider, kind, reply, true)
        }
        kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect => {
            let grant = run
                .state
                .aspen_grant
                .clone()
                .ok_or("fleet_placement_source: Aspen placement grant missing")?;
            let reply = provider.reconnect_restored_guest(effect, &run.state.plan, &grant)?;
            apply_reconnect_reply(run, reply)
        }
        kiln_fleet_core::guest_move::GuestMoveStepKind::RetireSource => {
            let grant = run
                .state
                .aspen_grant
                .clone()
                .ok_or("fleet_placement_source: Aspen placement grant missing")?;
            let reconnect = run
                .state
                .reconnect
                .clone()
                .ok_or("fleet_placement_source: Lattice reconnect missing")?;
            let reply = provider.retire_source(effect, &run.state.plan, &grant, &reconnect)?;
            apply_content_reply(run, provider, kind, reply, false)
        }
    }
}
