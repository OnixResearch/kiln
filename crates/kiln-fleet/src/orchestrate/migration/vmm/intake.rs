//! Admission, placement grant, and source fencing for Cloud Hypervisor.

impl super::super::port::GuestMoveAdmission for super::CloudHypervisorGuestMoveProvider {
    fn check_available(&self) -> Result<(), String> {
        if self.endpoints.is_empty() {
            return Err(
                "fleet_placement_unavailable: guest_move_unsupported: no Cloud Hypervisor endpoints configured; failing closed before any socket I/O"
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
            if !ep.api_socket.exists() {
                return Err(format!(
                    "fleet_placement_unavailable: Cloud Hypervisor API socket missing for '{}': {}",
                    ep.machine,
                    ep.api_socket.display()
                ));
            }
        }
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
            super::super::engine::classify_fleet_source(store, request, context)?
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
        let is_socket_ready = ep.api_socket.exists();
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
        if !src.api_socket.exists() || !dst.api_socket.exists() {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: "Cloud Hypervisor source or destination socket unavailable during placement grant".into(),
            });
        }
        let target_ver = plan.target_placement_version.to_string();
        let fence_str = plan.request.fence.to_string();
        let grant_id = super::blake3_content_id(
            "kiln.ch.placement-grant.v1",
            &[
                plan.identity.as_str(),
                &plan.request.destination,
                &target_ver,
            ],
        )?;
        let source_resources_fenced = super::blake3_content_id(
            "kiln.ch.source-fence.v1",
            &[plan.identity.as_str(), &plan.source_host, &fence_str],
        )?;
        Ok(super::super::wire::ProviderStepReply::Confirmed(
            kiln_fleet_core::guest_move::DestinationPlacementGrant {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                fence: plan.request.fence,
                source_host: plan.source_host.clone(),
                source_placement_version: plan.request.placement_version,
                destination_host: plan.request.destination.clone(),
                destination_placement_version: plan.target_placement_version,
                grant_id,
                source_resources_fenced,
            },
        ))
    }

    fn fence_source_resources(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        let _ = self.endpoint(&plan.source_host)?;
        if grant.plan != plan.identity {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: "placement grant identity does not match active move plan".into(),
            });
        }
        Ok(super::super::wire::ProviderStepReply::Confirmed(
            grant.source_resources_fenced.clone(),
        ))
    }
}
