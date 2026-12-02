//! End-to-end TLS HTTPS integration tests for repository import, mirror
//! attachment, read-only local/Fleet census reconciliation, `request_id`
//! idempotency, offline Fleet graceful degradation, and non-destructive removal.
// r[verify kiln.web.repository_import_api]
// r[verify kiln.web.repository_import_api.scenario.import_and_mirror]

mod repoimport;
