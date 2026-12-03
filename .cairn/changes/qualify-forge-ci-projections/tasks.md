## Implementation Tasks

- [x] [serial] Model forge projection outbox keys, aggregate context reducer, and visibility-checked badge projection in `crates/kiln-core`. r[kiln.ci.forge.outbox] r[kiln.ci.forge.badges]
  - Pure `no_std + alloc` core in `crates/kiln-ci-core/src/forge_projection.rs` (re-exported as `kiln_core::forge_projection`): `ForgeKind`, untrusted `SourceHint` + `bind_hint`, `ProjectedRevisionKind`, `StatusOutboxKey`/`StatusOutbox` (coalescing, lane generation guard, bounded 429/5xx backoff, JSON-safe snapshots), `reduce_aggregate` for `kiln/ci`, `paginate_matrix`, `decide_badge_access`, `render_badge_svg`.
- [x] [parallel] Qualify GitHub and Gitea webhook auth, SHA-to-candidate binding, and durable rate-limited outbox delivery in `kiln-adapter-github` and `kiln-adapter-gitea`. r[kiln.ci.forge.outbox]
  - `crates/kiln-adapter-github/src/outbox.rs` (check runs for attribute rows, commit status for `kiln/ci`, `SqliteOutboxStore`) and `crates/kiln-adapter-gitea/src/outbox.rs` (commit statuses only); conformance in each crate's `outbox_tests.rs` (Gitea run explicitly with `-p kiln-adapter-gitea`).
  - Follow-up: migrate the legacy single-context `GithubService`/`GiteaService` status loop onto the outbox drain.
- [x] [parallel] Serve paginated matrix and visibility-aware SVG badge endpoints in `crates/kiln-web-service` and add replay/force-push/429/private-badge conformance tests. r[kiln.ci.forge.outbox] r[kiln.ci.forge.badges]
  - `GET /api/v1/ci/matrix` (authenticated, bounded keyset pagination) and `GET /api/v1/ci/badge/{owner}/{repo}.svg` (404/401 + `Cache-Control: no-store` for unknown/private-unauthorized/rejected credentials); project `visibility` defaults to private; legacy `/badges/` never reveals non-public status. No frozen `*.js` touched.
