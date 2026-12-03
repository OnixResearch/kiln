## Context

Nix's daemon natively handles transitive closure transfers and SSH remote builders. Duplicating Nix's builder scheduler inside `kiln-fleet` creates double-scheduling races.

## Decisions

- **Single Authorized Logical Store per Profile**: Each build profile declares its store URI, allowed substituters, and read-only vs signing credentials separately.
- **Fail-Closed Architecture Capacity**: Unavailable required system capacity returns an explicit `CapacityUnavailable` outcome instead of silently skipping an attribute row.
- **Store Fact Observation**: Capture realized output paths, NAR hashes, and substitution vs local-build provenance per admitted derivation.
