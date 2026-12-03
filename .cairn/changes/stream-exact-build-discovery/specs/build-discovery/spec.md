# Stream Exact Build Discovery Specification Delta

## Purpose

Kiln's existing Nix adapter (`adapt-nix-store-facts`) validates exact derivations and exports static cache metadata, but cannot yet stream large flake evaluations (50k+ outputs) via `nix-eval-jobs` or start ready realizations before evaluation completes. Absorbing Mic92/nixbot's build-plane scale into Kiln requires an order-independent, fail-closed streaming discovery pipeline where each evaluated attribute is a row in a CI run rather than a Fleet work item or Herdr session.

## ADDED Requirements

### Requirement: Gate reduction requires SealedDiscovery

r[kiln.ci.discovery.sealed] Gate reduction MUST reject any CI run lacking a `SealedDiscovery` witness and terminal evidence for every required attribute row.

#### Scenario: Truncated evaluator stream fails closed

r[kiln.ci.discovery.sealed.scenario]
- GIVEN a `nix-eval-jobs` stream that terminates on SIGKILL before its completion marker
- WHEN discovery admission runs
- THEN `SealedDiscovery` is NOT minted and the candidate gate resolves to failure/incomplete, never green

### Requirement: Order-independent canonical manifest and alias deduplication

r[kiln.ci.discovery.canonical] Admitted discovery manifests MUST compute identical BLAKE3 digests regardless of record arrival order and deduplicate identical `(drv_path, output_name)` realizations while preserving all attribute aliases.

#### Scenario: Shuffled 50k+ output fixture produces identical manifest

r[kiln.ci.discovery.canonical.scenario]
- GIVEN a 50,000+ attribute fixture containing aliases and eval errors replayed in two shuffled orders
- WHEN both streams are admitted
- THEN both produce identical canonical BLAKE3 digests and identical deduplicated realization counts
