## Why

Classic Buildbot excels at flexible scheduling (SingleBranch, AnyBranch, ChangeFilter, Periodic/Nightly cron, Dependent/Triggerable, typed ForceScheduler, Try builds) and multi-step build factories. Kiln already has durable trigger starts and PR/ref supersession (`supersede-trigger-runs`), and needs typed Nickel-compiled scheduler rules and step DAGs without introducing a Python config layer or mutable global property bags.

## What Changes

- Compile typed Nickel scheduler configuration into Kiln's existing trigger/start path: SingleBranch, AnyBranch, ChangeFilter, Periodic/Nightly (explicit timezone, missed-tick policy, dedup key), Dependent/Triggerable (bound to exact parent-result identity), Force (schema-checked params), and Try (immutable base + patch digest).
- Converge persistent-cursor change pollers and webhook deliveries onto one deduplicated logical start.
- Enforce compile-time & admission trust boundaries so Try/fork runs receive neither publish credentials nor production effect authority.
- Lower multi-step build factories into admitted step DAGs with typed input/output properties, explicit cancellation, and attempt-lineage-preserving retries.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-build-graph`, `crates/kiln-fleet`, typed Nickel config schemas. Zero mutable global property bags.
