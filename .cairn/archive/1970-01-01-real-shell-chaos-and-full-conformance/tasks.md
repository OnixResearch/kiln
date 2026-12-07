## 1. Real SQLite Differential Backend & Real-Shell ChaosControl

- [x] [parallel] Replace the JSON-roundtrip shadow backend in `crates/kiln-sim/src/diff.rs` with a real SQLite-backed `kiln_implementer::Implementer` + `kiln_web_service::engine::Engine` differential backend validated by `differential-execution-core`. r[kiln.assurance.diff_real_sqlite_backend] r[kiln.assurance.diff_real_sqlite_backend.scenario]
- [x] [parallel] Link `kiln-implementer`, `kiln-ci-core::speculative_train`, `kiln-review-core::merge_train`, and the `jobrunner` shell into `verification/chaoscontrol/` and add deterministic multi-seed crash/partition/ejection chaos scenarios; fix any upstream `chaoscontrol`, `OnixResearch/aspen`, or `OnixResearch/lattice` gaps upstream with regression tests under the Cross-Repo Rising-Tide Mandate. r[kiln.assurance.chaoscontrol_real_shells] r[kiln.assurance.chaoscontrol_real_shells.scenario]

## 2. Pure Core Safety Denies & Full Octet Coverage

- [x] [serial] Enable `#![deny(clippy::wildcard_enum_match_arm, clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]` across `crates/kiln-ci-core/src/lib.rs`, `crates/kiln-review-core/src/lib.rs`, `crates/kiln-impl-core/src/lib.rs`, and `crates/kiln-fleet-core/src/lib.rs`, replacing unsafe arithmetic/casts/wildcards with checked operations and exhaustive matches. r[kiln.assurance.core_safety_denies]
- [x] [serial] Expand `Cargo.toml` `[workspace.metadata.octet].default_scope` to match `default-members` and add the 4 pure cores to `crates/kiln-conformance/tests/repo_invariants.rs::foundational_crates_keep_compile_time_safety_denies`. r[kiln.assurance.core_safety_denies] r[kiln.assurance.core_safety_denies.scenario]

## 3. Reproducible Benchmarks & Lattice Verification Workflow

- [x] [parallel] Add reproducible Rust/Nushell/Nickel control-plane and CI benchmarks under `benchmarks/` for claim/`touched` ops/sec, log-chunk ingest, SSE fanout, and affected-slice CI (including Aspen/Molten distributed paths, zero Python/POSIX). r[kiln.assurance.control_plane_benchmarks]
- [x] [serial] Implement `workflows/kiln-100x-verify.ncl` orchestrating Octet, conformance, differential parity, ChaosControl, Aspen/Molten smoke verification, and `benchmarks/` execution, and verify with `nickel typecheck` and `lattice import workflows/kiln-100x-verify.ncl`. r[kiln.assurance.control_plane_benchmarks] r[kiln.assurance.control_plane_benchmarks.scenario]
