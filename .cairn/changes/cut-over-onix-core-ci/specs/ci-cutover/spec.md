# Cut Over Onix Core Ci Specification Delta

## Purpose

Once shadow parity is proven, CI gating, cache publication, and trusted deploy effects must transfer from Buildbot/nixbot to Kiln repository by repository with single-writer authority and a clean rollback path.

## ADDED Requirements

### Requirement: Single-writer authority transfer with verified rollback order

r[kiln.ci.cutover.single_writer] During repository and host cutover, legacy cache-signing and effect runners MUST be drained and revoked before Kiln is granted write/deploy authority, and rollback MUST preserve the same single-writer invariant.

#### Scenario: Cutover and rollback never enable dual effect runners

r[kiln.ci.cutover.single_writer.scenario]
- GIVEN an active repository cutover on `onix-core`
- WHEN Kiln becomes authoritative for `kiln/ci` and effects
- THEN legacy Buildbot/nixbot writers are already revoked and host switches pass `onix-deploy` smoke checks
