## Context

GitHub and Gitea remain declared projections over canonical Kiln state. Rate limits, webhook replays, and force-pushes must never corrupt check reporting or leak private repo status via badges.

## Decisions

- **Durable Status Outbox**: Coalesce superseded updates per `(forge, repo, sha, context)` with bounded retry/backoff on 429/5xx.
- **One Required Aggregate Context**: Publish one stable aggregate check (e.g. `kiln/ci`) for branch protection while keeping full 50k-row matrices paginated in Kiln.
- **Explicit Gitea Conformance**: Qualify `kiln-adapter-gitea` with its own webhook auth, status API, and negative replay tests rather than assuming GitHub parity.
