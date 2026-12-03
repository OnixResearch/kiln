## Context

Kiln now implements Phases 1–4 of the `Mic92/nixbot` + Buildbot parity roadmap (streaming `nix-eval-jobs` discovery, distributed multi-arch Nix realization, `LastGreen`/`LastFailed` GC-root retention, typed scheduler taxonomy + step DAGs, indexed multi-channel step logs, GitHub/Gitea status outbox + paginated matrix + visibility-safe SVG badges, fenced trusted workflow effects, and shadow parity/cutover/retirement verification). Dogfooding Kiln on `onixresearch/kiln` exercises the full Factory loop on a real 68-crate Rust + Nix workspace before touching `onix-core` production CI.

## Decisions

- **First Pilot Repository**: `onixresearch/kiln` runs live `kiln-self-ci` + `kiln/ci-shadow` -> `kiln/ci` before `onix-core` cutover.
- **Single-Trunk Deployment**: Update `inputs.kiln-fleet` in `onix-core` `main` and deploy `britton-desktop` strictly via `onix-deploy britton-desktop` (preserving automatic `$PREV_GEN` rollback and `kiln-factory-smoke`).
- **Bootstrap Escape Hatch**: Keep out-of-band `onix-deploy` + `jj` recovery available so a broken Kiln binary cannot block self-repair.
- **Defect-to-Regression Loop**: Every bug or UX flaw observed while developing Kiln on Kiln becomes a deterministic unit/conformance/sim test plus a tracked Cairn change.
