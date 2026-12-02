#[path = "runbooks/mod.rs"]
mod suite;

#[test]
fn runbook_rbac_validation_idempotency_lifecycle_and_restore() -> suite::TestResult {
    suite::cases::epsilon::run_lifecycle()
}

#[test]
fn per_request_reload_revokes_mutating_grant_immediately() -> suite::TestResult {
    suite::cases::alpha::run_reload()
}

#[test]
fn runbook_rerun_refuses_latest_and_preserves_exact_source_on_exact_and_failed() -> suite::TestResult
{
    suite::cases::beta::run_rerun_exact_and_failed()
}

#[test]
fn runbook_rerun_enforces_rbac_grant_revocation_and_cross_principal_replay() -> suite::TestResult {
    suite::cases::gamma::run_rerun_rbac()
}

#[test]
fn runbook_rerun_refuses_policy_drift_on_disk() -> suite::TestResult {
    suite::cases::delta::run_rerun_drift()
}

#[test]
fn auto_retry_failed_skips_failed_runbook_runs() -> suite::TestResult {
    suite::cases::beta::run_auto_retry_skips()
}
