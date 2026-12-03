# Shadow Buildbot Parity Specification Delta

## Purpose

Before replacing `buildbot/nix-build` on `onix-core` and OnixResearch repos, Kiln must prove semantic parity against live Buildbot/nixbot runs on identical immutable revisions without risking production effects or shared binary cache writes.

## ADDED Requirements

### Requirement: Shadow parity over representative PR, main, nightly, failed, cancelled, and multi-arch runs

r[kiln.ci.shadow.parity] Shadow runs on identical immutable revisions MUST achieve zero unexplained divergence from Buildbot on selected attributes, failure/skip states, retained objects, and aggregate gate outcomes while issuing zero production effects.

#### Scenario: Shadow verification suite passes with zero unexplained gate divergence

r[kiln.ci.shadow.parity.scenario]
- GIVEN representative PR, default-branch, nightly, failed, cancelled, and multi-arch revisions
- WHEN both Buildbot and shadow Kiln evaluate them
- THEN aggregate gate outcomes and required attribute sets match with zero shadow side effects
