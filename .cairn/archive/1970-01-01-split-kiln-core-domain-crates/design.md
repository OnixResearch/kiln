## Crate Topology & Acyclic DAG

```text
                kiln-types (no_std + alloc, shared IDs, Diagnostic, CoreResult)
               /          |           \              \
     kiln-ci-core   kiln-review-core  kiln-impl-core  kiln-fleet-core
          \               |               |               /
           \______________|_______________|______________/
                                  |
                      onix-kiln-core (kiln_core facade)
```

Strict dependency rules:
1. `kiln-types` MUST depend only on `serde` (no_std + alloc), `blake3` (no_std, if ID hashing helpers live there), and zero other workspace crates.
2. `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, and `kiln-fleet-core` MUST each compile with `#![no_std]` + `extern crate alloc`.
3. Cross-domain edges are strictly acyclic and minimal:
   - `kiln-review-core` MAY depend on `kiln-types` and `kiln-ci-core` (for candidate/revision/source primitives) — never on `kiln-fleet-core` or `kiln-impl-core`.
   - `kiln-impl-core` MAY depend on `kiln-types` and `kiln-ci-core` — never on `kiln-fleet-core`.
   - `kiln-fleet-core` MAY depend on `kiln-types` and `kiln-impl-core` (e.g., `AttemptScope`, `DEFAULT_LEASE_MS`) — never on `kiln-review-core` or `kiln-ci-core` internals unless explicitly mediated via `kiln-types`.
4. None of the five core crates MAY depend on any `kiln-adapter-*`, `kiln-http-shell`, `kiln-forge-shell`, `rusqlite`, `tokio`, or `std`-only crate.

## Backwards-Compatible Facade (`crates/kiln-core`)

- `crates/kiln-core/Cargo.toml` retains `name = "onix-kiln-core"` and `[lib] name = "kiln_core"`, depending on `kiln-types`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, and `kiln-fleet-core`.
- `crates/kiln-core/src/lib.rs` re-exports every top-level module (`pub use kiln_fleet_core as fleet;`, `pub use kiln_impl_core as implementation;`, etc.) and root symbols (`Alias`, `AttemptId`, `CandidateId`, `ContentId`, `Diagnostic`, etc.).
- Existing crates can keep depending on `kiln-core.workspace = true` unchanged, while high-churn shells (`kiln-fleet`, `kiln-implementer`) can switch incrementally to direct domain crates (`kiln-fleet-core`, `kiln-impl-core`) to cut rebuild times.

## Boundary Enforcement

- An automated workspace conformance test (in `kiln-conformance` or `cargo xtask` / test binary) parses `cargo metadata --no-deps --format-version 1` to verify:
  - The 5 core crates form a strict DAG with zero forbidden cross-edges.
  - Zero `kiln-adapter-*` or shell crates appear in the transitive dependency closure of any core crate.
  - Each domain crate compiles independently with `--no-default-features` / `#![no_std]` target checks.
