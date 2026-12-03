## Context

Exact log text and attribute finish ordering naturally vary across concurrent evaluators. Parity means identical attribute selection, dependency resolution, failure/skip classification, retained objects, and aggregate green/red decisions on the same revision.

## Decisions

- **Strict Shadow Isolation**: Separate status context (`kiln/ci-shadow`), separate GC-root prefix, read-only cache access, and disabled production effect targets.
- **Zero Unexplained Divergence Gate**: Every mismatch between Buildbot and Kiln must be fixed or documented as an intentional bug fix (e.g. Buildbot missing an eval error) before Phase 4 cutover.
