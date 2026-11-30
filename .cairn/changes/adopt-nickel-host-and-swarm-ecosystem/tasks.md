## Phase 1: Typed Nickel Config & Export Freshness

- [x] [serial] Replace raw `*_ms`, `*_bytes`, and `*_pct` numeric contracts in `config/fleet.ncl` (`quantity-contracts` unit contracts landed in `config/fleet.ncl` preserving byte-identical `fleet.json`; `config/fleet-inventory.ncl` and `crates/kiln-fleet/src/config.rs` tracked separately). r[kiln.eco.fleet.quantity_contracts] r[kiln.eco.fleet.quantity_contracts.unit_mismatch]
  - [x] [serial] Enforce canonical Rust duration/byte/integer bounds, `Quantity.Comparison` cross-field checks (`claim_lease_ms <= max_claim_lease_ms`, `renew_before_ms < attempt_lease_ms`, `timeout_secs` bounds), optional workload-identity/console/scan-root contracts, `ValidDisruptionBudgets`/`ValidTaints`, and `ValidEffectsDag` across `config/fleet.ncl` and `config/ci-policy.ncl` (verified with `nickel typecheck`, byte-identical `fleet.json` export, and negative contract checks). r[kiln.eco.fleet.quantity_contracts] r[kiln.eco.fleet.quantity_contracts.unit_mismatch]
- [ ] [serial] Integrate `nickel-eval` into `kiln-fleet` config loading with bounded recursion/diagnostic limits and negative tests for oversized/recursive inputs. r[kiln.eco.fleet.nickel_eval] r[kiln.eco.fleet.nickel_eval.bounded_diag]
- [ ] [parallel] Adopt `nickel-export` manifest emission and freshness verification for `crates/kiln-fleet/tests/fixtures/fleet.json` and sibling exported JSON fixtures, failing closed on drifted fixtures. r[kiln.eco.fleet.nickel_export] r[kiln.eco.fleet.nickel_export.stale_fixture]

## Phase 2: Host Control & Native Swarm / Watch Integration

- [x] [parallel] Replace `REMOTE_PROBE_SCRIPT` in `crates/kiln-fleet/src/telemetry.rs` (`bounded-cache` `PressureCache` retention + `host-control-core` `project_host_control_observation` / `to_host_control_snapshot` contracts landed; `onix-deploy` SSH scripts tracked separately) with transport-independent `host-control` contracts and negative target/oversize conformance tests. r[kiln.eco.fleet.host_control] r[kiln.eco.fleet.host_control.bounded_reject]
- [ ] [parallel] Replace `iroh-news` subprocess spawning in `crates/kiln-adapter-swarm` with `renews` native NNTP framing preserving fail-closed `Unknown` post classification and deduplication. r[kiln.eco.fleet.renews_nntp] r[kiln.eco.fleet.renews_nntp.unknown_outcome]
- [ ] [serial] Wire `herdr` and `SwarmLink` to `/v1/watch` SSE push deltas with `410 Gone` (`resync_required`) `/v1/snapshot` recovery. r[kiln.eco.fleet.herdr_watch_push]

## Phase 3: Durable Memory, Patchgate Merge Train & Verification

- [ ] [parallel] Implement the `mneme` shell exporter for Kiln decisions, drift/finalizer postmortems, and Cairn qualification receipts with BLAKE3 keys and mandatory credential redaction tests. r[kiln.eco.fleet.mneme_memory] r[kiln.eco.fleet.mneme_memory.secret_redaction]
- [ ] [parallel] Connect `crates/kiln-adapter-patchgate` to `patchgate`'s commutative Pijul delta bridge and merge-train orchestrator with exact candidate-set identity binding and stale-target rejection tests. r[kiln.eco.fleet.patchgate_train] r[kiln.eco.fleet.patchgate_train.stale_candidate]
- [ ] [serial] Run `cargo test --locked -p onix-kiln-core`, `cargo test --locked -p kiln-fleet`, `cargo test --locked -p kiln-adapter-swarm`, and `cargo test --locked -p kiln-adapter-patchgate` (plus `check-config` fixture freshness gate). r[kiln.eco.fleet.nickel_export] r[kiln.eco.fleet.patchgate_train]
