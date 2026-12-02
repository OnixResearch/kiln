//! Source pause, checkpoint capture, verified transfer, and destination restore.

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
    let receipt = provider.checkpoints.get(move_id)?;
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

impl super::super::port::GuestMoveSnapshot for super::CloudHypervisorGuestMoveProvider {
    fn pause_source(
        &mut self,
        _effect: &kiln_fleet_core::guest_move::GuestMoveEffect,
        plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    ) -> Result<super::super::wire::ProviderStepReply<kiln_types::ContentId>, String> {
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
        let src_dir = match super::super::bundle::guard::safe_move_subdir(
            &src_ep.snapshot_dir,
            plan.identity.as_str(),
        ) {
            Ok(path) => path,
            Err(cause) => return Ok(super::super::wire::ProviderStepReply::Failed { cause }),
        };
        let max_files_u64 = u64::try_from(self.max_snapshot_files)
            .map_err(|_| "guest_move_checkpoint: max_snapshot_files overflows u64".to_owned())?;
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
        let bounds = super::super::bundle::BaoTransferBounds {
            chunk_window_bytes: super::super::bundle::DEFAULT_BAO_CHUNK_WINDOW_BYTES,
            max_files: max_files_u64,
            max_bytes: self.max_snapshot_bytes,
        };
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
        _grant: &kiln_fleet_core::guest_move::DestinationPlacementGrant,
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

        let source_url = format!("file://{}", dst_dir.display());
        let body = serde_json::to_vec(&serde_json::json!({
            "source_url": source_url,
        }))
        .map_err(|e| e.to_string())?;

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

        let statuses = format!("{restore_status}:{resume_status}");
        let evidence = super::blake3_content_id(
            "kiln.ch.vm-restore-resume.v1",
            &[plan.identity.as_str(), &plan.request.destination, &statuses],
        )?;
        Ok(super::super::wire::ProviderStepReply::Confirmed(evidence))
    }
}
