# Contributing to Kiln

## Where work happens

Radicle `rad:z2wsvXm5S2sJGvuV1k5JHiwi1PbKE` is the canonical host; `https://github.com/OnixResearch/kiln` is the projection and issue tracker. Building and testing never require Radicle credentials.

## Environment & verification

Enter the pinned toolchain shell (`rust-toolchain.toml`) and verify changes with the narrowest relevant crate checks plus conformance gates:

```console
nix develop path:$PWD
cargo test --locked -p kiln-conformance
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all --check
scripts/check-nickel-fixtures.sh
cairn validate --root . --policy "$PWD/cairn-policy/generated/cairn-policy.json"
```

Architectural boundaries (`#![no_std]`, zero provider/async/Radicle/interchange deps in pure cores, Jujutsu source-only boundary, adapter tiers, vanilla-JS freeze, zero production bug-class `#[allow]` suppressions, and checked attempt-counter arithmetic) are enforced by `crates/kiln-conformance/`.

## VCS, generated files & licensing

- Use `jj` for version control. Do not hand-edit `flake.lock`, `vendor/`, or `cairn-policy/generated/cairn-policy.json`.
- Contributions are accepted under the license of the touched package (workspace default `MIT OR Apache-2.0`; see [LICENSES.md](LICENSES.md)).
- Report vulnerabilities via [SECURITY.md](SECURITY.md). Participation follows [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
