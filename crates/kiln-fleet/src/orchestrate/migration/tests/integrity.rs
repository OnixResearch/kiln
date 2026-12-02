//! `bao-tree` checkpoint manifest, resumable range transfer, and tamper-resistance tests.

const MAX_TEST_SNAPSHOT_FILES: u64 = 256;

fn assert_mid_file_resume(
    base_dir: &std::path::Path,
    src_snap: &std::path::Path,
    manifest: &super::super::BaoCheckpointManifest,
    expected_mem: &[u8],
) -> Result<(), String> {
    let partial_dir = base_dir.join("partial");
    std::fs::create_dir_all(&partial_dir).map_err(|e| e.to_string())?;
    let mem_entry = manifest
        .files
        .iter()
        .find(|f| f.rel_path == "memory-ranges")
        .ok_or_else(|| "missing memory-ranges entry".to_owned())?;
    let first_half = super::super::encode_checkpoint_file_range(src_snap, mem_entry, 0, 3_000)?;
    super::super::decode_and_verify_checkpoint_file_range(
        &partial_dir,
        mem_entry,
        0,
        3_000,
        &first_half,
    )?;
    let second_half =
        super::super::encode_checkpoint_file_range(src_snap, mem_entry, 3_000, mem_entry.byte_len)?;
    super::super::decode_and_verify_checkpoint_file_range(
        &partial_dir,
        mem_entry,
        3_000,
        mem_entry.byte_len,
        &second_half,
    )?;
    assert_eq!(
        std::fs::read(partial_dir.join("memory-ranges")).map_err(|e| e.to_string())?,
        expected_mem
    );
    Ok(())
}

#[test]
fn bao_checkpoint_manifest_and_resumable_range_transfer_roundtrip() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let move_id = super::id('e');
    let src_snap = dir.path().join("src").join(move_id.as_str());
    let dst_root = dir.path().join("dst");
    std::fs::create_dir_all(src_snap.join("nested")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dst_root).map_err(|e| e.to_string())?;

    let mem_bytes: Vec<u8> = (0..9_500_usize)
        .map(|idx| u8::try_from((idx * 31 + 7) % 251).unwrap_or(0))
        .collect();
    let state_bytes = br#"{"vcpus":2,"memory_mib":1024}"#;
    std::fs::write(src_snap.join("memory-ranges"), &mem_bytes).map_err(|e| e.to_string())?;
    std::fs::write(src_snap.join("nested").join("state.json"), state_bytes)
        .map_err(|e| e.to_string())?;
    std::fs::write(src_snap.join("empty.marker"), b"").map_err(|e| e.to_string())?;

    let manifest = super::super::build_bao_checkpoint_manifest(
        &src_snap,
        &move_id,
        MAX_TEST_SNAPSHOT_FILES,
        super::super::MAX_CHECKPOINT_BYTES,
    )?;
    assert_eq!(
        manifest.schema,
        super::super::BAO_CHECKPOINT_MANIFEST_SCHEMA
    );
    assert_eq!(manifest.move_id, move_id);
    assert_eq!(manifest.files.len(), 3);
    assert_eq!(
        manifest.total_bytes,
        u64::try_from(mem_bytes.len() + state_bytes.len()).map_err(|e| e.to_string())?
    );

    let encoded_manifest = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let decoded_manifest: super::super::BaoCheckpointManifest =
        serde_json::from_slice(&encoded_manifest).map_err(|e| e.to_string())?;
    assert_eq!(decoded_manifest, manifest);

    let bounds = super::super::BaoTransferBounds {
        chunk_window_bytes: 2_500,
        max_files: MAX_TEST_SNAPSHOT_FILES,
        max_bytes: super::super::MAX_CHECKPOINT_BYTES,
    };
    let receipt = super::super::transfer_checkpoint_resumable_bao(
        &src_snap,
        &dst_root,
        &decoded_manifest,
        bounds,
    )?;
    assert_eq!(receipt.move_id, move_id);
    assert_eq!(receipt.digest, manifest.checkpoint_digest);
    assert_eq!(receipt.total_bytes, manifest.total_bytes);
    assert_eq!(receipt.file_count, 3);

    let dst_snap = dst_root.join(move_id.as_str());
    assert_eq!(
        std::fs::read(dst_snap.join("memory-ranges")).map_err(|e| e.to_string())?,
        mem_bytes
    );
    assert_eq!(
        std::fs::read(dst_snap.join("nested").join("state.json")).map_err(|e| e.to_string())?,
        state_bytes
    );
    assert!(
        std::fs::read(dst_snap.join("empty.marker"))
            .map_err(|e| e.to_string())?
            .is_empty()
    );

    assert_mid_file_resume(dir.path(), &src_snap, &manifest, &mem_bytes)
}

fn assert_tamper_and_truncation_rejected(
    base_dir: &std::path::Path,
    src_snap: &std::path::Path,
    mem_entry: &super::super::BaoCheckpointFileEntry,
) -> Result<(), String> {
    let mut tampered_stream =
        super::super::encode_checkpoint_file_range(src_snap, mem_entry, 0, mem_entry.byte_len)?;
    if let Some(last_byte) = tampered_stream.last_mut() {
        *last_byte ^= 0xFF;
    }
    let tamper_dir = base_dir.join("tampered-dst");
    std::fs::create_dir_all(&tamper_dir).map_err(|e| e.to_string())?;
    let tamper_err = super::super::decode_and_verify_checkpoint_file_range(
        &tamper_dir,
        mem_entry,
        0,
        mem_entry.byte_len,
        &tampered_stream,
    )
    .err()
    .ok_or_else(|| "expected tampered bao chunk rejection".to_owned())?;
    assert!(
        tamper_err.contains("guest_move_checkpoint_tampered"),
        "{tamper_err}"
    );

    let mut truncated_entry = mem_entry.clone();
    truncated_entry
        .outboard_bytes
        .truncate(mem_entry.outboard_bytes.len().saturating_sub(17));
    let trunc_err = super::super::encode_checkpoint_file_range(
        src_snap,
        &truncated_entry,
        0,
        mem_entry.byte_len,
    )
    .err()
    .ok_or_else(|| "expected truncated outboard rejection".to_owned())?;
    assert!(
        trunc_err.contains("guest_move_checkpoint_tampered"),
        "{trunc_err}"
    );
    Ok(())
}

#[cfg(unix)]
fn assert_symlink_and_traversal_rejected(
    base_dir: &std::path::Path,
    src_snap: &std::path::Path,
    move_id: &kiln_types::ContentId,
    mem_entry: &super::super::BaoCheckpointFileEntry,
) -> Result<(), String> {
    let outside = base_dir.join("outside-secret");
    std::fs::write(&outside, b"secret").map_err(|e| e.to_string())?;
    let symlink_snap = base_dir.join("symlink-src").join(move_id.as_str());
    std::fs::create_dir_all(&symlink_snap).map_err(|e| e.to_string())?;
    std::os::unix::fs::symlink(&outside, symlink_snap.join("escape.bin"))
        .map_err(|e| e.to_string())?;
    let sym_err = super::super::build_bao_checkpoint_manifest(
        &symlink_snap,
        move_id,
        MAX_TEST_SNAPSHOT_FILES,
        super::super::MAX_CHECKPOINT_BYTES,
    )
    .err()
    .ok_or_else(|| "expected symlink refusal".to_owned())?;
    assert!(sym_err.contains("symlink refused"), "{sym_err}");

    let mut escape_entry = mem_entry.clone();
    escape_entry.rel_path = "../escape.bin".into();
    let escape_err =
        super::super::encode_checkpoint_file_range(src_snap, &escape_entry, 0, mem_entry.byte_len)
            .err()
            .ok_or_else(|| "expected path traversal refusal".to_owned())?;
    assert!(
        escape_err.contains("refusing unsafe relative snapshot path"),
        "{escape_err}"
    );
    Ok(())
}

#[test]
fn bao_checkpoint_rejects_tampered_chunk_truncated_outboard_oversized_and_symlink_escape()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let move_id = super::id('f');
    let src_snap = dir.path().join("src").join(move_id.as_str());
    let dst_root = dir.path().join("dst");
    std::fs::create_dir_all(&src_snap).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dst_root).map_err(|e| e.to_string())?;

    let mem_bytes = vec![0xA5u8; 4_500];
    std::fs::write(src_snap.join("memory-ranges"), &mem_bytes).map_err(|e| e.to_string())?;

    let manifest = super::super::build_bao_checkpoint_manifest(
        &src_snap,
        &move_id,
        MAX_TEST_SNAPSHOT_FILES,
        super::super::MAX_CHECKPOINT_BYTES,
    )?;
    let mem_entry = manifest
        .files
        .first()
        .ok_or_else(|| "missing memory-ranges entry".to_owned())?;
    assert!(
        !mem_entry.outboard_bytes.is_empty(),
        "multi-chunk file must produce non-empty bao outboard"
    );

    assert_tamper_and_truncation_rejected(dir.path(), &src_snap, mem_entry)?;

    let oversize_err = super::super::build_bao_checkpoint_manifest(&src_snap, &move_id, 16, 1_024)
        .err()
        .ok_or_else(|| "expected oversized checkpoint rejection".to_owned())?;
    assert!(
        oversize_err.contains("exceeds max"),
        "unexpected oversize error: {oversize_err}"
    );

    #[cfg(unix)]
    assert_symlink_and_traversal_rejected(dir.path(), &src_snap, &move_id, mem_entry)?;

    Ok(())
}
