## Why

Kiln's fleet control plane (`kiln-fleet`, `kiln-adapter-swarm`, `kiln-adapter-herdr`, `kiln-adapter-patchgate`, and `config/fleet.ncl`) still carries hand-rolled integration plumbing where dedicated OnixResearch / `brittonr` ecosystem crates now exist:

- **Configuration & fixture drift**: `config/fleet.ncl` uses raw integer suffixes (`*_ms`, `*_bytes`, `*_pct`) without dimensional unit contracts, configuration loading shells out or validates hand-written JSON separately, and static JSON fixtures such as `crates/kiln-fleet/tests/fixtures/fleet.json` can drift silently from their `.ncl` sources.
- **Ad-hoc remote SSH probing**: `crates/kiln-fleet/src/telemetry.rs` embeds an inline POSIX `sh -s` `REMOTE_PROBE_SCRIPT` over `ssh -o BatchMode=yes`, and `onix-deploy` encodes bespoke host-switch commands instead of sharing transport-independent host control contracts.
- **Subprocess swarm polling**: `crates/kiln-adapter-swarm` (`SwarmClient` in `crates/kiln-adapter-swarm/src/client.rs`) spawns an `iroh-news` subprocess per read/post and `SwarmLink` polls on `WINDOW_REFRESH_MS` (`30_000ms`) rather than speaking native NNTP framing and consuming `/v1/watch` SSE push deltas from `herdr`.
- **Ephemeral agent learnings**: Kiln decision histories, `Stuck` finalizer escalations, drift halts, and Cairn qualification receipts stay trapped in local SQLite/JSON logs instead of feeding durable external memory for dispatched agents.
- **Disconnected Pijul landing**: `crates/kiln-adapter-patchgate` invokes pinned `patchgate review --dry-run --json` in isolation without connecting to `patchgate`'s commutative Pijul delta bridge and merge-train orchestrator for autonomous landing.

## What Changes

- **Typed Nickel evaluation, export receipts, and unit contracts** (`nickel-eval`, `nickel-export`, `quantity-contracts`):
  - Replace ad-hoc Nickel CLI invocation and raw numeric fields (`tick_ms`, `attempt_lease_ms`, `renew_before_ms`, `blocked_decision_after_ms`, `nudge_after_ms`, `claim_lease_ms`, `max_claim_lease_ms`, `stale_observation_after_ms`, `timeout_ms`, `max_output_bytes`, `*_pct`) in `config/fleet.ncl` and `config/fleet-inventory.ncl` with `quantity-contracts` physical/unit contracts.
  - Evaluate configurations natively via `nickel-eval` with bounded diagnostics and emit deterministic BLAKE3 export receipts and freshness manifests via `nickel-export`, eliminating `crates/kiln-fleet/tests/fixtures/fleet.json` drift.
- **Transport-independent host control** (`host-control`):
  - Replace `REMOTE_PROBE_SCRIPT` in `crates/kiln-fleet/src/telemetry.rs` and ad-hoc switch/probe commands in `onix-deploy` with typed `host-control` request/response contracts behind a versioned shell port, while keeping `kiln-adapter-herdr::placement` and `kiln-core::fleet` parsing pure.
- **Native NNTP framing and SSE push** (`renews`, `herdr`):
  - Replace per-mirror `iroh-news` subprocess spawning in `crates/kiln-adapter-swarm` with `renews` native NNTP framing over bounded async/stdio transports while preserving fail-closed `Unknown` outcome classification.
  - Wire `herdr` and `kiln-fleet` directly to `/v1/watch` SSE push deltas instead of polling windows, falling back to `/v1/snapshot` on `410 Gone` (`resync_required`).
- **Durable external memory export** (`mneme`):
  - Add a thin `mneme` shell exporter for Kiln decision histories, drift/finalizer incident postmortems, and Cairn qualification receipts with BLAKE3 identities, size bounds, and mandatory secret redaction.
- **Autonomous Pijul merge-train bridge** (`patchgate`):
  - Extend `crates/kiln-adapter-patchgate` behind `kiln-provider-api` (`ReviewPort` / landing port) to connect to `patchgate`'s commutative Pijul delta bridge and merge-train orchestrator while keeping exact-revision candidate-set identity binding in `kiln-core`.

## Impact

- **Crates & configs**: `config/fleet.ncl`, `config/fleet-inventory.ncl`, `crates/kiln-fleet/tests/fixtures/fleet.json`, `crates/kiln-fleet/src/{config.rs,telemetry.rs,swarm.rs,dispatch.rs}`, `crates/kiln-adapter-swarm/src/`, `crates/kiln-adapter-patchgate/src/`, `crates/kiln-adapter-herdr/src/`, and new/updated shell adapters for `host-control` and `mneme`.
- **Core/Shell boundary**: `kiln-core` (`no_std + alloc`) never imports `nickel-eval`, `nickel-export`, `quantity-contracts`, `host-control`, `renews`, `herdr`, `mneme`, or `patchgate` directly; provider and transport types stay in shell crates behind versioned ports, and provider IDs never replace Kiln BLAKE3 `ContentId`s.
- **Safety invariants**: Fail closed on stale `nickel-export` manifests, malformed `quantity-contracts`, untrusted `host-control` targets, unredacted credentials in `mneme` exports, ambiguous `renews` posts (`Unknown` without retry duplication), and stale candidate revisions in `patchgate` merge trains.
- **Testing**: Positive and negative unit/conformance tests in every touched adapter crate plus CI freshness checks verifying zero `.ncl` <-> `.json` fixture drift without starting external services for core tests.
