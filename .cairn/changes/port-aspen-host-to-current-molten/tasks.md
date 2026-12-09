## 1. Port

- [x] [serial] Port the native-host, durability, effect and content shells of `runtime/kiln-aspen-host` to the selected current Molten revision. r[kiln.aspen_host.cohort.linked]
  - Verified (2026-12-09): repinned `runtime/kiln-aspen-host/Cargo.toml` and `Cargo.lock` to `brittonr/aspen` rev `3fc6b73dbffe105eb9bc6ad5a901c642823772b8`, switched `kiln-*` and `lattice-workflow-*` deps to local workspace/vendor paths, updated `Generation`, `content_store_adapter`, `AdmittedAspenRuntimeProfile`/`AdmittedRadicleConfig` accessors, `RedbDurableStateAdapter::reconcile_repaired_on_open`, and upgraded `kiln-adapter-aspen` / `kiln-aspen-extension` native callback frames to `v3` (`incarnation`).
- [x] [serial] Repin the Kiln protocol/adapter cohort and Aspen profile contracts to that revision; regenerate the Aspen producer fixtures; refuse a profile naming another revision. r[kiln.aspen_host.cohort.linked.scenario.stale]
  - Verified (2026-12-09): repinned `ASPEN_REVISION`, `SELECTED_MOLTEN_REVISION`, `config/{aspen-runtime-profile,contracts,stack-profiles}.ncl`, `evidence/release-stack-profiles.ncl` to `3fc6b73dbffe105eb9bc6ad5a901c642823772b8` (and `.v3` native callback schemas), regenerated `fixtures/aspen/runtime/3fc6b73dbffe105eb9bc6ad5a901c642823772b8/`, removed stale `22f8ded2` and `a81dc032` fixture directories, and passed `cargo test --locked -p kiln-adapter-aspen -p kiln-aspen-extension` (47 + 10 + 1 doc-test).

## 2. Verification

- [ ] [serial] Run the host's tests, Clippy, Nix package and Octet checks, and the native qualification drills for the new cohort. r[kiln.aspen_host.cohort.linked.scenario.admitted]
  - Partial (2026-12-09): all 48 `runtime/kiln-aspen-host` tests (21 lib, 3 main, 3 admission, 1 docssynclive, 5 durability, 2 gossiplive, 13 hosted including all 7 `qualification_test` crash/recovery/backup/rollback tests) and `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` passed on `nightly-2026-05-26`. Remaining: Nix `kiln-aspen-host-package`/`-octet-deny-all` checks and operator-owned Aspen host qualification drills.
