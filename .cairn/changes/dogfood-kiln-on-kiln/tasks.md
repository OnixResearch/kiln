## Implementation Tasks

- [x] [serial] Deploy Phase 1–4 `kiln` build (`kiln-fleet` + `kiln-web-service`) to `britton-desktop` via `onix-core` `main` + `onix-deploy britton-desktop` and verify `kiln-factory-smoke`. r[kiln.dogfood.self_ci]
- [x] [serial] Enable `hourly-self-ci` on `kiln-self-ci` (`refs/heads/main`) in `~/.config/kiln/web-service/automation.{ncl,json}` and verify live `/api/v1/ci/matrix`, `/api/v1/ci/badge/...`, and `/v1/cairn/changes` probes. r[kiln.dogfood.self_ci]
- [ ] [serial] Run `onixresearch/kiln` shadow CI (`kiln/ci-shadow`), promote `kiln/ci` on `onixresearch/kiln` `main`, and route next `kiln` Cairn changes through `kiln_swarm_*` + Herdr panes to surface and fix live bugs. r[kiln.dogfood.loop] (progress: `kiln/ci-shadow` live & verified green on `b0836dde`; remaining: promote `kiln/ci` required check & route next Cairn change via `kiln_swarm_*` + Herdr)
