## Why

`crates/kiln-core` (`onix-kiln-core`) has grown to over 105,000 lines across 33+ top-level modules (`fleet`, `implementation`, `change_review`, `gating`, `convergence`, `fair_admission`, `source_graph`, `projection`, etc.) and is depended on by 50 of the other 57 crates in the workspace. Every change to a single domain—such as adding a field to `kiln_core::fleet`—forces incremental recompilation across unrelated crates (`kiln-adapter-nix`, `kiln-web-service`, `kiln-cli`, `kiln-standalone`), blurs domain ownership, and increases compile-time coupling.

## What Changes

- Split the pure `no_std + alloc` domain logic currently inside `crates/kiln-core` into bounded domain crates with strict acyclic dependencies:
  - `crates/kiln-types` (existing crate): canonical BLAKE3 `ContentId`s, `Alias`, `Diagnostic`, `CoreResult`, and cross-domain primitive identifiers shared across all domain crates.
  - `crates/kiln-fleet-core`: `fleet::{claims, drift, scheduling, finalizers, watch, admission, swarm, decision, placement, guest_move, git_ai, prompt, scope, session}`.
  - `crates/kiln-ci-core`: `build`, `gating`, `convergence`, `fair_admission`, `discovery`, `domain`, `interchange`, `inventory*`, `monorepo`, `operations`, `paths`, `preview`, `provider`, `remote`, `repository_catalog`, `source`, `source_graph`, `task_ops`, `trigger*`, `untrusted`, `workflow`.
  - `crates/kiln-impl-core`: `implementation::*` (work/attempt ledgers, authority coverage, launch planning, reconciliation, verification).
  - `crates/kiln-review-core`: `change_review*`, `review`, `semantic_merge`, `cob`, `hosting`, `projection`.
- Convert `crates/kiln-core` (`onix-kiln-core`, lib name `kiln_core`) into a thin backwards-compatible re-export facade preserving all existing `kiln_core::*` module paths (`kiln_core::fleet`, `kiln_core::implementation`, `kiln_core::change_review`, etc.) so all 50 dependent crates continue compiling without forced flag-day rewrites, while allowing focused crates (e.g., `kiln-fleet`, `kiln-implementer`) to narrow their Cargo dependencies directly to the domain crates they need.
- Enforce zero `std` requirements (pure `#![no_std]` + `extern crate alloc`), zero provider/adapter imports, and strict acyclic dependency verification via workspace unit/conformance tests.

## Impact

- **Crates**: Expands `crates/kiln-types`; introduces `crates/kiln-fleet-core`, `crates/kiln-ci-core`, `crates/kiln-impl-core`, and `crates/kiln-review-core` in workspace `Cargo.toml` (`members` and `default-members`); refactors `crates/kiln-core/src/lib.rs` into a pure re-export facade.
- **Core/Shell boundary**: All split domain crates remain `#![no_std]` with `extern crate alloc`, zero provider implementations, zero I/O, and zero system clocks.
- **Compatibility**: Existing imports via `kiln_core::...` remain 100% source-compatible through `onix-kiln-core` re-exports.
- **Testing**: `no_std` build verification for every domain crate, acyclic `cargo metadata` / `cargo tree` dependency-graph test, zero-provider-import check, and full workspace `cargo test` regression verification.
