//! Live Lattice restored-guest reconnect, source retirement, reconciliation,
//! and Raft-revoked source rollback.

impl super::super::port::GuestMoveCutover for super::CloudHypervisorGuestMoveProvider {
    fn reconnect_restored_guest(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<
        super::super::wire::ProviderStepReply<kiln_fleet_core::guest_move::ReconnectConfirmation>,
        String,
    > {
        let dst_ep = self.endpoint(&plan.request.destination)?;
        #[cfg(unix)]
        if let Err(cause) = super::super::lattice::verify_unix_socket_path(&dst_ep.api_socket) {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "destination Cloud Hypervisor socket missing or invalid during reconnect on '{}': {cause}",
                    plan.request.destination
                ),
            });
        }
        #[cfg(not(unix))]
        let _ = dst_ep;
        let rebound_overlay = self.rebound_overlays.get(plan.identity.as_str()).cloned();
        let handoff_digest = self
            .verified_destination_handoffs
            .get(plan.identity.as_str())
            .map(|h| h.bundle_digest.clone());
        let Some(lattice) = &mut self.lattice_reconnect else {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause:
                    "guest_move_unsupported: live Lattice guest-reconnect adapter not configured"
                        .into(),
            });
        };
        lattice.handoff(plan, grant, rebound_overlay, handoff_digest)
    }

    fn retire_source(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
        _reconnect: &kiln_fleet_core::guest_move::ReconnectConfirmation,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let shutdown_status =
            match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.shutdown", None)? {
                Ok(resp) => resp.status,
                Err(reply) => return Ok(reply),
            };

        if let Ok(src_dir) = super::super::bundle::guard::safe_move_subdir(
            &src_ep.snapshot_dir,
            plan.identity.as_str(),
        ) && src_dir.exists()
            && let Err(cleanup_err) = std::fs::remove_dir_all(&src_dir)
        {
            return Err(format!(
                "guest_move_retire: cannot clean up retired source snapshot {}: {cleanup_err}",
                src_dir.display()
            ));
        }
        self.checkpoints.remove(plan.identity.as_str());

        let status = shutdown_status.to_string();
        let evidence = super::blake3_content_id(
            "kiln.ch.vm-shutdown.v1",
            &[plan.identity.as_str(), &plan.source_host, &status],
        )?;
        Ok(super::super::wire::ProviderStepReply::Confirmed(evidence))
    }

    fn reconcile_native_step(
        &self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        step: kiln_fleet_core::guest_move::GuestMoveStepKind,
    ) -> Result<kiln_fleet_core::guest_move::GuestMoveReconcileObservation, String> {
        if step == kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect {
            return match &self.lattice_reconnect {
                Some(lattice) => lattice.reconcile_status(plan),
                None => Ok(
                    kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown {
                        cause: "live Lattice guest-reconnect adapter not configured".into(),
                    },
                ),
            };
        }
        let host = match step {
            kiln_fleet_core::guest_move::GuestMoveStepKind::Pause
            | kiln_fleet_core::guest_move::GuestMoveStepKind::Checkpoint
            | kiln_fleet_core::guest_move::GuestMoveStepKind::RetireSource => &plan.source_host,
            kiln_fleet_core::guest_move::GuestMoveStepKind::Transfer
            | kiln_fleet_core::guest_move::GuestMoveStepKind::Restore
            | kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect => {
                &plan.request.destination
            }
        };
        match self.call_endpoint(host, "GET", "/api/v1/vm.info", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = super::blake3_content_id(
                    "kiln.ch.reconcile.v1",
                    &[plan.identity.as_str(), step.as_str(), &status],
                )?;
                Ok(
                    kiln_fleet_core::guest_move::GuestMoveReconcileObservation::Observed {
                        evidence,
                    },
                )
            }
            Err(super::super::wire::ProviderStepReply::Failed { cause })
            | Err(super::super::wire::ProviderStepReply::LostReply { cause }) => Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::StillUnknown { cause },
            ),
            Err(super::super::wire::ProviderStepReply::Confirmed(evidence)) => Ok(
                kiln_fleet_core::guest_move::GuestMoveReconcileObservation::Observed { evidence },
            ),
        }
    }

    fn rollback_source(
        &mut self,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        // Revoke any granted destination placement under a strictly higher Raft fencing
        // token before resuming the source guest so split-brain execution is impossible.
        if let super::super::wire::ProviderStepReply::Failed { cause }
        | super::super::wire::ProviderStepReply::LostReply { cause } =
            self.raft_fence.revoke_destination_placement(plan)?
        {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: format!("guest_move_rollback_fence_failed: {cause}"),
            });
        }
        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.resume", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = super::blake3_content_id(
                    "kiln.ch.vm-rollback-resume.v1",
                    &[plan.identity.as_str(), &plan.source_host, &status],
                )?;
                Ok(super::super::wire::ProviderStepReply::Confirmed(evidence))
            }
            Err(reply) => Ok(reply),
        }
    }
}
