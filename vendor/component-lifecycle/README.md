# component-lifecycle

`component-lifecycle-core` provides product-neutral decisions for long-lived component providers and consumers.

The pure core owns these mechanisms:

- bounded nominal lifecycle identities
- declared requirements and provisions
- immutable provider snapshots
- exact target and committed provider views
- fenced activation and cleanup transitions
- dependent-first provider withdrawal plans
- reverse-order cleanup plans with explicit effect classes
- stable-component desired-state reconciliation

## Boundary

The core uses `no_std + alloc`. It evaluates caller-supplied in-memory facts and returns decisions or typed effect plans.

Consumers retain these functions:

- provider discovery, ranking, and compatibility truth
- plugin, process, native library, or Wasm loading
- clocks, tasks, locks, transactions, and persistence
- authorization and capability policy
- effect and cleanup execution
- runtime observations, evidence, and release decisions

A successful plan does not prove that an effect occurred. A cleanup plan does not prove physical restoration.

Compensatable and irreversible emissions remain distinct from reversible state and releasable resources.

## Architecture

The repository contains one functional core. Product shells live in consumers such as Lattice, Molten, and Animus.

Choregraph can later receive a conversion adapter for one finite lifecycle plan. Choregraph does not own provider discovery or cleanup execution.

## Checks

Run these commands from the repository root:

```text
nix develop -c cargo fmt --all -- --check
nix develop -c cargo test --workspace --all-targets --all-features
nix develop -c cargo clippy --workspace --all-targets --all-features -- -D warnings
nix develop -c cargo check -p component-lifecycle-core --target wasm32-unknown-unknown
pre-commit run octet-deny-all --all-files
nix flake check -L
```

The tests include positive and negative cases for every public mechanism.

## Status

This repository is an initial mechanism candidate. No product consumes it yet.

Permanent adoption requires separate consumer-owned Cairn changes and immutable source pins.

## License

This repository uses `AGPL-3.0-or-later`. See `LICENSE`.

## References

- [Cordis](https://github.com/cordiverse/cordis) at revision `8cc9e33fab69e2d0476d126baaf2acb24e6a6ab4` — scoped cleanup, committed service views, dependency withdrawal, and lifecycle inertia reference.
- [Cordis paper](https://github.com/cordiverse/paper) at revision `948a07b369c62adb3b12e102458be5c18dfb69b9` — formal spatial lifecycle model and explicit non-reversion limits.
- [Trellis](https://github.com/OnixResearch/trellis) — requirement admission, drain, cleanup-guard, and replacement proof primitives.
