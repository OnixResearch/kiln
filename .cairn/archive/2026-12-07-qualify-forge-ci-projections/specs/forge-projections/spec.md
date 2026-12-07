# Qualify Forge Ci Projections Specification Delta

## Purpose

Mic92/nixbot and `buildbot-nix` provide seamless GitHub and Gitea webhook ingestion, per-attribute commit status/check-run reporting, and embeddable SVG build-status badges. Kiln has GitHub status paths and an off-by-default Gitea adapter, but needs explicit per-forge qualification, durable rate-limited outbox publishing, paginated matrix projections, and visibility-safe badges while keeping merge authority and Radicle-first invariants intact.

## ADDED Requirements

### Requirement: Authenticated ingress and durable exact-revision status outbox for GitHub and Gitea

r[kiln.ci.forge.outbox] GitHub and Gitea adapters MUST authenticate ingress separately, resolve hints against admitted revisions, and publish check runs/statuses plus one aggregate context via a durable rate-limited outbox.

#### Scenario: Webhook replay, force-push, and 429 rate limits converge cleanly

r[kiln.ci.forge.outbox.scenario]
- GIVEN replayed webhooks, a force-pushed PR head, and forge HTTP 429 responses
- WHEN the outbox drains
- THEN stale revisions never overwrite current status and the active candidate converges to exact check state

### Requirement: Visibility-aware SVG badges and paginated matrix projections

r[kiln.ci.forge.badges] Build-status SVG badges and build-matrix endpoints MUST read from canonical gate projections, enforce repository visibility authorization, and paginate large matrices.

#### Scenario: Private repository badge denies unauthorized access

r[kiln.ci.forge.badges.scenario]
- GIVEN an unauthenticated badge request for a private repository
- WHEN `kiln-web-service` serves the badge endpoint
- THEN it returns 404/401 with `Cache-Control: no-store` without leaking gate status
