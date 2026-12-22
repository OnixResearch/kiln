//! Admission, Raft-fenced placement grant, and source resource fencing for Cloud Hypervisor.

fn is_api_socket_ready(path: &std::path::Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        super::super::lattice::verify_unix_socket_path(path)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("Cloud Hypervisor Unix domain sockets are unsupported on this platform".into())
    }
}

impl super::super::port::GuestMoveAdmission for super::CloudHypervisorGuestMoveProvider {
    fn check_available(&self) -> Result<(), String> {
        if self.endpoints.len() < 2 {
            return Err(
                "fleet_placement_unavailable: guest_move_unsupported: at least 2 Cloud Hypervisor endpoints are required for cross-host guest moves; failing closed before any socket I/O"
                    .into(),
            );
        }
        for ep in self.endpoints.values() {
            if ep.max_slots == 0 {
                return Err(format!(
                    "fleet_placement_unavailable: Cloud Hypervisor endpoint '{}' has max_slots = 0",
                    ep.machine
                ));
            }
            if let Err(cause) = is_api_socket_ready(&ep.api_socket) {
                return Err(format!(
                    "fleet_placement_unavailable: Cloud Hypervisor API socket missing or invalid for '{}': {cause}",
                    ep.machine
                ));
            }
        }
        self.raft_fence
            .check_quorum()
            .map_err(|cause| format!("fleet_placement_unavailable: {cause}"))?;
        let Some(lattice) = &self.lattice_reconnect else {
            return Err(
                "fleet_placement_unavailable: guest_move_unsupported: live Lattice guest-reconnect adapter is not configured; failing closed"
                    .into(),
            );
        };
        lattice.check_available()?;
        Ok(())
    }

    fn resolve_source(
        &self,
        store: &mut kiln_implementer::Implementer,
        request: &kiln_fleet_core::guest_move::GuestMoveRequest,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String> {
        let source = if let Some(overridden) = self.source_overrides.get(request.session.as_str()) {
            overridden.clone()
        } else {
            let vm = super::blake3_content_id(
                "kiln.ch.vm.v1",
                &[request.attempt.as_str(), request.session.as_str()],
            )?;
            let context = super::super::engine::FleetSourceContext {
                now_ms,
                placement_version: request.placement_version,
                profile: self.default_profile.clone(),
                vm,
                is_guest: true,
            };
            let mut classified =
                super::super::engine::classify_fleet_source(store, request, context)?;
            if let Some(authoritative_host) = self
                .raft_fence
                .lock_owner(&request.attempt, &request.session)
            {
                classified.source_host = authoritative_host.to_owned();
            }
            classified
        };
        let _ = self.endpoint(&source.source_host)?;
        Ok(source)
    }

    fn admit_destination(
        &self,
        service: &crate::api::Service,
        destination: &str,
        profile: &kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    ) -> Result<kiln_fleet_core::guest_move::DestinationAdmission, String> {
        let ep = self.endpoint(destination)?;
        let is_socket_ready = is_api_socket_ready(&ep.api_socket).is_ok();
        let is_disk_ready = ep.snapshot_dir.exists()
            || ep
                .snapshot_dir
                .parent()
                .is_some_and(std::path::Path::exists);
        let is_draining = service.controls_snapshot().is_draining(destination);
        Ok(kiln_fleet_core::guest_move::DestinationAdmission {
            host: destination.to_owned(),
            profile: profile.clone(),
            disk_ready: is_disk_ready && is_socket_ready,
            has_free_capacity: ep.max_slots > 0 && is_socket_ready,
            draining: is_draining,
        })
    }

    fn grant_destination_placement(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<
        super::super::wire::ProviderStepReply<
            kiln_fleet_core::guest_move::DestinationPlacementGrant,
        >,
        String,
    > {
        let src = self.endpoint(&plan.source_host)?;
        let dst = self.endpoint(&plan.request.destination)?;
        if is_api_socket_ready(&src.api_socket).is_err()
            || is_api_socket_ready(&dst.api_socket).is_err()
        {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: "Cloud Hypervisor source or destination socket unavailable during placement grant".into(),
            });
        }
        // Commit monotonic `(epoch, placement_fence)` ownership transfer via real Raft quorum.
        self.raft_fence.grant_destination_placement(plan)
    }

    fn fence_source_resources(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        let _ = self.endpoint(&plan.source_host)?;
        self.raft_fence.fence_source_resources(plan, grant)
    }
}
