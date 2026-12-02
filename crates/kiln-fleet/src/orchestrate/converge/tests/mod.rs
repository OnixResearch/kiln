//! Shared fixtures and test modules for convergence execution.

mod cases;
mod faults;
mod lifecycle;

pub(super) const COORDINATOR: &str = "britton-desktop";
pub(super) const HOST_A: &str = "aspen1";
pub(super) const HOST_B: &str = "aspen3";
pub(super) const NOW_MS: u64 = 1_760_000_000_000;

pub(super) type TestResult = Result<(), String>;

#[derive(Debug)]
pub(super) struct ScriptedDriver {
    pub(super) fail_deploy: std::sync::atomic::AtomicBool,
    pub(super) fail_cleanup: std::sync::atomic::AtomicBool,
    pub(super) deploy_calls: std::sync::atomic::AtomicU32,
    pub(super) cleanup_calls: std::sync::atomic::AtomicU32,
}

impl ScriptedDriver {
    pub(super) fn new(should_fail_deploy: bool, should_fail_cleanup: bool) -> Self {
        Self {
            fail_deploy: std::sync::atomic::AtomicBool::new(should_fail_deploy),
            fail_cleanup: std::sync::atomic::AtomicBool::new(should_fail_cleanup),
            deploy_calls: std::sync::atomic::AtomicU32::new(0),
            cleanup_calls: std::sync::atomic::AtomicU32::new(0),
        }
    }
}

impl super::DeployDriver for ScriptedDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        self.deploy_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_deploy.load(std::sync::atomic::Ordering::SeqCst) {
            Err(format!("deploy failed for {host}@{target_rev}"))
        } else {
            Ok(())
        }
    }

    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
        self.cleanup_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_cleanup.load(std::sync::atomic::Ordering::SeqCst) {
            Err(format!("cleanup failed for {key} ({kind})"))
        } else {
            Ok(())
        }
    }
}

pub(super) fn open_test_store() -> Result<(tempfile::TempDir, kiln_implementer::Implementer), String>
{
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from([COORDINATOR.to_owned()]),
    };
    let store = kiln_implementer::Implementer::open_with_local_operator(
        &dir.path().join("implementer.sqlite"),
        enrollment,
        COORDINATOR,
    )?;
    Ok((dir, store))
}

pub(super) fn empty_finalizer_plan() -> kiln_fleet_core::reconciler::FinalizerReconcilePlan {
    kiln_fleet_core::reconciler::FinalizerReconcilePlan {
        actions: Vec::new(),
        terminating_attempts: 0,
        stuck_attempts: 0,
    }
}

pub(super) fn empty_drift_plan() -> kiln_fleet_core::reconciler::DriftReconcilePlan {
    kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: Vec::new(),
        in_sync_hosts: Vec::new(),
        drifted_hosts: Vec::new(),
        degraded_hosts: Vec::new(),
        unknown_hosts: Vec::new(),
    }
}

pub(super) fn execute_drift_plan(
    executor: &mut super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    expected_rv: u64,
    drift_plan: &kiln_fleet_core::reconciler::DriftReconcilePlan,
    now_ms: u64,
) -> super::ReconcileExecutionReport {
    let empty = empty_finalizer_plan();
    executor.execute_plans(
        store,
        super::ReconcilePlanBatch {
            expected_rv,
            drift_plan,
            finalizer_plan: &empty,
            foreign_claims: &[],
            now_ms,
        },
    )
}

pub(super) fn execute_finalizer_plan(
    executor: &mut super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    expected_rv: u64,
    finalizer_plan: &kiln_fleet_core::reconciler::FinalizerReconcilePlan,
    now_ms: u64,
) -> super::ReconcileExecutionReport {
    let empty = empty_drift_plan();
    executor.execute_plans(
        store,
        super::ReconcilePlanBatch {
            expected_rv,
            drift_plan: &empty,
            finalizer_plan,
            foreign_claims: &[],
            now_ms,
        },
    )
}
