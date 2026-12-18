//! Standard-library sharded shell for bounded concurrent cache retention.
//!
//! The shell owns:
//!
//! - shard routing and per-shard synchronization;
//! - pre-allocated node arenas and free lists (zero hot-path allocation);
//! - deferred drop: payload releases happen strictly after the guard
//!   releases, per the plans produced by `bounded-cache-core`;
//! - optional watermark-trimming cycles.
//!
//! All retention decisions come from the pure core. The shell never decides
//! policy and never reads a clock to choose an eviction target.
//!
//! # Claim boundary
//!
//! The shell enforces the core's retention policy over supplied bounds. It
//! does not prove payload correctness, cache-freshness, throughput, or
//! key-distribution quality.
#![deny(missing_docs)]
// Slot, bucket, and shard indices are bounded u32 values by construction, so
// the widening casts used for masking and indexing cannot truncate.
#![allow(clippy::cast_possible_truncation)]

use std::sync::Mutex;

use bounded_cache_core::{
    Capacity, FreeState, LruLinks, LruState, Promotion, RetentionBounds, RetentionCore,
    find_and_unlink, link_head, mix_hash, plan_shards,
};

mod error;

pub use error::{LookupError, PlaceError};

/// The smallest bucket count a shard builds, to keep lookups short.
const MIN_BUCKETS: usize = 8;

/// The largest bucket count a shard builds.
const MAX_BUCKETS: usize = 1 << 30;

/// One node slot in a shard arena.
///
/// The shell stores hash, key, and value inline. Keys and values move into
/// the slot; nothing allocates on the retention hot path.
#[derive(Debug)]
struct Node<K, V> {
    hash: u64,
    key: Option<K>,
    value: Option<V>,
}

impl<K, V> Node<K, V> {
    fn empty() -> Self {
        Self {
            hash: 0,
            key: None,
            value: None,
        }
    }
}

/// A small inline buffer that defers payload drops until after unlock.
///
/// The buffer never allocates. At most one payload can be evicted or removed
/// by a single synchronized operation, so capacity one is sufficient and
/// honest.
struct DeferredDrop<T> {
    items: [Option<T>; 1],
}

impl<T> DeferredDrop<T> {
    fn new() -> Self {
        Self {
            items: core::array::from_fn(|_| None),
        }
    }

    fn push(&mut self, item: T) {
        match &mut self.items[0] {
            slot @ None => *slot = Some(item),
            Some(_) => panic!("deferred drop capacity exceeded"),
        }
    }
}

/// The per-shard state under one lock.
struct ShardInner<K, V> {
    core: RetentionCore,
    nodes: Vec<Node<K, V>>,
    buckets: Vec<Option<u32>>,
    hash_next: Vec<Option<u32>>,
    free_next: Vec<Option<u32>>,
    free: FreeState,
    lru: LruState,
    lru_links: Vec<LruLinks>,
    last_promoted: Vec<u64>,
    generation: u64,
    active: u32,
    bucket_mask: usize,
}

impl<K, V> ShardInner<K, V> {
    fn bucket(&self, hash: u64) -> usize {
        (hash as usize) & self.bucket_mask
    }

    fn scan(&self, hash: u64, key: &K) -> Option<u32>
    where
        K: PartialEq,
    {
        let mut current = self.buckets[self.bucket(hash)];
        while let Some(index) = current {
            let node = &self.nodes[index as usize];
            if node.hash == hash && node.key.as_ref().is_some_and(|candidate| candidate == key) {
                return Some(index);
            }
            current = self.hash_next[index as usize];
        }
        None
    }

    fn free_pop(&mut self) -> Option<u32> {
        self.free
            .pop(&mut self.free_next)
            .expect("free list head is in range")
    }

    fn free_push(&mut self, index: u32) {
        self.free
            .push(index, &mut self.free_next)
            .expect("free list index is in range");
    }

    fn lru_unlink(&mut self, index: u32) {
        self.lru
            .unlink(index, &mut self.lru_links)
            .expect("linked node index is in range");
    }

    fn lru_push_mru(&mut self, index: u32) {
        self.lru
            .push_mru(
                index,
                &mut self.lru_links,
                &mut self.last_promoted,
                &mut self.generation,
            )
            .expect("node index is in range");
    }

    fn link_node(&mut self, bucket: usize, index: u32) {
        link_head(&mut self.buckets, bucket, index, &mut self.hash_next)
            .expect("bucket and node indices are in range");
    }

    fn unlink_from_bucket(&mut self, bucket: usize, index: u32) -> bool {
        find_and_unlink(&mut self.buckets, bucket, index, &mut self.hash_next)
            .expect("bucket indices are in range")
    }

    /// Applies the core promotion decision when the node is not MRU head.
    fn maybe_promote(&mut self, index: u32) {
        let is_head = self.lru.head() == Some(index);
        let should_promote = self
            .core
            .promotion(self.generation, self.last_promoted[index as usize])
            == Promotion::Promote;
        if !is_head && should_promote {
            self.lru_unlink(index);
            self.lru_push_mru(index);
        }
    }

    fn take_value(&mut self, index: u32) -> Option<V> {
        self.nodes[index as usize].value.take()
    }

    fn take_key(&mut self, index: u32) -> Option<K> {
        self.nodes[index as usize].key.take()
    }
}

/// A bounded concurrent cache.
///
/// `K` must be comparable and cloneable for lookups. `V` must be cloneable so
/// lookups can hand values out after the guard releases.
pub struct Cache<K, V, H> {
    shards: Vec<Mutex<ShardInner<K, V>>>,
    shard_mask: u64,
    hasher: H,
    shard_count: u32,
}

/// A read-only policy snapshot for telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicySnapshot {
    /// The per-shard capacity.
    pub capacity: u32,
    /// The active entry count.
    pub active: u32,
    /// The precomputed promotion age threshold.
    pub threshold_age: u64,
    /// The high watermark in entries.
    pub high_watermark_entries: u32,
    /// The low watermark in entries.
    pub low_watermark_entries: u32,
}

impl<K, V, H> Cache<K, V, H>
where
    K: PartialEq + Send + Sync,
    V: Send,
    H: Fn(&K) -> u64 + Send + Sync,
{
    /// Builds a cache from explicit bounds and a hasher.
    ///
    /// The shard plan is computed by the core from explicit sizing inputs.
    ///
    /// # Errors
    ///
    /// Returns `PlaceError::InvalidBounds` when a sizing input is invalid.
    pub fn new(
        bounds: RetentionBounds,
        min_items_per_shard: u32,
        target_shard_count: u32,
        hasher: H,
    ) -> Result<Self, PlaceError> {
        let sizing = plan_shards(
            bounds.capacity().get(),
            min_items_per_shard,
            target_shard_count,
        )
        .map_err(|error| PlaceError::InvalidBounds(error.to_string()))?;
        let per_shard_bounds = bounds_for_shard(bounds, sizing);
        let mut shards = Vec::with_capacity(sizing.shard_count as usize);
        for _ in 0..sizing.shard_count {
            shards.push(Mutex::new(new_shard_inner(per_shard_bounds)));
        }
        Ok(Self {
            shards,
            shard_mask: u64::from(sizing.shard_count - 1),
            hasher,
            shard_count: sizing.shard_count,
        })
    }

    /// Inserts a key and value, evicting the least recently used entry when
    /// the cache is at capacity.
    ///
    /// An existing key is replaced. The replaced or evicted payload is
    /// dropped strictly after the guard releases.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison or exhausted link indices.
    #[must_use]
    pub fn insert(&self, key: K, value: V) -> bool {
        let mixed = self.routed_hash(&key);
        self.insert_with_hash(key, value, mixed)
    }

    fn insert_with_hash(&self, key: K, value: V, mixed: u64) -> bool {
        let shard = &self.shards[self.shard_index(mixed)];
        let mut guard = shard.lock().expect("shard mutex poisoned");
        let mut deferred_values = DeferredDrop::new();
        let mut deferred_keys = DeferredDrop::new();
        let bucket = guard.bucket(mixed);

        if let Some(existing) = guard.scan(mixed, &key) {
            // Replace an existing entry. Both old payloads drop after unlock.
            if let Some(old) = guard.take_value(existing) {
                deferred_values.push(old);
            }
            if let Some(old) = guard.take_key(existing) {
                deferred_keys.push(old);
            }
            guard.nodes[existing as usize].key = Some(key);
            guard.nodes[existing as usize].value = Some(value);
            guard.maybe_promote(existing);
            drop(guard);
            drop(deferred_values);
            drop(deferred_keys);
            return true;
        }

        let has_free = !guard.free.is_empty();
        let mut placed_from_free = false;
        let target = if guard.core.can_place_without_eviction(guard.active) && has_free {
            placed_from_free = true;
            guard.free_pop()
        } else {
            match guard.lru.tail() {
                Some(tail) => {
                    // Evict the least recently used node: detach it from the
                    // bucket chain and LRU chain, then move its payload out so
                    // destruction happens after unlock. The slot is reused
                    // directly and never enters the free list.
                    let evict_bucket = guard.bucket(guard.nodes[tail as usize].hash);
                    let unlinked = guard.unlink_from_bucket(evict_bucket, tail);
                    debug_assert!(unlinked, "evicted LRU tail must be linked in its bucket");
                    guard.lru_unlink(tail);
                    if let Some(old) = guard.take_value(tail) {
                        deferred_values.push(old);
                    }
                    if let Some(old) = guard.take_key(tail) {
                        deferred_keys.push(old);
                    }
                    Some(tail)
                }
                None => None,
            }
        };
        let Some(target) = target else {
            // No slot exists (a zero-capacity shard); the incoming value is
            // dropped after unlock.
            drop(guard);
            drop(deferred_values);
            drop(deferred_keys);
            drop(value);
            return false;
        };

        {
            let node = &mut guard.nodes[target as usize];
            node.hash = mixed;
            node.key = Some(key);
            node.value = Some(value);
        }

        guard.link_node(bucket, target);
        guard.lru_push_mru(target);
        if placed_from_free {
            guard.active = guard.active.saturating_add(1);
        }

        drop(guard);
        drop(deferred_values);
        drop(deferred_keys);
        true
    }

    /// Removes a key. Returns true when the key was present.
    ///
    /// The removed payload is dropped strictly after the guard releases.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison or exhausted link indices.
    #[must_use]
    pub fn remove(&self, key: &K) -> bool {
        let mixed = self.routed_hash(key);
        let shard = &self.shards[self.shard_index(mixed)];
        let mut guard = shard.lock().expect("shard mutex poisoned");
        let mut deferred_values = DeferredDrop::new();
        let mut deferred_keys = DeferredDrop::new();
        let bucket = guard.bucket(mixed);
        let Some(index) = guard.scan(mixed, key) else {
            drop(guard);
            return false;
        };
        let unlinked = guard.unlink_from_bucket(bucket, index);
        debug_assert!(unlinked, "removed entry must be linked in its bucket");
        guard.lru_unlink(index);
        if let Some(old) = guard.take_value(index) {
            deferred_values.push(old);
        }
        if let Some(old) = guard.take_key(index) {
            deferred_keys.push(old);
        }
        guard.free_push(index);
        guard.active = guard.active.saturating_sub(1);
        drop(guard);
        drop(deferred_values);
        drop(deferred_keys);
        true
    }

    /// Returns the approximate number of active entries across all shards.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison.
    #[must_use]
    pub fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|shard| shard.lock().expect("shard mutex poisoned").active as usize)
            .sum()
    }

    /// Returns true when the cache holds no entries.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Applies proactive trimming per the core watermark policy.
    ///
    /// When `force` is false, only shards above their high watermark trim,
    /// and they stop at their low watermark. Each eviction holds the guard
    /// once and drops the payload after release.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison or exhausted link indices.
    #[must_use]
    pub fn trim(&self, force: bool) -> usize {
        let mut trimmed = 0usize;
        for shard in &self.shards {
            loop {
                let mut guard = shard.lock().expect("shard mutex poisoned");
                let should_trim = force || guard.core.should_trim(guard.active);
                if !should_trim {
                    break;
                }
                // Watermark stopping applies only to proactive trimming.
                // Forced trimming runs the shard to empty.
                if !force && guard.core.reached_low_watermark(guard.active) {
                    break;
                }
                let Some(tail) = guard.lru.tail() else {
                    break;
                };
                let mut deferred_values = DeferredDrop::new();
                let mut deferred_keys = DeferredDrop::new();
                let bucket = guard.bucket(guard.nodes[tail as usize].hash);
                let unlinked = guard.unlink_from_bucket(bucket, tail);
                debug_assert!(unlinked, "trimmed LRU tail must be linked in its bucket");
                guard.lru_unlink(tail);
                if let Some(old) = guard.take_value(tail) {
                    deferred_values.push(old);
                }
                if let Some(old) = guard.take_key(tail) {
                    deferred_keys.push(old);
                }
                guard.free_push(tail);
                guard.active = guard.active.saturating_sub(1);
                trimmed += 1;
                drop(guard);
                drop(deferred_values);
                drop(deferred_keys);
            }
        }
        trimmed
    }

    /// Returns the planned shard count.
    #[must_use]
    pub fn shard_count(&self) -> u32 {
        self.shard_count
    }

    /// Returns one explicit policy snapshot per shard for telemetry.
    ///
    /// # Panics
    ///
    /// Panics only on shard-lock poison.
    #[must_use]
    pub fn policies(&self) -> Vec<PolicySnapshot> {
        self.shards
            .iter()
            .map(|shard| {
                let inner = shard.lock().expect("shard mutex poisoned");
                PolicySnapshot {
                    capacity: inner.core.capacity(),
                    active: inner.active,
                    threshold_age: inner.core.threshold_age(),
                    high_watermark_entries: inner.core.high_watermark_entries(),
                    low_watermark_entries: inner.core.low_watermark_entries(),
                }
            })
            .collect()
    }

    fn routed_hash(&self, key: &K) -> u64 {
        mix_hash((self.hasher)(key))
    }

    fn shard_index(&self, mixed: u64) -> usize {
        (mixed & self.shard_mask) as usize
    }
}

impl<K, V, H> Cache<K, V, H>
where
    K: PartialEq + Clone + Send + Sync,
    V: Clone + Send,
    H: Fn(&K) -> u64 + Send + Sync,
{
    /// Looks up a key, promoting the entry per the core policy.
    ///
    /// A found value is cloned out so the caller holds no lock.
    ///
    /// # Errors
    ///
    /// Returns `LookupError::Poisoned` when a shard lock is poisoned.
    pub fn lookup(&self, key: &K) -> Result<Option<V>, LookupError> {
        let mixed = self.routed_hash(key);
        let shard = &self.shards[self.shard_index(mixed)];
        let mut guard = shard.lock().map_err(|_| LookupError::Poisoned)?;
        let bucket = guard.bucket(mixed);
        let mut current = guard.buckets[bucket];
        while let Some(index) = current {
            let matches = {
                let node = &guard.nodes[index as usize];
                node.hash == mixed && node.key.as_ref().is_some_and(|candidate| candidate == key)
            };
            if matches {
                let has_value = guard.nodes[index as usize].value.is_some();
                if has_value {
                    guard.maybe_promote(index);
                    let value = guard.nodes[index as usize].value.clone();
                    drop(guard);
                    return Ok(value);
                }
            }
            current = guard.hash_next[index as usize];
        }
        drop(guard);
        Ok(None)
    }
}

/// Rescales explicit bounds to one shard's capacity.
///
/// The rescale is explicit: the promotion age and watermark entry counts are
/// recomputed against the per-shard capacity by the core.
fn bounds_for_shard(
    bounds: RetentionBounds,
    sizing: bounded_cache_core::ShardSizing,
) -> RetentionBounds {
    RetentionBounds::new(
        Capacity::new(sizing.per_shard_capacity),
        bounds.promotion(),
        bounds.watermarks(),
    )
}

/// Builds one shard's pre-allocated arena and free list.
fn new_shard_inner<K, V>(bounds: RetentionBounds) -> ShardInner<K, V> {
    let capacity = bounds.capacity().get() as usize;
    let bucket_count = next_bucket_count(capacity);
    let nodes = (0..capacity).map(|_| Node::empty()).collect();
    let buckets = vec![None; bucket_count];
    let hash_next = vec![None; capacity];
    let mut free_next = vec![None; capacity];
    let mut free = FreeState::new();
    // Push ascending so slot zero is popped first and arena reuse stays
    // deterministic.
    for index in (0..capacity).rev() {
        free.push(index as u32, &mut free_next)
            .expect("free list index is in range");
    }
    ShardInner {
        core: RetentionCore::new(bounds),
        nodes,
        buckets,
        hash_next,
        free_next,
        free,
        lru: LruState::new(),
        lru_links: vec![LruLinks::new(); capacity],
        last_promoted: vec![0; capacity],
        generation: 0,
        active: 0,
        bucket_mask: bucket_count - 1,
    }
}

/// Rounds the bucket count up to a power of two that covers the capacity or
/// the minimum bucket count.
fn next_bucket_count(capacity: usize) -> usize {
    let desired = capacity.max(MIN_BUCKETS);
    let mut count = MIN_BUCKETS;
    while count < desired && count < MAX_BUCKETS {
        count <<= 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bounded_cache_core::{PromotionThreshold, Proportion, Watermarks};

    fn safe_bounds(capacity: u32, threshold: u32, high: u32, low: u32) -> RetentionBounds {
        RetentionBounds::new(
            Capacity::new(capacity),
            PromotionThreshold::new(threshold).expect("threshold in range"),
            Watermarks::new(
                Proportion::new(high).expect("high in range"),
                Proportion::new(low).expect("low in range"),
            )
            .expect("watermarks ordered"),
        )
    }

    fn identity_hash() -> impl Fn(&u32) -> u64 {
        |key: &u32| u64::from(*key)
    }

    #[test]
    fn insert_and_lookup_round_trip() {
        let cache = Cache::new(safe_bounds(16, 0, 90, 85), 4, 4, identity_hash()).expect("placed");
        assert!(cache.insert(7, "seven".to_string()));
        assert_eq!(
            cache.lookup(&7).expect("not poisoned"),
            Some("seven".to_string())
        );
        assert_eq!(cache.len(), 1);
        assert!(cache.remove(&7));
        assert!(cache.is_empty());
    }

    #[test]
    fn capacity_never_exceeded() {
        let cache = Cache::new(safe_bounds(4, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        for key in 0..20u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        assert_eq!(cache.len(), 4);
    }

    #[test]
    fn lru_eviction_order_strict_lru() {
        // Threshold 0 means strict LRU: the least recently used key must be
        // the first to go when the cache is full.
        let cache = Cache::new(safe_bounds(3, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        for key in 0..3u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        // Touch key 0 so it is no longer the LRU end.
        cache.lookup(&0).expect("ok");
        // Inserting key 3 must evict key 1 (the new LRU end).
        assert!(cache.insert(3, "3".to_string()));
        assert_eq!(cache.lookup(&1).expect("ok"), None);
        assert_eq!(cache.lookup(&0).expect("ok"), Some("0".to_string()));
        assert_eq!(cache.lookup(&3).expect("ok"), Some("3".to_string()));
    }

    #[test]
    fn fifo_never_promotes_on_read() {
        // Threshold 100 means FIFO: reads must not change eviction order.
        let cache = Cache::new(safe_bounds(3, 100, 90, 85), 4, 1, identity_hash()).expect("placed");
        for key in 0..3u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        // Touching key 0 must NOT protect it.
        cache.lookup(&0).expect("ok");
        assert!(cache.insert(3, "3".to_string()));
        assert_eq!(cache.lookup(&0).expect("ok"), None);
        assert_eq!(cache.lookup(&1).expect("ok"), Some("1".to_string()));
    }

    #[test]
    fn zero_capacity_holds_nothing() {
        let cache = Cache::new(safe_bounds(0, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        assert!(!cache.insert(1, "one".to_string()));
        assert!(cache.is_empty());
    }

    #[test]
    fn single_slot_always_recycles() {
        let cache = Cache::new(safe_bounds(1, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        assert!(cache.insert(1, "one".to_string()));
        assert!(cache.insert(2, "two".to_string()));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.lookup(&1).expect("ok"), None);
        assert_eq!(cache.lookup(&2).expect("ok"), Some("two".to_string()));
    }

    #[derive(Clone)]
    struct Counted {
        counter: Arc<AtomicUsize>,
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            self.counter.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn replaced_and_evicted_values_drop_exactly_once() {
        let drops = Arc::new(AtomicUsize::new(0));
        let make = |counter: &Arc<AtomicUsize>| Counted {
            counter: Arc::clone(counter),
        };
        let cache = Cache::new(safe_bounds(2, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        assert!(cache.insert(1, make(&drops)));
        assert!(cache.insert(2, make(&drops)));
        // Evicts key 1's value.
        assert!(cache.insert(3, make(&drops)));
        // Replaces key 3's value; the replaced value must drop.
        assert!(cache.insert(3, make(&drops)));
        assert_eq!(drops.load(Ordering::SeqCst), 2);
        assert!(cache.remove(&2));
        assert_eq!(drops.load(Ordering::SeqCst), 3);
        drop(cache);
        assert_eq!(
            drops.load(Ordering::SeqCst),
            4,
            "all four created values dropped"
        );
    }

    #[test]
    fn watermark_trim_stops_at_low() {
        // Capacity 100 with high 90 / low 85. Fill to 100 then trim; the
        // result must be at or above 85 and never below the low watermark.
        let cache = Cache::new(safe_bounds(100, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        for key in 0..100u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        let trimmed = cache.trim(false);
        assert!(trimmed > 0);
        let remaining = cache.len();
        assert!(remaining <= 90, "trim starts at the high watermark");
        assert!(remaining >= 85, "trim stops at the low watermark");
    }

    #[test]
    fn forced_trim_empties_shard() {
        let cache = Cache::new(safe_bounds(10, 0, 90, 85), 4, 1, identity_hash()).expect("placed");
        for key in 0..10u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        let trimmed = cache.trim(true);
        assert_eq!(trimmed, 10);
        assert!(cache.is_empty());
    }

    #[test]
    fn invalid_sizing_negative() {
        let error = Cache::<u32, (), _>::new(safe_bounds(100, 0, 90, 85), 0, 4, identity_hash())
            .err()
            .expect("placement must fail");
        assert!(matches!(error, PlaceError::InvalidBounds(_)));
    }

    #[test]
    fn multi_shard_bounds_respected() {
        let cache =
            Cache::new(safe_bounds(200, 0, 90, 85), 64, 4, identity_hash()).expect("placed");
        let policies = cache.policies();
        assert_eq!(
            policies.len(),
            2,
            "capacity 200 supports at most 3 shards -> 2"
        );
        for snapshot in policies {
            assert_eq!(snapshot.capacity, 100);
        }
        for key in 0..480u32 {
            assert!(cache.insert(key, key.to_string()));
        }
        let total = cache.len();
        assert!(total <= 200, "multi-shard total capacity honored");
    }

    #[test]
    fn forced_trim_unlinks_buckets_before_slot_reuse() {
        const CAP: u32 = 8;
        const ROUNDS: u32 = 4;
        const ABSENT_KEY: u32 = 999;

        let cache = Cache::new(safe_bounds(CAP, 0, 90, 85), 4, 1, |_| 0u64).expect("placed");
        for round in 0..ROUNDS {
            for key in 0..CAP {
                assert!(cache.insert(key, format!("{round}:{key}")));
            }
            assert_eq!(cache.trim(true), CAP as usize);
            assert!(cache.is_empty());
            assert_eq!(cache.lookup(&0).expect("ok"), None);
            assert_eq!(cache.lookup(&ABSENT_KEY).expect("ok"), None);
        }
        assert!(cache.insert(0, "reused".to_string()));
        assert_eq!(cache.lookup(&0).expect("ok"), Some("reused".to_string()));
        assert_eq!(cache.lookup(&ABSENT_KEY).expect("ok"), None);
    }

    #[test]
    fn remove_unlinks_buckets_before_slot_reuse() {
        const CAP: u32 = 4;
        const ABSENT_KEY: u32 = 77;

        let cache = Cache::new(safe_bounds(CAP, 0, 90, 85), 4, 1, |_| 0u64).expect("placed");
        for key in 0..CAP {
            assert!(cache.insert(key, key.to_string()));
        }
        for key in 0..CAP {
            assert!(cache.remove(&key));
            assert!(!cache.remove(&key), "second remove must observe absence");
            assert_eq!(cache.lookup(&key).expect("ok"), None);
        }
        for key in 0..CAP {
            assert!(cache.insert(key, format!("v2:{key}")));
        }
        for key in 0..CAP {
            assert_eq!(cache.lookup(&key).expect("ok"), Some(format!("v2:{key}")));
        }
        assert_eq!(cache.lookup(&ABSENT_KEY).expect("ok"), None);
    }

    #[test]
    fn eviction_unlinks_colliding_bucket_chain() {
        const CAP: u32 = 3;
        const TOTAL_KEYS: u32 = 12;

        let cache = Cache::new(safe_bounds(CAP, 0, 90, 85), 4, 1, |_| 0u64).expect("placed");
        for key in 0..TOTAL_KEYS {
            assert!(cache.insert(key, key.to_string()));
        }
        assert_eq!(cache.len(), CAP as usize);
        for evicted in 0..(TOTAL_KEYS - CAP) {
            assert_eq!(cache.lookup(&evicted).expect("ok"), None);
        }
        for retained in (TOTAL_KEYS - CAP)..TOTAL_KEYS {
            assert_eq!(
                cache.lookup(&retained).expect("ok"),
                Some(retained.to_string())
            );
        }
    }
}
