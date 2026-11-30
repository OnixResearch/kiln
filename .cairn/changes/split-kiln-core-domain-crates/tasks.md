## Phase 1: Shared Foundation & Domain Crate Extraction

- [ ] [serial] Consolidate shared identifiers, `Diagnostic`, `CoreResult`, and deterministic BLAKE3 helpers in `crates/kiln-types` (`#![no_std]` + `alloc`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.dag]
- [ ] [parallel] Extract `crates/kiln-ci-core` from `crates/kiln-core` (`build`, `gating`, `convergence`, `fair_admission`, `discovery`, `domain`, `interchange`, `inventory*`, `monorepo`, `operations`, `paths`, `preview`, `provider`, `remote`, `repository_catalog`, `source*`, `task_ops`, `trigger*`, `untrusted`, `workflow`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [ ] [parallel] Extract `crates/kiln-review-core` from `crates/kiln-core` (`change_review*`, `review`, `semantic_merge`, `cob`, `hosting`, `projection`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [ ] [parallel] Extract `crates/kiln-impl-core` from `crates/kiln-core` (`implementation::*`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]
- [ ] [parallel] Extract `crates/kiln-fleet-core` from `crates/kiln-core` (`fleet::*`). r[kiln.arch.core_split.no_std] r[kiln.arch.core_split.zero_providers]

## Phase 2: Facade & Workspace Wiring

- [ ] [serial] Register `kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, and `kiln-review-core` in workspace `Cargo.toml` (`members`, `default-members`, and `[workspace.dependencies]`) and convert `crates/kiln-core/src/lib.rs` into a pure re-export facade preserving all `kiln_core::*` public paths. r[kiln.arch.core_split.facade_compat]
- [ ] [parallel] Point `kiln-fleet` and `kiln-implementer` to direct domain crate dependencies where appropriate while verifying zero API breakage across all 50+ dependent crates. r[kiln.arch.core_split.facade_compat]

## Phase 3: Architectural Conformance Verification

- [ ] [serial] Add positive and negative dependency-graph conformance checks over `cargo metadata` verifying acyclicity, allowed domain edges, zero provider imports, and `#![no_std]` compilation for all split domain crates. r[kiln.arch.core_split.dag] r[kiln.arch.core_split.zero_providers] r[kiln.arch.core_split.dag.forbidden_edge]
