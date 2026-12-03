# Dogfood Kiln On Kiln Specification Delta

## Purpose

Make `onixresearch/kiln` the live dogfooding pilot for Kiln's AI Software Factory control plane, Cairn DAG orchestration, exact-revision CI plane, and web/Cockpit projections while preserving a safe out-of-band rollback hatch.

## ADDED Requirements

### Requirement: Live Kiln self-CI and new CI projection endpoints run on britton-desktop

r[kiln.dogfood.self_ci] The live `britton-desktop` Kiln Factory MUST run the updated `kiln-fleet` and `kiln-web-service` build with `kiln-self-ci` automation enabled and `/api/v1/ci/matrix` + `/api/v1/ci/badge/{owner}/{repo}.svg` passing live smoke checks.

#### Scenario: Live endpoints enforce visibility and pass factory smoke after deploy

r[kiln.dogfood.self_ci.scenario]
- GIVEN `britton-desktop` deployed via `onix-deploy` from `onix-core` `main` pinning the Phase 1–4 `kiln` revision
- WHEN `kiln-factory-smoke` and live badge/matrix/Cairn probes run
- THEN `kiln-factory-smoke` passes, unauthenticated private badge requests return `404` with `Cache-Control: no-store`, and `dogfood-kiln-on-kiln` appears in `/v1/cairn/changes`

### Requirement: Ongoing Kiln work routes through Kiln Cairn/Swarm/CI with defect regression capture

r[kiln.dogfood.loop] Subsequent `onixresearch/kiln` changes MUST be tracked and dispatched via Kiln Cairn intake + narrow fenced claims + `kiln/ci` shadow/required checks, converting every discovered flaw into a deterministic regression test.

#### Scenario: Dogfooding defect becomes deterministic test and Cairn follow-up

r[kiln.dogfood.loop.scenario]
- GIVEN a bug or logic flaw discovered while running Kiln development on Kiln
- WHEN the defect is triaged
- THEN a failing regression test is added in `kiln-sim` or `kiln-conformance` and resolved through a tracked Cairn change
