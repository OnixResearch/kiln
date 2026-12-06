# Kiln Operator Reference

## Unified CLI (`onix-kiln-cli`)

All local onboarding, diagnostics, service checks, fleet coordination, and CI commands route through `kiln` and `kiln.json` (`config/factory-workspace.ncl`, schema `kiln.factory-workspace.v1`):

```console
kiln init --repo /path/to/repo --out /tmp/my-kiln
kiln doctor --config /tmp/my-kiln/kiln.json
kiln check --config /tmp/my-kiln/kiln.json
kiln serve --config /tmp/my-kiln/kiln.json
kiln fleet status
kiln ci --help
```

## Boundaries & Non-Claims

- **Implementation authority:** Claims, renewals, dispatch, submission, verification, publication, and lifecycle completion require an admitted authority profile; unconfigured protected operations fail closed before external effects.
- **Jujutsu (`intake.jujutsu`) boundary:** <!-- r[impl kiln.review.jj_intake.surface] --> Strictly read-only (`--ignore-working-copy --at-op <head>`, `JJ_CONFIG=/dev/null`); full 32-char change IDs only; recorded `jj` fields remain provider facts, never Kiln identities or write/merge authority.
- **Headless service boundary:** `kiln-web-service` serves authenticated JSON/SSE APIs only with zero embedded web UI assets (enforced by `crates/kiln-conformance/tests/repo_invariants.rs`). <!-- r[impl kiln.review.noise.authority] r[verify kiln.web.projects.onixresearch] r[verify kiln.dashboard.cobs.population] r[verify kiln.dashboard.cobs.population.scenario.import] -->
- **Multi-host deployment:** Deploy Kiln control-plane and client updates from `onix-core` `main` to both `britton-desktop` and `aspen3` (`onix-deploy aspen3`) to keep `kiln-fleet` and `kiln-branchfs-fuse` in lockstep.
