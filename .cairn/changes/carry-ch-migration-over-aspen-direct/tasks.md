## 1. Selection

- [x] [serial] Record operator decision 5: Iroh 1.1.0 (with `iroh-base`/`iroh-relay` 1.1.0 and `noq`/`noq-proto`/`noq-udp` 1.2.0, as Aspen and `runtime/kiln-aspen-host`), Aspen direct-stream profile at `molten` `6bda625569df28150f6f3d97f6dfd72c87402004` through the one pin (first built against `9065a4fa8`), CH v54 precopy, britton-desktop to aspen3. r[kiln.hosted.bridge.direct]
- [x] [serial] Replace Kiln's own Iroh migration endpoint after confirming it has no callers in the workspace, runtimes, Nix checks or docs. r[kiln.hosted.bridge.direct]

## 2. Bridge

- [x] [serial] Add `runtime/kiln-migration-bridge`: deterministic plan-to-profile mapping, the `ProtectedSocketService`, protected sockets and peer credentials, the qualification ledger and the per-host CLI. r[kiln.hosted.bridge.direct]
- [x] [serial] Add its Nix package and Octet checks. At `molten` `6bda6255` on leviathan (2026-11-29): `checks.x86_64-linux.kiln-migration-bridge-package` built with 15 tests passing and `kiln-migration-bridge-octet-deny-all` built clean with 0 findings; runtime `cargo test --locked`, Clippy `-D warnings`, fmt and Octet also clean. r[kiln.hosted.bridge.direct]

## 3. Verification

- [x] [serial] Positive and negative tests over real Aspen endpoints and Unix sockets: delivery, crossed plan, wrong key, deadline, shared directory, existing socket, revocation, replay, cancellation and wrong VMM peer. r[kiln.hosted.bridge.direct.scenario.delivered] r[kiln.hosted.bridge.direct.scenario.refused] r[kiln.hosted.bridge.direct.scenario.uncertain]
- [x] [serial] Update `docs/migration-bridge.md` with the cohort, decisions and the exact two-host CH v54 precopy runbook. r[kiln.hosted.bridge.direct]
- [ ] [serial] Operator runs the runbook on britton-desktop to aspen3 after opening the UDP port, retains both hosts' evidence and the run manifest, and comments on Kiln #54 and Aspen #15. r[kiln.hosted.bridge.direct.scenario.delivered]
