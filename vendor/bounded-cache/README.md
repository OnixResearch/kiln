# Bounded Cache

Product-neutral bounded retention for concurrent in-memory caches.

## Claim boundary

Bounded Cache proves bounded memory, deterministic eviction and promotion
policy, free-list integrity, watermark hysteresis, and deferred-drop ordering
over supplied values.

It does not prove payload correctness, cache-freshness semantics, throughput,
or key-distribution quality. The core reads no clock, memory, or scheduler
state.

## Shape

- `crates/bounded-cache-core` — `no_std` functional core. Owns deterministic
  retention decisions and plans. Pure; no I/O, no locks, no allocation.
- `crates/bounded-cache` — standard shell. Owns shards, synchronization,
  arenas, counters, deferred release execution, and optional trimming.

Consumers adopt a published pinned revision. No sibling-path dependencies.

## Open change

The component establishment change is open under `cairn/changes/`.

## References

- `adanil-code/LRUHashTable`
  (<https://github.com/adanil-code/LRUHashTable>) — Apache-2.0. Reviewed as a
  bounded design input for sharded isolation, pre-allocated arenas,
  generation-based lazy promotion, watermark-trimming hysteresis, and deferred
  destruction outside the synchronization boundary. It is a reference, not a
  parity or equivalence requirement.
