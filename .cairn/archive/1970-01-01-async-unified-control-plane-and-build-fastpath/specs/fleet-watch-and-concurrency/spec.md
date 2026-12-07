# Fleet Watch and Concurrency Specification Delta

## Purpose

Unify `kiln-fleet`'s multi-listener async runtime and `WatchHub`, stream typed `fleet_watch_log` deltas from both HTTP and dispatcher mutations, replace `kiln-web-service`'s 100ms–1000ms snapshot polling with `/v1/watch` SSE streaming, and split serial `Dispatcher::run` into concurrent Aspen/Molten-coordinated tasks orchestrated by Lattice workflows.

## ADDED Requirements

### Requirement: All kiln-fleet listen addresses share one Tokio runtime and one WatchHub

r[kiln.transport.fleet_shared_runtime_hub] `crates/kiln-fleet/src/service/cmd/host/servers.rs` (`run_async_listeners`) and `crates/kiln-fleet/src/service/net/asyncrt.rs` MUST instantiate a single multi-threaded Tokio runtime and a single `WatchHub` shared across all configured listen addresses (`127.0.0.1`, Tailnet, etc.) and shared with `Service::notify_watch`.

#### Scenario: Mutation on loopback listener wakes SSE watcher on Tailnet listener

r[kiln.transport.fleet_shared_runtime_hub.scenario]
- GIVEN `kiln-fleet` bound to two socket addresses (`127.0.0.1` and a secondary/Tailnet address)
- WHEN an SSE client subscribes to `/v1/watch?format=sse&stream=live` on the second address and a mutation commits on the first address
- THEN the shared `WatchHub` delivers the delta frame to the subscriber on the second address without cross-runtime bridging or polling

### Requirement: Typed fleet_watch_log deltas publish from both HTTP and dispatcher mutations

r[kiln.fleet.watch_log_delta_stream] `crates/kiln-fleet/src/service/net/dispatch.rs` and `crates/kiln-fleet/src/orchestrate/runner/cycle/mod.rs` MUST publish typed `fleet_watch_log` delta events (`rv`, `kind`, `resource`, `key`, `observed_ms`, `payload`) onto the shared `WatchHub` whenever either an HTTP mutation or a background `Dispatcher` mutation commits to SQLite.

#### Scenario: Dispatcher claim expiry and HTTP claim renewal both emit typed watch deltas

r[kiln.fleet.watch_log_delta_stream.scenario]
- GIVEN a connected `/v1/watch?format=sse&stream=live` subscriber
- WHEN an HTTP `POST /v1/claims/renew` commits at `rv = 10` and `Dispatcher::tick` expires a stale claim at `rv = 11`
- THEN the subscriber receives two typed `fleet_watch_log` delta frames (`rv = 10` and `rv = 11`) in causal order

### Requirement: kiln-web-service consumes /v1/watch SSE deltas instead of polling /v1/snapshot

r[kiln.transport.web_watch_streaming] `crates/kiln-web-service/src/server/bus/poll.rs` MUST maintain a persistent `GET /v1/watch?format=sse&stream=live&since=<rv>` delta stream against `kiln-fleet` to update `EventHub` incrementally, replacing the 100ms–1000ms `/v1/version` + `/v1/snapshot` polling loop and using `GET /v1/snapshot` only for initial cold hydration or `ResyncRequired` / `TooOld` cursor recovery.

#### Scenario: Steady-state fleet updates flow over SSE with zero periodic /v1/snapshot polls

r[kiln.transport.web_watch_streaming.scenario]
- GIVEN `kiln-web-service` connected to `kiln-fleet` after initial snapshot hydration at `head_rv = 100`
- WHEN 60 seconds elapse with 10 fleet mutations occurring
- THEN `kiln-web-service` receives all 10 updates over `/v1/watch?format=sse&stream=live` and issues zero periodic `/v1/version` or `/v1/snapshot` polling requests

### Requirement: Dispatcher::run executes independent maintenance and dispatch tasks concurrently

r[kiln.fleet.dispatcher_concurrent_tasks] `Dispatcher::run` in `crates/kiln-fleet/src/orchestrate/runner/cycle/mod.rs` MUST split serial `tick()` phases into concurrent bounded tasks (expiry/sweep, foreign-swarm mirror, cairn auto-import, autonomous reconcile, and Herdr/Aspen work dispatch), using Aspen/Molten coordination (`molten-coordination-core` / `molten-raft-core`) for multi-host leadership/state and Lattice workflows (`workflows/*.ncl`) for wave/factory orchestration.

#### Scenario: Slow reconcile or cairn import does not stall claim expiry or work dispatch

r[kiln.fleet.dispatcher_concurrent_tasks.scenario]
- GIVEN `Dispatcher::run` with autonomous reconcile executing a slow host convergence step
- WHEN a claim expires and a high-priority work item becomes ready
- THEN the expiry/sweep and dispatch tasks process and publish `fleet_watch_log` deltas immediately without blocking behind the reconcile task
