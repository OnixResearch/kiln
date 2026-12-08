//! `head_rv`-keyed read cache for loopback fleet projections.
//!
//! The coordinator stamps every read projection with an `ETag` of the form
//! `"rv-<head_rv>[-<digest>]"`: the resource version the projection was built
//! at plus a digest of its payload. The console polls these reads on a timer,
//! and between mutations every poll rebuilds the same projection. The cache
//! keeps the last decoded, validated projection as an immutable [`Arc`] under
//! its validator; the client revalidates it with `If-None-Match` and a `304`
//! reuses the shared value, so an unchanged fleet costs one empty round trip
//! instead of a body transfer, a JSON decode and a re-validation.

use std::sync::{Arc, Mutex, PoisonError};

/// One decoded projection and the validator it was served under.
#[derive(Debug)]
pub(in crate::fleet) struct Entry<T> {
    /// The full `ETag` header value, sent back as `If-None-Match`.
    pub(in crate::fleet) etag: String,
    /// The fleet resource version the projection was built at.
    pub(in crate::fleet) head_rv: u64,
    pub(in crate::fleet) value: Arc<T>,
}

impl<T> Clone for Entry<T> {
    fn clone(&self) -> Self {
        Self {
            etag: self.etag.clone(),
            head_rv: self.head_rv,
            value: Arc::clone(&self.value),
        }
    }
}

/// The most recent projection of one read route.
#[derive(Debug)]
pub(in crate::fleet) struct ProjectionCache<T> {
    slot: Mutex<Option<Entry<T>>>,
}

impl<T> Default for ProjectionCache<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
}

impl<T> ProjectionCache<T> {
    /// The cached projection, taken in one step so a concurrent store cannot
    /// pair one entry's validator with another entry's value.
    pub(in crate::fleet) fn current(&self) -> Option<Entry<T>> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Cache a freshly decoded projection and return it. A validator that
    /// carries no resource version is not a cache key: the value is returned
    /// uncached.
    pub(in crate::fleet) fn store(&self, etag: &str, value: T) -> Arc<T> {
        let value = Arc::new(value);
        if let Some(head_rv) = head_rv_of_etag(etag) {
            *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Entry {
                etag: etag.to_owned(),
                head_rv,
                value: Arc::clone(&value),
            });
        }
        value
    }
}

/// The resource version a fleet `ETag` (`"rv-<head_rv>"` or
/// `"rv-<head_rv>-<digest>"`, optionally weak) was built at.
pub(in crate::fleet) fn head_rv_of_etag(etag: &str) -> Option<u64> {
    let trimmed = etag.trim();
    let strong = trimmed.strip_prefix("W/").unwrap_or(trimmed);
    let inner = strong.strip_prefix('"')?.strip_suffix('"')?;
    let version = inner.strip_prefix("rv-")?;
    version.split('-').next()?.parse().ok()
}
