//! Source pause, checkpoint capture, Iroh/Bao verified transfer, overlay rebind,
//! coding-agent handoff verification, and destination restore/resume.

fn append_reply_note(
    reply: &mut super::super::wire::ProviderStepReply<kiln_types::ContentId>,
    note: &str,
) {
    match reply {
        super::super::wire::ProviderStepReply::Failed { cause }
        | super::super::wire::ProviderStepReply::LostReply { cause } => {
            cause.push_str("; ");
            cause.push_str(note);
        }
        super::super::wire::ProviderStepReply::Confirmed(_) => {}
    }
}

fn cleanup_failed_destination_resume(
    provider: &super::CloudHypervisorGuestMoveProvider,
    destination: &str,
    reply: &mut super::super::wire::ProviderStepReply<kiln_types::ContentId>,
) {
    match provider.call_endpoint(destination, "PUT", "/api/v1/vm.shutdown", None) {
        Ok(Ok(_)) | Ok(Err(super::super::wire::ProviderStepReply::Confirmed(_))) => {}
        Ok(Err(super::super::wire::ProviderStepReply::Failed { cause }))
        | Ok(Err(super::super::wire::ProviderStepReply::LostReply { cause })) => {
            append_reply_note(
                reply,
                &format!("destination shutdown cleanup failed: {cause}"),
            );
        }
        Err(err) => {
            append_reply_note(reply, &format!("destination shutdown cleanup error: {err}"));
        }
    }
}

fn verify_restore_checkpoint(
    provider: &super::CloudHypervisorGuestMoveProvider,
    move_id: &str,
    dst_dir: &std::path::Path,
) -> Option<super::super::wire::ProviderStepReply<kiln_types::ContentId>> {
    let Some(receipt) = provider.checkpoints.get(move_id) else {
        return Some(super::super::wire::ProviderStepReply::Failed {
            cause: format!(
                "guest_move_checkpoint_missing: no verified checkpoint receipt recorded for move '{move_id}'"
            ),
        });
    };
    let (observed_digest, _, _) = match super::super::bundle::scan::hash_snapshot_dir(
        dst_dir,
        provider.max_snapshot_files,
        provider.max_snapshot_bytes,
    ) {
        Ok(summary) => summary,
        Err(cause) => return Some(super::super::wire::ProviderStepReply::Failed { cause }),
    };
    if observed_digest != receipt.digest {
        return Some(super::super::wire::ProviderStepReply::Failed {
            cause: format!(
                "guest_move_checkpoint_tampered: destination snapshot altered before restore (expected {}, observed {})",
                receipt.digest.as_str(),
                observed_digest.as_str()
            ),
        });
    }
    None
}

fn verify_destination_coding_agent_handoff(
    plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    dst_dir: &std::path::Path,
) -> Result<Option<kiln_fleet_core::guest_move::CodingAgentSessionHandoff>, String> {
    let handoff_path = dst_dir.join(super::super::bundle::CODING_AGENT_HANDOFF_FILENAME);
    if !handoff_path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read(&handoff_path).map_err(|e| {
        format!(
            "coding_agent_handoff_read: cannot read {}: {e}",
            handoff_path.display()
        )
    })?;
    let decoded: kiln_fleet_core::guest_move::CodingAgentSessionHandoff =
        serde_json::from_slice(&raw).map_err(|e| format!("coding_agent_handoff_malformed: {e}"))?;
    decoded
        .verify_against_plan(plan)
        .map_err(|diag| format!("{}: {}", diag.code, diag.message))?;
    Ok(Some(decoded))
}

impl super::super::port::GuestMoveSnapshot for super::CloudHypervisorGuestMoveProvider {
    fn pause_source(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        self.pause_started
            .insert(plan.identity.as_str().to_owned(), std::time::Instant::now());
        match self.call_endpoint(&plan.source_host, "PUT", "/api/v1/vm.pause", None)? {
            Ok(resp) => {
                let status = resp.status.to_string();
                let evidence = super::blake3_content_id(
                    "kiln.ch.vm-pause.v1",
                    &[plan.identity.as_str(), &plan.source_host, &status],
                )?;
                Ok(super::super::wire::ProviderStepReply::Confirmed(evidence))
            }
            Err(reply) => Ok(reply),
        }
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        match self.capture_checkpoint_receipt(plan)? {
            super::super::wire::ProviderStepReply::Confirmed(receipt) => Ok(
                super::super::wire::ProviderStepReply::Confirmed(receipt.digest),
            ),
            super::super::wire::ProviderStepReply::LostReply { cause } => {
                Ok(super::super::wire::ProviderStepReply::LostReply { cause })
            }
            super::super::wire::ProviderStepReply::Failed { cause } => {
                Ok(super::super::wire::ProviderStepReply::Failed { cause })
            }
        }
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        checkpoint: &kiln_types::ContentId,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        let src_ep = self.endpoint(&plan.source_host)?.clone();
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let max_files_u64 = u64::try_from(self.max_snapshot_files)
            .map_err(|_| "guest_move_checkpoint: max_snapshot_files overflows u64".to_owned())?;
        let bounds = super::super::bundle::BaoTransferBounds {
            chunk_window_bytes: super::super::bundle::DEFAULT_BAO_CHUNK_WINDOW_BYTES,
            max_files: max_files_u64,
            max_bytes: self.max_snapshot_bytes,
        };

        // When an Iroh Bao endpoint is configured for the source host, stream
        // verified Bao Merkle chunks over authenticated Iroh QUIC!
        if let Some(remote_addr) = self.iroh_sources.get(&plan.source_host).cloned() {
            let Some(client_key) = self.iroh_client_secret_key.clone() else {
                return Ok(super::super::wire::ProviderStepReply::Failed {
                    cause: "guest_move_iroh_bao: authenticated client secret key not configured for Iroh transfer".into(),
                });
            };
            let receipt = match super::super::bundle::iroh_bao::transfer_checkpoint_over_iroh_bao(
                remote_addr,
                client_key,
                &dst_ep.snapshot_dir,
                &plan.identity,
                checkpoint,
                bounds,
                self.io_timeout,
            ) {
                Ok(receipt) => receipt,
                Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
            };
            if &receipt.digest != checkpoint {
                let _ = std::fs::remove_dir_all(&receipt.source_dir);
                return Ok(super::super::wire::ProviderStepReply::Failed {
                    cause: format!(
                        "guest_move_checkpoint_tampered: Iroh Bao destination digest mismatch (expected {}, observed {})",
                        checkpoint.as_str(),
                        receipt.digest.as_str()
                    ),
                });
            }
            return Ok(super::super::wire::ProviderStepReply::Confirmed(
                receipt.digest,
            ));
        }

        let src_dir = match super::super::bundle::guard::safe_move_subdir(
            &src_ep.snapshot_dir,
            plan.identity.as_str(),
        ) {
            Ok(path) => path,
            Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
        };
        let manifest = match super::super::bundle::merkle::build_bao_checkpoint_manifest(
            &src_dir,
            &plan.identity,
            max_files_u64,
            self.max_snapshot_bytes,
        ) {
            Ok(manifest) => manifest,
            Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
        };
        if &manifest.checkpoint_digest != checkpoint {
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: source snapshot BLAKE3 digest mismatch (expected {}, observed {})",
                    checkpoint.as_str(),
                    manifest.checkpoint_digest.as_str()
                ),
            });
        }
        let receipt = match super::super::bundle::relay::transfer_checkpoint_resumable_bao(
            &src_dir,
            &dst_ep.snapshot_dir,
            &manifest,
            bounds,
        ) {
            Ok(receipt) => receipt,
            Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
        };
        if &receipt.digest != checkpoint {
            let cleanup_note = match std::fs::remove_dir_all(&receipt.source_dir) {
                Ok(()) => String::new(),
                Err(cleanup_err) => format!("; cleanup failed: {cleanup_err}"),
            };
            return Ok(super::super::wire::ProviderStepReply::Failed {
                cause: format!(
                    "guest_move_checkpoint_tampered: destination snapshot BLAKE3 digest mismatch (expected {}, observed {}){cleanup_note}",
                    checkpoint.as_str(),
                    receipt.digest.as_str()
                ),
            });
        }
        Ok(super::super::wire::ProviderStepReply::Confirmed(
            receipt.digest,
        ))
    }

    fn restore_destination(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
        grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
        let dst_ep = self.endpoint(&plan.request.destination)?.clone();
        let move_id = plan.identity.as_str();
        let dst_dir =
            match super::super::bundle::guard::safe_move_subdir(&dst_ep.snapshot_dir, move_id) {
                Ok(path) => path,
                Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
            };
        if let Some(failure) = verify_restore_checkpoint(self, move_id, &dst_dir) {
            return Ok(failure);
        }

        // Verify coding-agent session handoff (PTY + jj `@` + Aspen CAS + Kiln claim leases)
        // BEFORE invoking Cloud Hypervisor vm.restore or vm.resume.
        match verify_destination_coding_agent_handoff(plan, &dst_dir) {
            Ok(Some(verified)) => {
                self.verified_destination_handoffs
                    .insert(move_id.to_owned(), verified);
            }
            Ok(None) => {}
            Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
        }

        // Re-bind host-agnostic overlay identity cleanly onto destination host.
        // Note: Cloud Hypervisor's `RestoreConfig` uses `deny_unknown_fields`, so
        // `PUT /api/v1/vm.restore` receives strictly `{"source_url": ...}` while
        // the rebound overlay endpoint is tracked for host attachment & Lattice handoff.
        if let Some(src_overlay) = self.overlay_endpoints.get(plan.request.session.as_str()) {
            let dest_iface = dst_ep
                .overlay_interface
                .as_deref()
                .unwrap_or("overlay-vsock0");
            let rebound = match src_overlay.rebind_for_destination(
                &plan.request.destination,
                grant.destination_placement_version,
                grant.fence,
                dest_iface,
            ) {
                Ok(ep) => ep,
                Err(diag) => {
                    return Ok(super::super::wire::ProviderStepReply::Failed {
                        cause: format!("{}: {}", diag.code, diag.message),
                    });
                }
            };
            self.rebound_overlays.insert(move_id.to_owned(), rebound);
        }

        let restore_payload = serde_json::json!({
            "source_url": format!("file://{}", dst_dir.display()),
        });
        let body = serde_json::to_vec(&restore_payload).map_err(|e| e.to_string())?;

        let restore_status = match self.call_endpoint(
            &plan.request.destination,
            "PUT",
            "/api/v1/vm.restore",
            Some(&body),
        )? {
            Ok(resp) => resp.status,
            Err(reply) => return Ok(reply),
        };

        let resume_status = match self.call_endpoint(
            &plan.request.destination,
            "PUT",
            "/api/v1/vm.resume",
            None,
        )? {
            Ok(resp) => resp.status,
            Err(mut reply) => {
                cleanup_failed_destination_resume(self, &plan.request.destination, &mut reply);
                return Ok(reply);
            }
        };

        if let Some(started) = self.pause_started.remove(move_id) {
            let freeze_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.freeze_durations_ms
                .insert(move_id.to_owned(), freeze_ms);
        }

        let statuses = format!("{restore_status}:{resume_status}");
        let evidence = super::blake3_content_id(
            "kiln.ch.vm-restore-resume.v1",
            &[plan.identity.as_str(), &plan.request.destination, &statuses],
        )?;
        Ok(super::super::wire::ProviderStepReply::Confirmed(evidence))
    }
}
