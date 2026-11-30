## Phase 1: Shared Foundation & Domain Crate Extraction

- [x] [serial] Consolidate shared identifiers, `Diagnostic`, `CoreResult`, and deterministic bounded/framing helpers in `crates/kiln-types` (`#![no_std]` + `alloc`, preserving zero extra dependencies in `Cargo.lock`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.dag]
- [x] [parallel] Extract `crates/kiln-ci-core` from `crates/kiln-core` (`build`, `gating`, `convergence`, `fair_admission`, `discovery`, `domain`, `interchange`, `inventory*`, `monorepo`, `operations`, `paths`, `preview`, `provider`, `remote`, `repository_catalog`, `source*`, `task_ops`, `trigger*`, `untrusted`, `workflow`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [x] [parallel] Extract `crates/kiln-review-core` from `crates/kiln-core` (`change_review*`, `review`, `semantic_merge`, `cob`, `hosting`, `projection`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [x] [parallel] Extract `crates/kiln-impl-core` from `crates/kiln-core` (`implementation::*`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [x] [parallel] Extract `crates/kiln-fleet-core` from `crates/kiln-core` (`fleet::*`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]

## Phase 2: Facade & Workspace Wiring

- [x] [serial] Register `kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, and `kiln-review-core` in workspace `Cargo.toml` (`members`, `default-members`, and `[workspace.dependencies]`) and convert `crates/kiln-core/src/lib.rs` into a pure re-export facade preserving all `kiln_core::*` public paths. r[kiln.arch.core_split.facade_compat]
- [x] [parallel] Point `kiln-fleet` and `kiln-implementer` to direct domain crate dependencies where appropriate while verifying zero API breakage across all 50+ dependent crates. r[kiln.arch.core_split.facade_compat]

## Phase 3: Architectural Conformance Verification

- [x] [serial] Add positive and negative dependency-graph conformance checks over `cargo metadata` (`crates/kiln-conformance/src/lib.rs` + `crates/kiln-conformance/tests/architecture_dag.rs`) verifying acyclicity, allowed domain edges, zero provider imports, and zero async runtime reachability across `--no-deps` and `--locked --offline` graphs (per-split-crate `#![no_std]` compilation checks attach once Phase 1/2 domain crates are extracted). r[kiln.arch.core_split.dag] r[kiln.arch.core_split.zero_providers] r[kiln.arch.core_split.dag.forbidden_edge]
