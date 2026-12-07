# Retirement Notice: `decompose-web-service-and-retire-js`

- **Status**: Retired / Superseded (2026-12-07)
- **Triggering Commit**: `508406ab` (UI nuke — removal of all frozen `crates/kiln-web-service/src/*.js` and browser console surfaces)
- **Superseded By**: Headless Kiln control-plane architecture orchestrated by typed Lattice workflows (`workflows/*.ncl`), Aspen/Molten distributed host execution, CLI (`kiln`, `kiln-fleet`), and authenticated JSON/SSE APIs (tracked in `.cairn/changes/prune-cairn-and-ui-ghosts/` and `.cairn/changes/async-unified-control-plane-and-build-fastpath/`).
- **Notes**: Delta specs under `specs/console-migration/spec.md` were NOT merged into `.cairn/specs/` because the Rats/Meteorite browser UI migration was retired at `508406ab`.
