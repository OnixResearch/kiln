//! Bounded LRU cache retaining recent host pressure readings per machine.

fn hash_machine_label(label: &str) -> u64 {
    let digest = blake3::hash(label.as_bytes());
    let Some(prefix) = digest.as_bytes().get(..8) else {
        return 0;
    };
    let Ok(bytes) = <[u8; 8]>::try_from(prefix) else {
        return 0;
    };
    u64::from_le_bytes(bytes)
}

type PressureCacheInner =
    bounded_cache::Cache<String, kiln_adapter_herdr::HostPressure, fn(&String) -> u64>;

/// Bounded LRU cache retaining recent [`kiln_adapter_herdr::HostPressure`] samples per machine.
pub struct PressureCache {
    inner: Option<PressureCacheInner>,
    capacity: u32,
}

impl std::fmt::Debug for PressureCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PressureCache")
            .field("capacity", &self.capacity)
            .field("len", &self.len())
            .finish()
    }
}

impl Default for PressureCache {
    fn default() -> Self {
        Self::with_capacity(super::limits::MAX_CACHED_HOST_PRESSURES).unwrap_or(Self {
            inner: None,
            capacity: 0,
        })
    }
}

impl PressureCache {
    /// Construct a bounded pressure cache with explicit entry `capacity`.
    ///
    /// # Errors
    /// Returns a diagnostic if retention bounds or shard sizing are invalid.
    pub fn with_capacity(capacity: u32) -> Result<Self, String> {
        Self::with_bounds(
            capacity,
            super::limits::PRESSURE_CACHE_MIN_ITEMS_PER_SHARD,
            super::limits::PRESSURE_CACHE_SHARDS,
        )
    }

    pub(super) fn with_bounds(
        capacity: u32,
        min_items_per_shard: u32,
        target_shard_count: u32,
    ) -> Result<Self, String> {
        let high =
            bounded_cache_core::Proportion::new(super::limits::PRESSURE_CACHE_HIGH_WATERMARK_PCT)
                .map_err(|error| format!("invalid pressure cache high watermark: {error}"))?;
        let low =
            bounded_cache_core::Proportion::new(super::limits::PRESSURE_CACHE_LOW_WATERMARK_PCT)
                .map_err(|error| format!("invalid pressure cache low watermark: {error}"))?;
        let watermarks = bounded_cache_core::Watermarks::new(high, low)
            .map_err(|error| format!("invalid pressure cache watermarks: {error}"))?;
        let bounds = bounded_cache_core::RetentionBounds::new(
            bounded_cache_core::Capacity::new(capacity),
            bounded_cache_core::PromotionThreshold::STRICT_LRU,
            watermarks,
        );
        let hasher: fn(&String) -> u64 = |label| hash_machine_label(label.as_str());
        let cache =
            bounded_cache::Cache::new(bounds, min_items_per_shard, target_shard_count, hasher)
                .map_err(|error| format!("cannot allocate bounded pressure cache: {error}"))?;
        Ok(Self {
            inner: Some(cache),
            capacity,
        })
    }

    /// Insert or refresh a machine's pressure sample, evicting LRU if full.
    pub fn insert(&self, machine: String, pressure: kiln_adapter_herdr::HostPressure) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|cache| cache.insert(machine, pressure))
    }

    /// Look up the latest cached pressure sample for `machine`.
    #[must_use]
    pub fn get(&self, machine: &str) -> Option<kiln_adapter_herdr::HostPressure> {
        let key = machine.to_owned();
        self.inner
            .as_ref()
            .and_then(|cache| cache.lookup(&key).ok().flatten())
    }

    /// Remove `machine` from the cache.
    pub fn remove(&self, machine: &str) -> bool {
        let key = machine.to_owned();
        self.inner.as_ref().is_some_and(|cache| cache.remove(&key))
    }

    /// Current number of cached entries.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.inner.as_ref().map_or(0, |cache| {
            cache.policies().into_iter().fold(0_u64, |acc, policy| {
                acc.saturating_add(u64::from(policy.active))
            })
        })
    }

    /// Whether the cache holds zero entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Configured maximum entry capacity.
    #[must_use]
    pub const fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Force-evict all cached entries.
    pub fn clear(&self) {
        if let Some(cache) = &self.inner {
            let _trimmed = cache.trim(true);
        }
    }

    /// Return fresh readings for `labels`, evicting stale entries older than `stale_ttl_ms`.
    #[must_use]
    pub fn snapshot_fresh(
        &self,
        labels: &[&str],
        now_ms: u64,
        stale_ttl_ms: u64,
    ) -> std::collections::BTreeMap<String, kiln_adapter_herdr::HostPressure> {
        let mut entries = Vec::with_capacity(labels.len());
        for label in labels {
            if let Some(reading) = self.get(label) {
                if now_ms.saturating_sub(reading.observed_at_ms) <= stale_ttl_ms {
                    entries.push(((*label).to_owned(), reading));
                } else {
                    let _removed = self.remove(label);
                }
            }
        }
        entries.into_iter().collect()
    }
}
