//! Bounded symlink-safe log tail reader restricted to a configured work dir.

use std::io::{Read, Seek};

pub(in super::super) fn read_bounded_tail_under(
    work_dir: &std::path::Path,
    path: &std::path::Path,
    max_bytes: usize,
) -> Option<String> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return None;
    }
    if path.parent() != Some(work_dir) {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let len = meta.len();
    let max_u64 = u64::try_from(max_bytes).ok()?;
    if len > max_u64 {
        let start = len.saturating_sub(max_u64);
        file.seek(std::io::SeekFrom::Start(start)).ok()?;
    }
    let mut buf = Vec::new();
    file.take(max_u64).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}
