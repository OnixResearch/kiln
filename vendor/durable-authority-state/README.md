# Durable Authority State

Durable Authority State provides separate product-neutral mechanisms for consume-once replay state and current revocation observations.

The workspace does not expose an umbrella authority API. Consumers can select either core without importing the other mechanism.

## Components

- `replay-ledger-core`: `no_std + alloc` replay identities, consumption, recovery, retention plans, ports, and receipts.
- `revocation-view-core`: `no_std + alloc` snapshots, currentness, lookup, update, retention plans, ports, and receipts.
- `durable-authority-state-redb`: separate Redb adapters with explicit commit and synchronization observations.
- `durable-authority-state-conformance`: reusable cases and independent in-memory adapters.

Human-authored storage limits use typed Nickel. Runtime Rust consumes the checked generated profile.

## Status

The implementation supports positive, negative, restart, mutation, stale-plan, and injected crash-point checks.

The full pinned Octet catalog runs as an error gate. The workspace also checks Clippy, formatting, both Wasm cores, Nickel profiles, and Nix builds.

The canonical Radicle source is `rad:z3kGDT73ja8rewvGLwJFLF5MTx1ih`.
The reviewed implementation is available through `https://seed.radicle.garden/z3kGDT73ja8rewvGLwJFLF5MTx1ih.git`.

Controlled-integration promotion is accepted for UCAN object `c483c7b58c42ec6636e9b8b8c0f73a2b609bf21e` and Basalt object `c878a761f1483aac205b163f620f7c4bb7cf50f7`.
Both consumers pin source object `a0de79303f3f45c18a34fff535b690a85cb3cf59` and pass positive and negative gates.
This status does not establish production support or release eligibility.

## Claim boundary

Replay receipts report durable consume-once observations for one declared scope. They do not prove global replay exclusion across uncoordinated stores.

Revocation receipts report stored caller-supplied observations and freshness metadata. They do not authenticate those observations.

Neither mechanism verifies tokens, resolves keys, performs cryptography, grants authority, or proves backend honesty.

## Verification

```text
cargo test --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo check -p replay-ledger-core --target wasm32-unknown-unknown
cargo check -p revocation-view-core --target wasm32-unknown-unknown
nix run .#octet-deny-all -- --workspace -- --all-targets --all-features
nix flake check -L
```

## License

MIT. See `LICENSE`.

## References

- [UCAN](https://github.com/OnixResearch/ucan) — replay and revocation injection-point source.
- [Basalt](https://github.com/OnixResearch/basalt) — holder-invocation commit-boundary source.
- Transactional Reconciliation Core at `rad:z4Tky6zvC8w4Y6c4YBzNxVbq5n752`, revision `3942ec2a1b7a74fff71ad5e0bf7dc022216685e0` — immutable planning and persistence-uncertainty classification. Durable Authority State retains replay, revocation, Redb, and authority policy.
