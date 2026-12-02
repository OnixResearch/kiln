//! Atomic staging and resumable `bao-tree` checkpoint directory transfer.

fn validate_transfer_manifest(
    manifest: &super::BaoCheckpointManifest,
    bounds: super::BaoTransferBounds,
) -> Result<u64, String> {
    if bounds.chunk_window_bytes == 0 {
        return Err("guest_move_transfer: chunk_window_bytes must be >= 1".into());
    }
    if manifest.schema != super::BAO_CHECKPOINT_MANIFEST_SCHEMA {
        return Err(format!(
            "guest_move_checkpoint: invalid manifest schema '{}'",
            manifest.schema
        ));
    }
    let effective_max_bytes = bounds.max_bytes.min(super::MAX_CHECKPOINT_BYTES);
    if manifest.total_bytes > effective_max_bytes {
        return Err(format!(
            "guest_move_transfer: checkpoint total_bytes {} exceeds max {effective_max_bytes}",
            manifest.total_bytes
        ));
    }
    let max_files_usize = super::max_files_to_usize(bounds.max_files)?;
    if manifest.files.is_empty() || manifest.files.len() > max_files_usize {
        return Err(format!(
            "guest_move_transfer: manifest file count {} out of bounds (1..={})",
            manifest.files.len(),
            bounds.max_files
        ));
    }
    Ok(effective_max_bytes)
}

fn copy_manifest_to_stage(
    src_dir: &std::path::Path,
    stage_dir: &std::path::Path,
    manifest: &super::BaoCheckpointManifest,
    bounds: super::BaoTransferBounds,
    effective_max_bytes: u64,
) -> Result<(), String> {
    for entry in &manifest.files {
        let _ = super::merkle::validate_bao_file_entry(entry, effective_max_bytes)?;
        if entry.byte_len == 0 {
            super::chunks::decode_and_verify_checkpoint_file_range(stage_dir, entry, 0, 0, &[])?;
            continue;
        }
        let mut offset: u64 = 0;
        while offset < entry.byte_len {
            let end = offset
                .saturating_add(bounds.chunk_window_bytes)
                .min(entry.byte_len);
            let encoded = super::chunks::encode_checkpoint_file_range(src_dir, entry, offset, end)?;
            super::chunks::decode_and_verify_checkpoint_file_range(
                stage_dir, entry, offset, end, &encoded,
            )?;
            offset = end;
        }
    }
    Ok(())
}

fn publish_staged_checkpoint(
    stage_dir: &std::path::Path,
    dst_dir: &std::path::Path,
    mut receipt: super::GuestCheckpointReceipt,
) -> Result<super::GuestCheckpointReceipt, String> {
    if let Ok(meta) = std::fs::symlink_metadata(dst_dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "guest_move_transfer: refusing to replace symlink at {}",
                dst_dir.display()
            ));
        }
        std::fs::remove_dir_all(dst_dir).map_err(|e| {
            format!(
                "guest_move_transfer: cannot remove stale destination dir {}: {e}",
                dst_dir.display()
            )
        })?;
    }
    std::fs::rename(stage_dir, dst_dir).map_err(|e| {
        format!(
            "guest_move_transfer: cannot atomically publish {} -> {}: {e}",
            stage_dir.display(),
            dst_dir.display()
        )
    })?;
    receipt.source_dir = dst_dir.to_path_buf();
    Ok(receipt)
}

/// Transfer a checkpoint directory into `<dest_root>/<move_id>` atomically using
/// range-resumable `bao-tree 0.17.0` verified chunk streaming, failing closed on any
/// tampered chunk, truncated outboard, symlink, path escape, or digest mismatch.
pub fn transfer_checkpoint_resumable_bao(
    src_dir: &std::path::Path,
    dest_root: &std::path::Path,
    manifest: &super::BaoCheckpointManifest,
    bounds: super::BaoTransferBounds,
) -> Result<super::GuestCheckpointReceipt, String> {
    let effective_max_bytes = validate_transfer_manifest(manifest, bounds)?;
    let move_id = manifest.move_id.as_str();
    let dst_dir = super::guard::safe_move_subdir(dest_root, move_id)?;
    std::fs::create_dir_all(dest_root).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create destination snapshot root {}: {e}",
            dest_root.display()
        )
    })?;

    let seq = super::STAGE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stage_name = format!(".{move_id}.stage.{}.{seq}", std::process::id());
    let stage_dir = dest_root.join(&stage_name);
    std::fs::create_dir_all(&stage_dir).map_err(|e| {
        format!(
            "guest_move_transfer: cannot create staging dir {}: {e}",
            stage_dir.display()
        )
    })?;

    let transfer_result =
        copy_manifest_to_stage(src_dir, &stage_dir, manifest, bounds, effective_max_bytes)
            .and_then(|()| {
                super::merkle::verify_bao_checkpoint_manifest(
                    &stage_dir,
                    manifest,
                    bounds.max_files,
                    effective_max_bytes,
                )
            })
            .and_then(|receipt| publish_staged_checkpoint(&stage_dir, &dst_dir, receipt));

    if let Err(err) = transfer_result {
        if let Err(cleanup_err) = std::fs::remove_dir_all(&stage_dir) {
            return Err(format!("{err} (staging cleanup failed: {cleanup_err})"));
        }
        return Err(err);
    }
    transfer_result
}
