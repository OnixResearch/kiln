//! Mock fleet provider implementing the three guest-move role traits for unit tests.

#[derive(Default)]
pub(super) struct MockFleetProvider {
    pub(super) calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    pub(super) lost_on_step: Option<kiln_fleet_core::guest_move::GuestMoveStepKind>,
    pub(super) fail_restore: bool,
    pub(super) incompatible_dst: bool,
    pub(super) non_guest: bool,
    pub(super) non_running: bool,
    pub(super) stale_fence: bool,
}

impl super::super::GuestMoveAdmission for MockFleetProvider {
    fn check_available(&self) -> Result<(), String> {
        Ok(())
    }

    fn resolve_source(
        &self,
        _store: &mut kiln_implementer::Implementer,
        request: &kiln_fleet_core::guest_move::GuestMoveRequest,
        _now_ms: u64,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String> {
        Ok(kiln_fleet_core::guest_move::GuestMoveSource {
            attempt: request.attempt.clone(),
            session: request.session.clone(),
            vm: super::id('e'),
            work: super::id('d'),
            work_revision: 1,
            fence: if self.stale_fence {
                request.fence + 1
            } else {
                request.fence
            },
            placement_version: request.placement_version,
            source_host: "coord".into(),
            kind: if self.non_guest {
                kiln_fleet_core::guest_move::GuestSourceKind::HostProcess
            } else {
                kiln_fleet_core::guest_move::GuestSourceKind::Guest
            },
            state: if self.non_running {
                kiln_fleet_core::guest_move::GuestRunState::Paused
            } else {
                kiln_fleet_core::guest_move::GuestRunState::Running
            },
            unresolved_prior_move: false,
            profile: super::profile(),
        })
    }

    fn admit_destination(
        &self,
        _service: &crate::api::Service,
        destination: &str,
        prof: &kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    ) -> Result<kiln_fleet_core::guest_move::DestinationAdmission, String> {
        let mut admitted = prof.clone();
        if self.incompatible_dst {
            admitted.memory_mib = 512;
        }
        Ok(kiln_fleet_core::guest_move::DestinationAdmission {
            host: destination.into(),
            profile: admitted,
            disk_ready: true,
            has_free_capacity: true,
            draining: false,
        })
    }

    fn grant_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<
        super::super::ProviderStepReply<kiln_fleet_core::guest_move::DestinationPlacementGrant>,
        String,
    > {
        self.calls.borrow_mut().push("grant".into());
        Ok(super::super::ProviderStepReply::Confirmed(
            kiln_fleet_core::guest_move::DestinationPlacementGrant {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                fence: plan.request.fence,
                source_host: plan.source_host.clone(),
                source_placement_version: plan.request.placement_version,
                destination_host: plan.request.destination.clone(),
                destination_placement_version: plan.target_placement_version,
                grant_id: super::id('8'),
                source_resources_fenced: super::id('9'),
            },
        ))
    }

    fn fence_source_resources(
        &mut self,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("fence".into());
        Ok(super::super::ProviderStepReply::Confirmed(
            grant.source_resources_fenced.clone(),
        ))
    }
}

impl super::super::GuestMoveSnapshot for MockFleetProvider {
    fn pause_source(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("pause".into());
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::Pause) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "pause lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(super::id('1')))
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("checkpoint".into());
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::Checkpoint) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "checkpoint lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(super::id('2')))
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        _checkpoint: &kiln_types::ContentId,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("transfer".into());
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::Transfer) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "transfer lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(super::id('3')))
    }

    fn restore_destination(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("restore".into());
        if self.fail_restore {
            return Ok(super::super::ProviderStepReply::Failed {
                cause: "restore failed".into(),
            });
        }
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::Restore) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "restore lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(super::id('4')))
    }
}

impl super::super::GuestMoveCutover for MockFleetProvider {
    fn reconnect_restored_guest(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<
        super::super::ProviderStepReply<kiln_fleet_core::guest_move::ReconnectConfirmation>,
        String,
    > {
        self.calls.borrow_mut().push("reconnect".into());
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "reconnect lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(
            kiln_fleet_core::guest_move::ReconnectConfirmation {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                epoch: grant.destination_placement_version,
                reconnect_id: super::id('7'),
            },
        ))
    }

    fn retire_source(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        _reconnect: &kiln_fleet_core::guest_move::ReconnectConfirmation,
    ) -> Result<super::super::ProviderStepReply<kiln_types::ContentId>, String> {
        self.calls.borrow_mut().push("retire_source".into());
        if self.lost_on_step == Some(kiln_fleet_core::guest_move::GuestMoveStepKind::RetireSource) {
            return Ok(super::super::ProviderStepReply::LostReply {
                cause: "retire lost".into(),
            });
        }
        Ok(super::super::ProviderStepReply::Confirmed(super::id('5')))
    }

    fn reconcile_native_step(
        &self,
        _plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        _step: kiln_fleet_core::guest_move::GuestMoveStepKind,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String> {
        Ok(
            kiln_fleet_core::guest_move::GuestMoveReconcileObservation::Observed {
                evidence: super::id('f'),
            },
        )
    }
}
