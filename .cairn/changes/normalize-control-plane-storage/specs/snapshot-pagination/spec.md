# Snapshot Pagination Specification Delta

## Purpose

Eliminate multi-hundred-kilobyte inline payload bloat in `kiln-fleet` `GET /v1/snapshot` by excluding expired claims and full work item arrays from the default poll response and serving them via cursor-paginated endpoints.

## ADDED Requirements

### Requirement: Default GET /v1/snapshot omits inline expired claims and full work blobs

r[kiln.storage.snapshot_slim_pagination] `GET /v1/snapshot` (`crates/kiln-fleet/src/service/endpoints/nodes/bundle.rs` and `leases/backlog/view.rs`) MUST NOT serialize inline `expired_claims` rows or full `work.ranked`/`work.blocked` item blobs on default polls; it MUST return compact summary counts, `head_rv`, live claims, active attempt views, machine status/scheduling metadata, and next-page cursors while serving full `expired_claims` and `work` items through cursor-paginated `/v1/claims` and `/v1/work` endpoints.

#### Scenario: Default snapshot stays compact while paginated endpoints return full slices

r[kiln.storage.snapshot_slim_pagination.scenario]
- GIVEN a fleet database with 100 expired claims (76 KB) and 334 queued work items (333 KB)
- WHEN a client issues `GET /v1/snapshot` without opt-in expansion query parameters
- THEN the response includes `claims.expired_count`, `work.ready_unclaimed`, `work.total_ranked`, `work.total_blocked`, and pagination cursors without inline `expired_claims` or `work.ranked`/`work.blocked` arrays, while `GET /v1/work?limit=50&cursor=...` and `GET /v1/claims?state=expired&limit=50&cursor=...` return deterministic paginated slices with consistent ETag headers
