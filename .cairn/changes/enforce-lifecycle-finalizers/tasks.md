## Phase 1: Pure Finalizer State Machine & Proof

- [ ] [serial] Add `FinalizerKey`, `Terminating` phase, `FinalizerStuck`, and pure transition functions to `crates/kiln-core/src/fleet/` (`no_std + alloc`). r[kiln.fleet.finalizers.gate] r[kiln.fleet.finalizers.retry]
- [ ] [serial] Add positive, negative, and exhaustive BFS invariant tests proving F1 (no silent leak) and F2 (idempotency). r[kiln.fleet.finalizers.hold] r[kiln.fleet.finalizers.stuck]

## Phase 2: Shell Finalizer Executors

- [ ] [serial] Wire `kiln.claim/released`, `kiln.worktree/pruned`, `kiln.herdr/pane-closed`, and `kiln.guest/stopped` executors into `kiln-fleet` and `kiln-implementer`. r[kiln.fleet.finalizers.gate]
- [ ] [parallel] Surface pending and stuck finalizers in `/cockpit` and `kiln-cockpit-gui` with an explicit operator force-clear action. r[kiln.fleet.finalizers.stuck]

## Phase 3: Verification

- [ ] [serial] Run `cargo test -p onix-kiln-core --lib fleet::` and `cargo test -p kiln-fleet` including simulated shell cleanup failures and replay tests. r[kiln.fleet.finalizers.retry]
