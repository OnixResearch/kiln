# transactional-reconciliation-core

`transactional-reconciliation-core` provides product-neutral immutable planning, compare-and-swap classification, reserve-before-effect ordering, and uncertain-outcome recovery.

The `no_std + alloc` core receives explicit facts. It returns plans, classifications, reservations, and effect intents.

Consumers inject one pure `Blake3IdentityDeriver`. This port lets each consumer retain its reviewed BLAKE3 patch cohort without changing canonical framing.

Consumers retain storage transactions, clocks, locks, effects, cancellation, cleanup, product policy, authority, and evidence.

## Source

- RID: `rad:z4Tky6zvC8w4Y6c4YBzNxVbq5n752`
- Git URL: `https://seed.radicle.garden/z4Tky6zvC8w4Y6c4YBzNxVbq5n752.git`
- Default branch: `main`

Consumers must pin one full immutable revision. Cargo and Nix must select the same revision.

## Core contract

The core provides these decisions:

- Canonical BLAKE3 plan and operation identities.
- Freshness checks for revisions, desired state, policy, and prerequisites.
- Exact predecessor and successor publication intents.
- Publication observation classification.
- Separate not-published, published, publication-unknown, and conflicting persistence knowledge.
- Quarantine after uncertain commit, repair, corruption, missing state, or conflict.
- Exact predecessor or successor read-back reconciliation.
- Published-reservation admission before effect dispatch.
- Attempt reservation before effect dispatch.
- `PendingUnobserved` recovery without inferred success or failure.
- Explicit acknowledged retry and abandonment.
- Separate idempotency and attempt identities.

An effect intent does not prove that an effect started or completed.

## Development

```text
nix develop -c cargo test --workspace --all-targets --all-features
nix develop -c cargo clippy --workspace --all-targets --all-features -- -D warnings
nix develop -c cargo check -p transactional-reconciliation-core --target wasm32-unknown-unknown
nix develop -c octet-deny-all --workspace -- --all-targets --all-features
nix flake check -L
```

The Octet gate uses revision `731571fbfffd0b7db11ac0cc9d3939105ddc71e2`. All current Octet lints are errors.

See [`docs/consumer-pilots.md`](docs/consumer-pilots.md) for the immutable Lattice and UCAN durable-authority pilot revisions.

## Claim boundary

The core checks deterministic transitions over supplied values. Supplied commit and read-back observations can be false or stale.

The core does not prove persistence, transaction atomicity, repair completeness, lock ownership, external effect truth, operator authority, or production readiness.

## License

MIT. See `LICENSE`.

## References

- [Lattice](https://github.com/OnixResearch/lattice) — scheduler occurrence, durable attempt, and unknown-outcome source at revision `c513d94d89e901ffa56ae67f375f973e55958e42`.
- [Mantle](https://github.com/OnixResearch/mantle) — immutable plan and stale-execution source at revision `43f07de505a52e5b192536121009741f55703029`.
