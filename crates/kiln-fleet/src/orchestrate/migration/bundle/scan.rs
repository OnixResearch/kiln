//! Iterative bounded snapshot directory traversal and deterministic BLAKE3 hashing.

use std::io::Read;

#[derive(Clone, Copy, Debug)]
pub(super) struct SnapshotLimits {
    pub(super) max_files: usize,
    pub(super) max_bytes: u64,
}

#[derive(Clone, Debug)]
pub(super) struct SnapshotEntry {
    pub(super) rel_path: String,
    pub(super) abs_path: std::path::PathBuf,
    pub(super) byte_len: u64,
}

struct WalkAccum<'a> {
    root: &'a std::path::Path,
    limits: SnapshotLimits,
    stack: Vec<(std::path::PathBuf, String, usize)>,
    out: Vec<SnapshotEntry>,
    total_bytes: u64,
}

fn read_dir_children(
    current: &std::path::Path,
    max_entries: usize,
) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let mut entries = Vec::with_capacity(max_entries.min(64));
    for entry in std::fs::read_dir(current)
        .map_err(|e| format!("cannot read snapshot dir {}: {e}", current.display()))?
    {
        let entry = entry.map_err(|e| format!("cannot read snapshot dir entry: {e}"))?;
        let file_name = entry.file_name();
        let leaf = file_name
            .to_str()
            .ok_or_else(|| "guest_move_checkpoint: non-UTF-8 snapshot filename".to_owned())?;
        if leaf.is_empty()
            || leaf == "."
            || leaf == ".."
            || leaf.contains('/')
            || leaf.contains('\\')
            || leaf.chars().any(char::is_control)
        {
            return Err(format!(
                "guest_move_checkpoint: invalid snapshot entry name '{leaf}'"
            ));
        }
        if entries.len() >= max_entries {
            return Err(format!(
                "guest_move_checkpoint: snapshot directory entry count exceeds limit {max_entries}"
            ));
        }
        entries.push((leaf.to_owned(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn classify_snapshot_child(
    rel: String,
    abs_path: std::path::PathBuf,
    depth: usize,
    accum: &mut WalkAccum<'_>,
) -> Result<(), String> {
    if !abs_path.starts_with(accum.root) {
        return Err("guest_move_checkpoint: snapshot entry escaped root directory".into());
    }
    let meta = std::fs::symlink_metadata(&abs_path)
        .map_err(|e| format!("cannot inspect snapshot entry {}: {e}", abs_path.display()))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        return Err(format!(
            "guest_move_checkpoint: symlink refused inside snapshot directory: {}",
            abs_path.display()
        ));
    }
    if ft.is_dir() {
        let next_depth = depth.saturating_add(1);
        if next_depth > super::MAX_CH_SNAPSHOT_DEPTH {
            return Err("guest_move_checkpoint: snapshot directory nesting exceeds limit".into());
        }
        if accum.stack.len() >= super::MAX_CH_SNAPSHOT_DIRS {
            return Err("guest_move_checkpoint: snapshot subdirectory count exceeds limit".into());
        }
        accum.stack.push((abs_path, rel, next_depth));
    } else if ft.is_file() {
        if accum.out.len() >= accum.limits.max_files {
            return Err(format!(
                "guest_move_checkpoint: snapshot file count exceeds limit {}",
                accum.limits.max_files
            ));
        }
        let len = meta.len();
        accum.total_bytes = accum
            .total_bytes
            .checked_add(len)
            .ok_or_else(|| "guest_move_checkpoint: snapshot total byte size overflow".to_owned())?;
        if accum.total_bytes > accum.limits.max_bytes {
            return Err(format!(
                "guest_move_checkpoint: snapshot size {} exceeds max {} bytes",
                accum.total_bytes, accum.limits.max_bytes
            ));
        }
        accum.out.push(SnapshotEntry {
            rel_path: rel,
            abs_path,
            byte_len: len,
        });
    } else {
        return Err(format!(
            "guest_move_checkpoint: non-regular file refused in snapshot directory: {}",
            abs_path.display()
        ));
    }
    Ok(())
}

pub(super) fn collect_snapshot_entries(
    root: &std::path::Path,
    limits: SnapshotLimits,
) -> Result<(Vec<SnapshotEntry>, u64), String> {
    let max_dir_entries = limits.max_files.saturating_add(super::MAX_CH_SNAPSHOT_DIRS);
    let mut accum = WalkAccum {
        root,
        limits,
        stack: Vec::with_capacity(super::MAX_CH_SNAPSHOT_DIRS),
        out: Vec::with_capacity(limits.max_files.min(64)),
        total_bytes: 0,
    };
    accum.stack.push((root.to_path_buf(), String::new(), 0));

    while let Some((current, rel_prefix, depth)) = accum.stack.pop() {
        if depth > super::MAX_CH_SNAPSHOT_DEPTH {
            return Err("guest_move_checkpoint: snapshot directory nesting exceeds limit".into());
        }
        let children = read_dir_children(&current, max_dir_entries)?;
        for (leaf, abs_path) in children {
            let rel = if rel_prefix.is_empty() {
                leaf
            } else {
                format!("{rel_prefix}/{leaf}")
            };
            classify_snapshot_child(rel, abs_path, depth, &mut accum)?;
        }
    }

    accum.out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok((accum.out, accum.total_bytes))
}

fn hash_snapshot_file(
    entry: &SnapshotEntry,
    max_bytes: u64,
    buf: &mut [u8],
    hasher: &mut blake3::Hasher,
    hashed_total: &mut u64,
) -> Result<(), String> {
    let rel_path = &entry.rel_path;
    let abs_path = &entry.abs_path;
    let expected_len = entry.byte_len;
    hasher.update(&(rel_path.len() as u64).to_be_bytes());
    hasher.update(rel_path.as_bytes());
    hasher.update(&expected_len.to_be_bytes());

    let mut file = std::fs::File::open(abs_path).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot open snapshot file {}: {e}",
            abs_path.display()
        )
    })?;
    let mut read_file: u64 = 0;
    loop {
        let n = file.read(buf).map_err(|e| {
            format!(
                "guest_move_checkpoint: read error on {}: {e}",
                abs_path.display()
            )
        })?;
        if n == 0 {
            break;
        }
        let slice = buf
            .get(..n)
            .ok_or_else(|| "guest_move_checkpoint: read length exceeded buffer".to_owned())?;
        read_file = read_file.checked_add(n as u64).ok_or_else(|| {
            "guest_move_checkpoint: file length overflow while hashing".to_owned()
        })?;
        *hashed_total = hashed_total
            .checked_add(n as u64)
            .ok_or_else(|| "guest_move_checkpoint: total byte overflow while hashing".to_owned())?;
        if *hashed_total > max_bytes {
            return Err(format!(
                "guest_move_checkpoint: snapshot size exceeded max {max_bytes} bytes while hashing"
            ));
        }
        hasher.update(slice);
    }
    if read_file != expected_len {
        return Err(format!(
            "guest_move_checkpoint: snapshot file {} size changed while hashing ({read_file} != {expected_len})",
            abs_path.display()
        ));
    }
    Ok(())
}

pub(in crate::orchestrate::migration) fn hash_snapshot_dir(
    dir: &std::path::Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(kiln_types::ContentId, u64, usize), String> {
    let dir_meta = std::fs::symlink_metadata(dir).map_err(|e| {
        format!(
            "guest_move_checkpoint: missing snapshot dir {}: {e}",
            dir.display()
        )
    })?;
    if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
        return Err(format!(
            "guest_move_checkpoint: snapshot path {} must be a regular directory",
            dir.display()
        ));
    }

    let limits = SnapshotLimits {
        max_files,
        max_bytes,
    };
    let (entries, _) = collect_snapshot_entries(dir, limits)?;
    if entries.is_empty() {
        return Err(format!(
            "guest_move_checkpoint: snapshot directory {} contains no files",
            dir.display()
        ));
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(super::CHECKPOINT_DIGEST_DOMAIN);
    let mut buf = vec![0u8; super::SNAPSHOT_IO_CHUNK_BYTES];
    let mut hashed_total: u64 = 0;

    for entry in &entries {
        hash_snapshot_file(entry, max_bytes, &mut buf, &mut hasher, &mut hashed_total)?;
    }

    let digest = kiln_types::ContentId::from_blake3_hex(hasher.finalize().to_hex().as_str())
        .map_err(|e| format!("guest_move_checkpoint: invalid blake3 digest: {e:?}"))?;
    Ok((digest, hashed_total, entries.len()))
}
