## Why

Running Kiln's own development, CI gating, and Cairn orchestration on Kiln itself (`onixresearch/kiln` as the first Factory pilot repository) is the fastest, highest-signal way to uncover real-world state-machine bugs, claim races, evaluator truncation edge cases, GC-root races, log-streaming glitches, and UI projection defects before cutting over `onixcomputer/onix-core`.

## What Changes

- Enable `kiln-self-ci` scheduled and triggered runs on `onixresearch/kiln` `refs/heads/main` in the live `britton-desktop` Kiln Factory workspace.
- Deploy the Phase 1–4 `Mic92/nixbot` + Buildbot parity implementation (`kiln-fleet` + `kiln-web-service`) atomically via `onix-core` `main` + `onix-deploy britton-desktop`.
- Route ongoing `onixresearch/kiln` Cairn changes through Kiln's own `kiln-fleet-cairn-intake`, `kiln_swarm_*` orchestration, Herdr panes, narrow fenced claims, and exact-candidate CI/Merge Train instead of ad-hoc local pushes.
- Capture every friction point or defect uncovered during dogfooding as a deterministic regression test in `kiln-sim` / `kiln-conformance` and a follow-up Cairn package dispatched through Kiln itself.
- Keep `onix-deploy` (`$PREV_GEN` rollback) + local `jj` as the out-of-band bootstrap escape hatch so a faulty Kiln build can never lock out recovery.

## Impact

- **Control Plane**: Live `kiln-fleet` and `kiln-web-service` on `britton-desktop` (`kiln.blr.dev`), `~/.config/kiln/web-service/automation.{ncl,json}`, and `onixresearch/kiln` CI gating.
- **Verification**: Live `kiln-factory-smoke`, live `/api/v1/ci/matrix` and `/api/v1/ci/badge/...` probes, live `kiln-self-ci` run execution, and deterministic regression coverage for every bug uncovered.
