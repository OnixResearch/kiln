//! `bao-tree` checkpoint manifest construction and whole-directory verification.

fn parse_bao_hex_32(hex: &str, field: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err(format!(
            "guest_move_checkpoint: {field} must be 64 hex characters"
        ));
    }
    let mut out = [0u8; 32];
    for (dst, pair) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let decode_nibble = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            }
        };
        let Some(hi) = pair.first().copied().and_then(decode_nibble) else {
            return Err(format!(
                "guest_move_checkpoint: {field} contains invalid hex"
            ));
        };
        let Some(lo) = pair.get(1).copied().and_then(decode_nibble) else {
            return Err(format!(
                "guest_move_checkpoint: {field} contains invalid hex"
            ));
        };
        *dst = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(nibble: u8) -> char {
    match nibble & 0x0f {
        0..=9 => char::from(b'0' + (nibble & 0x0f)),
        v => char::from(b'a' + (v - 10)),
    }
}

fn bao_root_hex(hash: &bao_tree::blake3::Hash) -> String {
    let mut out = String::with_capacity(64);
    for &byte in hash.as_bytes() {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte));
    }
    out
}

pub(super) fn validate_bao_file_entry(
    entry: &super::BaoCheckpointFileEntry,
    max_bytes: u64,
) -> Result<(bao_tree::BaoTree, bao_tree::blake3::Hash), String> {
    super::guard::validate_rel_snapshot_path(&entry.rel_path)?;
    if entry.byte_len > max_bytes || entry.byte_len > super::MAX_CHECKPOINT_BYTES {
        return Err(format!(
            "guest_move_checkpoint: file '{}' byte_len {} exceeds max checkpoint limit",
            entry.rel_path, entry.byte_len
        ));
    }
    if entry.block_size_log > super::MAX_BAO_BLOCK_SIZE_LOG {
        return Err(format!(
            "guest_move_checkpoint: block_size_log {} exceeds limit {}",
            entry.block_size_log,
            super::MAX_BAO_BLOCK_SIZE_LOG
        ));
    }
    let root_bytes = parse_bao_hex_32(&entry.bao_root_hex, "bao_root_hex")?;
    let root = bao_tree::blake3::Hash::from(root_bytes);
    let tree = bao_tree::BaoTree::new(
        entry.byte_len,
        bao_tree::BlockSize::from_chunk_log(entry.block_size_log),
    );
    let outboard_size = tree.outboard_size();
    if outboard_size > super::MAX_BAO_OUTBOARD_BYTES {
        return Err(format!(
            "guest_move_checkpoint: bao outboard size {outboard_size} exceeds {}",
            super::MAX_BAO_OUTBOARD_BYTES
        ));
    }
    let expected_len = usize::try_from(outboard_size)
        .map_err(|_| "guest_move_checkpoint: bao outboard size overflows usize".to_owned())?;
    if entry.outboard_bytes.len() != expected_len {
        return Err(format!(
            "guest_move_checkpoint_tampered: truncated or malformed bao outboard for '{}' (expected {expected_len} bytes, got {})",
            entry.rel_path,
            entry.outboard_bytes.len()
        ));
    }
    Ok((tree, root))
}

fn build_bao_file_entry(
    rel_path: String,
    abs_path: &std::path::Path,
    byte_len: u64,
    block_size: bao_tree::BlockSize,
) -> Result<super::BaoCheckpointFileEntry, String> {
    let tree = bao_tree::BaoTree::new(byte_len, block_size);
    let outboard_size = tree.outboard_size();
    if outboard_size > super::MAX_BAO_OUTBOARD_BYTES {
        return Err(format!(
            "guest_move_checkpoint: bao outboard size {outboard_size} exceeds {}",
            super::MAX_BAO_OUTBOARD_BYTES
        ));
    }
    let outboard_len = usize::try_from(outboard_size)
        .map_err(|_| "guest_move_checkpoint: bao outboard size overflows usize".to_owned())?;
    let mut mem_outboard = bao_tree::io::outboard::PreOrderMemOutboard {
        root: bao_tree::blake3::Hash::from([0u8; 32]),
        tree,
        data: vec![0u8; outboard_len],
    };
    let file = std::fs::File::open(abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot open snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    let actual_len = file
        .metadata()
        .map_err(|e| {
            format!(
                "guest_move_checkpoint: cannot stat snapshot file {}: {e}",
                abs_path.display()
            )
        })?
        .len();
    if actual_len != byte_len {
        return Err(format!(
            "guest_move_checkpoint: snapshot file {} size changed ({actual_len} != {byte_len})",
            abs_path.display()
        ));
    }
    let root = bao_tree::io::sync::outboard(file, tree, &mut mem_outboard).map_err(|e| {
        format!("guest_move_checkpoint: failed generating bao outboard for '{rel_path}': {e}")
    })?;
    Ok(super::BaoCheckpointFileEntry {
        rel_path,
        byte_len,
        bao_root_hex: bao_root_hex(&root),
        block_size_log: super::BAO_CHECKPOINT_BLOCK_SIZE_LOG,
        outboard_bytes: mem_outboard.data,
    })
}

/// Generate a `bao-tree 0.17.0` verified checkpoint manifest for `snapshot_dir`,
/// preserving symlink refusal, path containment, `MAX_CHECKPOINT_BYTES`, and
/// canonical `GuestCheckpointReceipt` BLAKE3 digest verification.
pub fn build_bao_checkpoint_manifest(
    snapshot_dir: &std::path::Path,
    move_id: &kiln_types::ContentId,
    max_files: u64,
    max_bytes: u64,
) -> Result<super::BaoCheckpointManifest, String> {
    let max_files_usize = super::max_files_to_usize(max_files)?;
    let effective_max_bytes = max_bytes.min(super::MAX_CHECKPOINT_BYTES);
    let (checkpoint_digest, total_bytes, _) =
        super::scan::hash_snapshot_dir(snapshot_dir, max_files_usize, effective_max_bytes)?;

    let limits = super::scan::SnapshotLimits {
        max_files: max_files_usize,
        max_bytes: effective_max_bytes,
    };
    let (entries, _) = super::scan::collect_snapshot_entries(snapshot_dir, limits)?;
    let block_size = bao_tree::BlockSize::from_chunk_log(super::BAO_CHECKPOINT_BLOCK_SIZE_LOG);
    let mut files = Vec::with_capacity(entries.len());
    for entry in entries {
        files.push(build_bao_file_entry(
            entry.rel_path,
            &entry.abs_path,
            entry.byte_len,
            block_size,
        )?);
    }

    Ok(super::BaoCheckpointManifest {
        schema: super::BAO_CHECKPOINT_MANIFEST_SCHEMA.to_owned(),
        move_id: move_id.clone(),
        checkpoint_digest,
        total_bytes,
        files,
    })
}

/// Verify a [`BaoCheckpointManifest`](super::BaoCheckpointManifest) structure and check that
/// `snapshot_dir` matches every file's `bao-tree` root/outboard and the canonical checkpoint digest.
pub fn verify_bao_checkpoint_manifest(
    snapshot_dir: &std::path::Path,
    manifest: &super::BaoCheckpointManifest,
    max_files: u64,
    max_bytes: u64,
) -> Result<super::GuestCheckpointReceipt, String> {
    let max_files_usize = super::max_files_to_usize(max_files)?;
    if manifest.schema != super::BAO_CHECKPOINT_MANIFEST_SCHEMA {
        return Err(format!(
            "guest_move_checkpoint: invalid manifest schema '{}'",
            manifest.schema
        ));
    }
    let effective_max_bytes = max_bytes.min(super::MAX_CHECKPOINT_BYTES);
    if manifest.total_bytes > effective_max_bytes {
        return Err(format!(
            "guest_move_checkpoint: manifest total_bytes {} exceeds max {effective_max_bytes}",
            manifest.total_bytes
        ));
    }
    if manifest.files.is_empty() || manifest.files.len() > max_files_usize {
        return Err(format!(
            "guest_move_checkpoint: manifest file count {} out of bounds (1..={max_files})",
            manifest.files.len()
        ));
    }
    let mut manifest_sum: u64 = 0;
    for entry in &manifest.files {
        let _ = validate_bao_file_entry(entry, effective_max_bytes)?;
        manifest_sum = manifest_sum
            .checked_add(entry.byte_len)
            .ok_or_else(|| "guest_move_checkpoint: manifest byte sum overflow".to_owned())?;
    }
    if manifest_sum != manifest.total_bytes {
        return Err(format!(
            "guest_move_checkpoint_tampered: manifest total_bytes ({}) != sum of file lengths ({manifest_sum})",
            manifest.total_bytes
        ));
    }

    let (observed_digest, observed_bytes, observed_files) =
        super::scan::hash_snapshot_dir(snapshot_dir, max_files_usize, effective_max_bytes)?;
    if observed_digest != manifest.checkpoint_digest
        || observed_bytes != manifest.total_bytes
        || observed_files != manifest.files.len()
    {
        return Err(format!(
            "guest_move_checkpoint_tampered: snapshot directory digest/size mismatch (expected {}, observed {})",
            manifest.checkpoint_digest.as_str(),
            observed_digest.as_str()
        ));
    }

    Ok(super::GuestCheckpointReceipt {
        move_id: manifest.move_id.clone(),
        digest: observed_digest,
        total_bytes: observed_bytes,
        file_count: observed_files,
        source_dir: snapshot_dir.to_path_buf(),
    })
}
