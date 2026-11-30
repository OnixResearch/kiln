# Bounded Observability

Bounded Observability provides product-neutral admission, redaction, sampling, cardinality control, backpressure classification, and exporter contracts.

A pure core admits safe metric, event, log, and span envelopes. Thin shells own queues, clocks, transport, persistence, and exporters.

## Status

This repository is incubating. The initial Rust implementation includes bounded in-memory and OpenMetrics adapters.

Stable publication still requires independent Animus and Molten pilots.

## Components

- `bounded-observability-identity`: canonical BLAKE3 framing without product meaning.
- `bounded-observability-core`: a `no_std + alloc` functional core for safe envelopes and deterministic admission decisions.
- `bounded-observability`: standard-library queue and sink ports with bounded in-memory adapters.
- `bounded-observability-openmetrics`: an optional OpenMetrics projection adapter.
- `bounded-observability-conformance`: reusable positive and negative adapter tests.

Human-authored profiles use typed Nickel. Runtime Rust consumes checked generated values.

See `docs/architecture.md` for authority boundaries, `docs/source-inventory.md` for source patterns, and `docs/retention-policy.md` for the bounded-cache reference.

## Claim boundary

An admitted envelope will satisfy the selected shape, redaction, sampling, and cardinality profile.

It will not prove event truth, service health, evidence validity, exporter delivery, alert correctness, or absence of unclassified secrets.

## License

MIT. See `LICENSE`.

## References

- [Animus](https://github.com/OnixResearch/animus) — safe observability DTO and authority-scoped sink source.
- [Molten](https://github.com/brittonr/aspen) — bounded canonical metrics, events, health, redaction, and exporter-failure source.
- [Valence](https://github.com/OnixResearch/valence) — evidence identity boundary that observability must not replace.
- `bounded-cache` at `rad:z2nfMusKusftSrcUTkZD1aX6Mirg8`, revision `82f6f016d70b11796a6a05183093a9d78ef70232` — bounded retention contract reference without parity claims.
