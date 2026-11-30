## 1. Selection

- [x] [serial] Record operator decision 5: Iroh 1.1.0 (with `iroh-base`/`iroh-relay` 1.1.0 and `noq`/`noq-proto`/`noq-udp` 1.2.0, as Aspen and `runtime/kiln-aspen-host`), Aspen direct-stream profile at `molten` `6bda625569df28150f6f3d97f6dfd72c87402004` through the one pin (first built against `9065a4fa8`), CH v54 precopy, britton-desktop to aspen3. r[kiln.hosted.bridge.direct]
- [x] [serial] Replace Kiln's own Iroh migration endpoint after confirming it has no callers in the workspace, runtimes, Nix checks or docs. r[kiln.hosted.bridge.direct]

## 2. Bridge

- [x] [serial] Add `runtime/kiln-migration-bridge`: deterministic plan-to-profile mapping, the `ProtectedSocketService`, protected sockets and peer credentials, the qualification ledger and the per-host CLI. r[kiln.hosted.bridge.direct]
- [x] [serial] Add its Nix package and Octet checks. At `molten` `6bda6255` on leviathan (2026-11-29): `checks.x86_64-linux.kiln-migration-bridge-package` built with 15 tests passing and `kiln-migration-bridge-octet-deny-all` built clean with 0 findings; runtime `cargo test --locked`, Clippy `-D warnings`, fmt and Octet also clean. r[kiln.hosted.bridge.direct]

## 3. Verification

- [x] [serial] Positive and negative tests over real Aspen endpoints and Unix sockets: delivery, crossed plan, wrong key, deadline, shared directory, existing socket, revocation, replay, cancellation and wrong VMM peer. r[kiln.hosted.bridge.direct.scenario.delivered] r[kiln.hosted.bridge.direct.scenario.refused] r[kiln.hosted.bridge.direct.scenario.uncertain]
- [x] [serial] Update `docs/migration-bridge.md` with the cohort, decisions and the exact two-host CH v54 precopy runbook. r[kiln.hosted.bridge.direct]
- [x] [serial] Operator runs the runbook on aspen1 to aspen3 (design "Qualified cohort": same CPU model and microcode `0xb700037`, kernels 7.3.0 and 6.18.60; replaces decision 5's britton-desktop to aspen3, which is not run) over onix-core's declared UDP 47923 at Molten `7d1cbbb9f`, retains both hosts' evidence and the run manifest, and comments on Kiln #54 and Aspen #15. r[kiln.hosted.bridge.direct.scenario.delivered]

## Verification (2026-11-29, Molten repin and aspen1 → aspen3 run)

- Repin: `molten` moved from `6bda6255` to `7d1cbbb9f08895742bd7b82598a4148010e99913`. `git diff 6bda6255 7d1cbbb9f -- src/fabric_transport` touches `cross_process/iroh/parts/shell/p000,p001,p004` and tests, and no `Cargo.toml` or `Cargo.lock` change. The bridge lock changes only the 20 Molten source lines; `cargo metadata --locked` accepts it. It still resolves iroh/iroh-base/iroh-relay/iroh-dns 1.1.0 and noq/noq-proto/noq-udp 1.2.0.
- Checks: `nix build path:$PWD#checks.x86_64-linux.kiln-migration-bridge-package path:$PWD#checks.x86_64-linux.kiln-migration-bridge-octet-deny-all`. The package built with 15 tests passing (12 + 3); Octet reported clean with 0 findings. Both built on britton-desktop, because its nix-daemon could not ssh to leviathan.
- Run: aspen1 to aspen3 on UDP 47923, with the bridge `/nix/store/c233j5dh…-kiln-migration-bridge-0.1.0` (closure b3 `810f51a9…`), CH v54.0.0 (b3 `7993f3f7…`) and the guest's vmlinux/initrd (b3 `82b233c0…`/`57e96922…`). Results, from `evidence/two-host-20261129/run-manifest.json`:
  - Positive (clean EOF) met every criterion.
  - Cancellation, reset, revocation, idle bound, wrong peer and wrong VMM matched the table.
  - Replay, rerun with a fresh evidence directory and handoff and the stale sockets removed: both sides exited 2 `refused` on the consumed `state/`, with no bytes. The first attempt is kept, labelled "evidence-dir guard, not replay".
  - Backpressure with `--seccomp true` is a recorded CH v54 finding: on SIGCONT, CH's seccomp filter kills the VMM with SIGSYS on `restart_syscall`. Rerun with `--seccomp log` on the destination only (a disclosed deviation): both exited 0 `delivered`, `duration_ms` 24493/35491, bytes equal, destination `Paused`, with one seccomp audit line for syscall 219.
- Comments: [Kiln #54](https://github.com/OnixResearch/kiln/issues/54#issuecomment-7262889482) and [Aspen #15](https://github.com/brittonr/aspen/issues/15#issuecomment-7264209117), posted 2026-11-29 with the operator's go-ahead, record the run, its evidence and its non-claims; neither issue is closed. Aspen archived its half as `admit-direct-lan-streams` at `molten` `d10094c73`. Task 3.3 is complete.
