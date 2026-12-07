## Why

Mic92/nixbot and `buildbot-nix` provide seamless GitHub and Gitea webhook ingestion, per-attribute commit status/check-run reporting, and embeddable SVG build-status badges. Kiln has GitHub status paths and an off-by-default Gitea adapter, but needs explicit per-forge qualification, durable rate-limited outbox publishing, paginated matrix projections, and visibility-safe badges while keeping merge authority and Radicle-first invariants intact.

## What Changes

- Authenticate GitHub and Gitea webhook ingress separately; treat every webhook as an untrusted hint to resolve against admitted source rather than proof of branch trust.
- Bind projected SHAs strictly to admitted candidates, distinguishing PR head revisions from Merge Train synthesized candidates.
- Publish per-attribute check runs (where supported) or commit statuses plus one required aggregate context through a durable, rate-limited outbox with stable external idempotency keys.
- Expose paginated build-matrix projections and visibility/auth-aware SVG status badges from `kiln-web-service` (zero new features in frozen vanilla JS; do not restore GitHub merge/issue-close mutations).

## Impact

Crates: `crates/kiln-core`, `crates/kiln-adapter-github`, `crates/kiln-adapter-gitea`, `crates/kiln-fleet`, `crates/kiln-web-service`, `kiln-cockpit-gui`.
