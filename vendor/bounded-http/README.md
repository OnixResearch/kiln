# Bounded HTTP

Bounded HTTP provides product-neutral outbound HTTPS mechanics with explicit authority and resource boundaries.

## Components

- `bounded-http-core` supplies a pure `no_std + alloc` policy core.
- `bounded-http` supplies explicit ports, a bounded HTTP/1.1 shell, and production DNS, TCP, and Rustls adapters.
- `bounded-http-conformance` supplies reusable positive and negative adapter cases.

## Security properties

The core binds each request to its method, canonical URL, public headers, secret-header names, body identity, operation, destination, TLS, redirect, deadline, retry, and resource profiles.

The shell re-admits every resolver candidate. It also compares the selected candidate with the actual connected peer before and after TLS.

Redirects are denied by default. Each admitted redirect receives a new URL, destination, method, and credential-forwarding decision.

Request, response, header, chunk, decompression, resolver, connection, deadline, redirect, and retry limits are explicit.

Credential values enter only through opaque slots immediately before transmission. Durable receipts contain metadata only.

## Example profile

`profiles/default.ncl` defines a typed public-HTTPS profile. Nickel 1.17.0 produces `profiles/generated/default.json` for runtime use.

The example profile denies private addresses, redirects, and TLS versions less than TLS 1.3.

## Verification

Run these commands from the repository root:

```text
nix develop path:$PWD -c cargo test --workspace --all-targets --all-features
nix develop path:$PWD -c cargo clippy --workspace --all-targets --all-features -- -D warnings
nix develop path:$PWD -c cargo check -p bounded-http-core --target wasm32-unknown-unknown
nix develop path:$PWD -c octet-deny-all --workspace -- --all-targets --all-features
nix flake check path:$PWD -L
```

The test corpus includes accepted HTTPS, bounded streaming, admitted redirects, safe retries, malformed URLs, private addresses, rebinding, TLS errors, redirect denial, oversized input, timeouts, truncation, and uncertain retries.

## Claim boundary

A result reports one HTTP observation under supplied destination policy and explicit limits.

It does not grant egress authority, establish remote trust, prove response meaning, or make unsafe operations idempotent.

## License

MIT. See `LICENSE`.

## References

- [Animus](https://github.com/OnixResearch/animus) at `4f08f89d652a6e6c83b2a41fd9d3c7651daf5d68` supplied the bounded provider-host reference.
- [Lattice](https://github.com/OnixResearch/lattice) at `e7987b6a11c257dcb13deff4f998c8b2fc4d8255` supplied HTTP node and idempotency references.
- [Mantle](https://github.com/OnixResearch/mantle) at `43f6091cb7fcf39f8d46c7ad7d8a3e78dd601108` supplied bounded transfer and retry references.
