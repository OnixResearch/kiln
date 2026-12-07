pub use super::disk::snap;
pub use super::disk::{StateLock, Store, owned_file};

pub(crate) fn hex_identity(value: &str) -> bool {
    super::disk::fs::hex_identity(value)
}

pub(crate) fn publish_retained(
    directory: &std::path::Path,
    id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    super::disk::fs::publish_retained(directory, id, bytes)
}

pub(crate) fn read_retained(
    directory: &std::path::Path,
    id: &str,
    length: usize,
    digest: &str,
) -> Result<Vec<u8>, String> {
    super::disk::fs::read_retained(directory, id, length, digest)
}

pub(crate) fn publish_retained_unsynced(
    directory: &std::path::Path,
    id: &str,
    bytes: &[u8],
) -> Result<(), String> {
    super::disk::fs::publish_retained_unsynced(directory, id, bytes)
}
