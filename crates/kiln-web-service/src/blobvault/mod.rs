//! Explicit, immutable, content-verified shared cache policy and storage.
// r[impl kiln.web.developer_loop.cache]

mod init;
mod model;
mod ops;
mod policy;
#[cfg(test)]
mod tests;

pub use self::init::CacheStore;
pub use self::model::{
    CacheEntry, CacheEnvelope, CacheFile, CacheKey, CacheObservation, CacheProfile, CacheProject,
    CacheRestore, PublishPhase, RestoreOutcome, WorkerCacheProfile,
};
pub use self::policy::{hex, safe_path};

pub const MAX_POLICY_BYTES: usize = 262_144;
pub const MAX_ENTRY_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FILES: usize = 4096;
pub(super) const MAX_ENTRIES: usize = 100_000;
pub(super) const MAX_AGE_SECONDS: u64 = 365 * 24 * 60 * 60;
