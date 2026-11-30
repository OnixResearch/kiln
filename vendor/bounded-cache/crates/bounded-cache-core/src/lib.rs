//! `no_std` deterministic retention-policy core for bounded concurrent caches.
//!
//! This crate owns the pure, deterministic decisions a bounded cache needs:
//!
//! - explicit bounds: capacity, promotion threshold, and watermarks;
//! - retention decisions: admission, promotion, and watermark trimming;
//! - LRU and free-list link algebra over array indices;
//! - avalanche mixing of supplied hashes before shard routing;
//! - explicit shard-planning math.
//!
//! The core reads no clocks, performs no I/O, holds no locks, and allocates
//! nothing. All inputs arrive as values or slices; all outputs are decisions
//! or plans. The `bounded-cache` shell crate owns shards, locks, counters,
//! arenas, allocations, and release execution.
//!
//! # Claim boundary
//!
//! This crate proves deterministic retention policy over supplied values. It
//! does not prove payload correctness, cache-freshness, throughput, or
//! key-distribution quality. Those claims remain consumer-owned.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod bounds;
pub mod buckets;
pub mod links;
pub mod mix;
pub mod retention;
pub mod shards;

pub use bounds::{
    Capacity, InvalidBounds, PromotionThreshold, Proportion, RetentionBounds, Watermarks,
};
pub use buckets::{BucketError, find_and_unlink, link_head};
pub use links::{FreeState, LinkError, LruLinks, LruState};
pub use mix::mix_hash;
pub use retention::{Promotion, RetentionCore};
pub use shards::{DEFAULT_MIN_ITEMS_PER_SHARD, ShardSizing, plan_shards};
