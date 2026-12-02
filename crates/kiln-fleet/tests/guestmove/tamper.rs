pub struct TamperingProvider {
    pub inner: kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider,
    pub source_snapshot_root: std::path::PathBuf,
}

impl kiln_fleet::guest_move::GuestMoveAdmission for TamperingProvider {
    fn check_available(&self) -> Result<(), String> {
        self.inner.check_available()
    }

    fn resolve_source(
        &self,
        store: &mut kiln_implementer::Implementer,
        request: &kiln_fleet_core::guest_move::GuestMoveRequest,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String> {
        self.inner.resolve_source(store, request, now_ms)
    }

    fn admit_destination(
        &self,
        service: &kiln_fleet::api::Service,
        destination: &str,
        profile: &kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    ) -> Result<kiln_fleet_core::guest_move::DestinationAdmission, String> {
        self.inner.admit_destination(service, destination, profile)
    }

    fn grant_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<
        kiln_fleet::guest_move::ProviderStepReply<
            kiln_fleet_core::guest_move::DestinationPlacementGrant,
        >,
        String,
    > {
        self.inner.grant_destination_placement(plan)
    }

    fn fence_source_resources(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.fence_source_resources(plan, grant)
    }
}

impl kiln_fleet::guest_move::GuestMoveSnapshot for TamperingProvider {
    fn pause_source(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.pause_source(effect, plan)
    }

    fn capture_checkpoint(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        let reply = self.inner.capture_checkpoint(effect, plan)?;
        let mem_file = self
            .source_snapshot_root
            .join(plan.identity.as_str())
            .join("memory-ranges");
        let mut bytes = std::fs::read(&mem_file).map_err(|error| error.to_string())?;
        if let Some(first) = bytes.first_mut() {
            *first ^= 0xFF;
        }
        std::fs::write(&mem_file, &bytes).map_err(|error| error.to_string())?;
        Ok(reply)
    }

    fn transfer_checkpoint(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        checkpoint: &kiln_types::ContentId,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.transfer_checkpoint(effect, plan, checkpoint)
    }

    fn restore_destination(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.restore_destination(effect, plan, grant)
    }
}

impl kiln_fleet::guest_move::GuestMoveCutover for TamperingProvider {
    fn reconnect_restored_guest(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<
        kiln_fleet::guest_move::ProviderStepReply<
            kiln_fleet_core::guest_move::ReconnectConfirmation,
        >,
        String,
    > {
        self.inner.reconnect_restored_guest(effect, plan, grant)
    }

    fn retire_source(
        &mut self,
        effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        reconnect: &kiln_fleet_core::guest_move::ReconnectConfirmation,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.retire_source(effect, plan, grant, reconnect)
    }

    fn reconcile_native_step(
        &self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        step: kiln_fleet_core::guest_move::GuestMoveStepKind,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String> {
        self.inner.reconcile_native_step(plan, step)
    }

    fn rollback_source(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<kiln_fleet::guest_move::ProviderStepReply<kiln_types::ContentId>, String> {
        self.inner.rollback_source(plan)
    }
}
