//! Range-based `bao-tree` checkpoint file encoding and verified chunk decoding.

/// Encode and validate one byte range (`byte_start..byte_end`, rounded up to
/// 1 KiB `bao-tree` chunks) for a checkpoint file inside `snapshot_dir`.
pub fn encode_checkpoint_file_range(
    snapshot_dir: &std::path::Path,
    entry: &super::BaoCheckpointFileEntry,
    byte_start: u64,
    byte_end: u64,
) -> Result<Vec<u8>, String> {
    let (tree, root) = super::merkle::validate_bao_file_entry(entry, super::MAX_CHECKPOINT_BYTES)?;
    if byte_start > byte_end || byte_end > entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint: invalid byte range {byte_start}..{byte_end} for '{}' (len {})",
            entry.rel_path, entry.byte_len
        ));
    }
    let abs_path =
        super::guard::resolve_contained_snapshot_path(snapshot_dir, &entry.rel_path, false)?;
    let meta = std::fs::symlink_metadata(&abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot inspect snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "guest_move_checkpoint: snapshot file {} must be a regular file",
            abs_path.display()
        ));
    }
    if meta.len() != entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint_tampered: snapshot file '{}' length mismatch (expected {}, observed {})",
            entry.rel_path,
            entry.byte_len,
            meta.len()
        ));
    }
    if byte_start == byte_end {
        return Ok(Vec::new());
    }
    let file = std::fs::File::open(&abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot open snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    let chunk_ranges =
        bao_tree::io::round_up_to_chunks(&bao_tree::ByteRanges::from(byte_start..byte_end));
    let outboard_ref = bao_tree::io::outboard::PreOrderMemOutboard {
        root,
        tree,
        data: entry.outboard_bytes.as_slice(),
    };
    let mut encoded = Vec::new();
    bao_tree::io::sync::encode_ranges_validated(&file, &outboard_ref, &chunk_ranges, &mut encoded)
        .map_err(|e| {
            format!(
                "guest_move_checkpoint_tampered: bao range encode failed for '{}': {e}",
                entry.rel_path
            )
        })?;
    Ok(encoded)
}

fn open_verified_destination_file(
    dest_dir: &std::path::Path,
    rel_path: &str,
) -> Result<(std::path::PathBuf, std::fs::File), String> {
    let target = super::guard::resolve_contained_snapshot_path(dest_dir, rel_path, true)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "guest_move_transfer: cannot create destination subdir {}: {e}",
                parent.display()
            )
        })?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "guest_move_transfer: refusing symlink destination file {}",
            target.display()
        ));
    }
    let dst_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&target)
        .map_err(|e| {
            format!(
                "guest_move_transfer: cannot open destination file {}: {e}",
                target.display()
            )
        })?;
    Ok((target, dst_file))
}

/// Verify and write one `bao-tree`-encoded chunk range into `dest_dir/<rel_path>`,
/// preserving existing verified chunks for range-resumable transfers.
pub fn decode_and_verify_checkpoint_file_range(
    dest_dir: &std::path::Path,
    entry: &super::BaoCheckpointFileEntry,
    byte_start: u64,
    byte_end: u64,
    encoded_stream: &[u8],
) -> Result<(), String> {
    let (tree, root) = super::merkle::validate_bao_file_entry(entry, super::MAX_CHECKPOINT_BYTES)?;
    if byte_start > byte_end || byte_end > entry.byte_len {
        return Err(format!(
            "guest_move_checkpoint: invalid byte range {byte_start}..{byte_end} for '{}' (len {})",
            entry.rel_path, entry.byte_len
        ));
    }
    let (target, mut dst_file) = open_verified_destination_file(dest_dir, &entry.rel_path)?;

    if byte_start == byte_end {
        if !encoded_stream.is_empty() {
            return Err(
                "guest_move_checkpoint_tampered: non-empty bao stream for empty byte range".into(),
            );
        }
        dst_file.sync_all().map_err(|e| {
            format!(
                "guest_move_transfer: fsync failed on {}: {e}",
                target.display()
            )
        })?;
        return Ok(());
    }

    let chunk_ranges =
        bao_tree::io::round_up_to_chunks(&bao_tree::ByteRanges::from(byte_start..byte_end));
    let mut mem_outboard = bao_tree::io::outboard::PreOrderMemOutboard {
        root,
        tree,
        data: entry.outboard_bytes.clone(),
    };
    let mut cursor = std::io::Cursor::new(encoded_stream);
    bao_tree::io::sync::decode_ranges(&mut cursor, &chunk_ranges, &mut dst_file, &mut mem_outboard)
        .map_err(|e| {
            format!(
                "guest_move_checkpoint_tampered: bao chunk verification failed for '{}': {e}",
                entry.rel_path
            )
        })?;
    let expected_pos = u64::try_from(encoded_stream.len()).map_err(|_| {
        format!(
            "guest_move_checkpoint: bao stream length overflows u64 for '{}'",
            entry.rel_path
        )
    })?;
    if cursor.position() != expected_pos {
        return Err(format!(
            "guest_move_checkpoint_tampered: trailing unverified bytes in bao stream for '{}'",
            entry.rel_path
        ));
    }
    dst_file.sync_all().map_err(|e| {
        format!(
            "guest_move_transfer: fsync failed on {}: {e}",
            target.display()
        )
    })?;
    Ok(())
}
