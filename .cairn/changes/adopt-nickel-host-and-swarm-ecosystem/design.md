## Configuration Pipeline (`nickel-eval`, `nickel-export`, `quantity-contracts`)

- **`quantity-contracts` in `config/*.ncl`**:
  - Define typed contracts for durations (`DurationMs` / `DurationS`), byte budgets (`ByteCount`), and bounded ratios (`Percent`, `Permille`) in `config/fleet.ncl` and `config/fleet-inventory.ncl`.
  - Migrate raw `Policy` (`tick_ms`, `attempt_lease_ms`, `renew_before_ms`, `blocked_decision_after_ms`, `nudge_after_ms`, `claim_lease_ms`, `max_claim_lease_ms`, `stale_observation_after_ms`), `Swarm` (`timeout_ms`, `max_output_bytes`), and telemetry threshold numbers to unit-checked contracts with explicit minimum/maximum bounds.
  - Keep `crates/kiln-fleet/src/config.rs` (`FleetConfig::validate`) enforcing matching canonical bounds on deserialized values as defense-in-depth.
- **`nickel-eval` shell evaluator**:
  - Replace ad-hoc `nickel export` subprocess calls with bounded `nickel-eval` evaluation configured with explicit memory/recursion/diagnostic limits (`MAX_CONFIG_BYTES`, bounded AST depth, bounded error count).
  - Map evaluation failures into structured Kiln diagnostics without leaking host filesystem paths outside declared roots.
- **`nickel-export` deterministic receipts & freshness manifests**:
  - Emit a canonical JSON export alongside a `nickel-export` manifest recording source `.ncl` BLAKE3 digests, `quantity-contracts` schema version, and exported JSON BLAKE3 digest.
  - Regenerate `crates/kiln-fleet/tests/fixtures/fleet.json` (and sibling exported fixtures) with companion manifests; `cargo test -p kiln-fleet` and `check-config` verify manifest freshness and reject stale or hand-edited JSON fixtures.

## Transport-Independent Host Control (`host-control`)

- Define a versioned host-control shell port in `crates/kiln-fleet` wrapping `host-control` typed operations:
  - `ProbeHostPressure` (CPU cores, `/proc/loadavg`, `MemTotal`/`MemAvailable`, optional GPU utilization/VRAM, `/run/current-system` symlink basename, `/etc/onix-rev`) replacing `REMOTE_PROBE_SCRIPT` in `crates/kiln-fleet/src/telemetry.rs`.
  - `SwitchGeneration` / `VerifyHostSmoke` contracts shared with `onix-deploy` so `RollingDriftReconciler` shells invoke typed host-control operations rather than inline `sh -s` strings.
- Keep `kiln-adapter-herdr::placement::parse_linux_proc_pressure` and `kiln-core::fleet::drift` pure; the `host-control` shell enforces `PRESSURE_PROBE_TIMEOUT_MS` (`2_000ms`), `MAX_PRESSURE_PROBE_BYTES` (`8_192`), `MAX_PARALLEL_PROBES` (`16`), and target allowlisting (`HerdrInventory` / `FleetConfig` enrolled hosts only).

## Native NNTP Swarm & Push Watch (`renews`, `herdr`)

- **Native NNTP framing (`renews`)**:
  - Replace per-call `iroh-news` child process spawns in `crates/kiln-adapter-swarm/src/client.rs` with `renews` protocol framing over a persistent/pooled bounded transport channel.
  - Preserve `SwarmLink` (`crates/kiln-fleet/src/swarm.rs`) ownership of `own_address`, `WINDOW_MAX_AGE_MS`, and `PostOutcome::{Accepted, Rejected, Unknown, Unavailable}`: a transport error after transmitting an article body MUST return `Unknown` and resolve later via window reconciliation by `subject`, `From`, and `fence` rather than re-posting.
- **Direct `/v1/watch` SSE push (`herdr`)**:
  - Replace timer polling of `/v1/machines`, `/v1/claims`, and `/v1/work` in `herdr` and `SwarmLink` with an SSE/long-poll subscriber to `GET /v1/watch?since=<rv>`.
  - Handle typed `Added` / `Modified` / `Deleted` / `Bookmark` frames incrementally, and recover from HTTP `410 Gone` (`resync_required`) via one bounded `GET /v1/snapshot` re-seed before resuming watch from the new `rv`.

## Durable External Memory (`mneme`)

- Add a thin `mneme` shell exporter triggered asynchronously after terminal `kiln-fleet` / Cairn lifecycle transitions:
  - Decision resolutions (`bots.general` answers and operator overrides),
  - Incident/finalizer postmortems (`RollingDriftReconciler` `HaltRollout` events, `FinalizerReconciler` `Stuck` escalations),
  - Signed/qualified Cairn release receipts (`ContentId` + candidate revision + outcome).
- Every exported record is keyed by its Kiln BLAKE3 `ContentId` + schema tag, bounded by `MAX_MNEME_RECORD_BYTES`, and passed through a pure redaction filter stripping credentials, tokens, and raw environment maps before any `mneme` shell write.
- Dispatched agents (`herdr` worker contexts) may receive bounded read-only `mneme` recall snippets by repository/scope, marked explicitly as untrusted historical context that grants zero claim or merge authority.

## Autonomous Pijul Merge-Train Bridge (`patchgate`)

- Extend `crates/kiln-adapter-patchgate` (staying off `kiln-core` dependencies and behind `kiln-provider-api`) to interface with `patchgate`'s commutative Pijul delta bridge and merge-train orchestrator:
  - `ObserveReview`: dry-run commutative delta conflict analysis and policy evaluation bound to one exact candidate-set BLAKE3 identity (`candidate_root`).
  - `EnqueueTrain` / `ReconcileTrain`: submit an already-admitted candidate to `patchgate`'s merge train and reconcile landing status (`Landed`, `Conflicted`, `Blocked`, `Unknown`) without auto-advancing on moved heads or failed dependencies.
- Keep merge authority in the collaboration-provider shell and `kiln-core::review` pure gating: if the target channel moves or a dependency patch changes mid-train, `kiln-core` invalidates the candidate and requires a fresh `ReviewEffectPlan` and `patchgate` evaluation before landing.
