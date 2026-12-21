//! Deploy driver trait, bounded constants, and default dry-run driver.

/// Bounded consecutive failure threshold before a host or finalizer escalates
/// and halts automatic retries.
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// Default bounded subprocess timeout for `onix-deploy` (10 minutes).
pub const DEFAULT_DEPLOY_TIMEOUT_MS: u64 = 600_000;
/// Default bounded stdout/stderr capture limit for deploy subprocesses.
pub const DEFAULT_DEPLOY_MAX_OUTPUT_BYTES: usize = 65_536;
/// Claim holder tool label used for rolling deployment whole-machine claims.
pub const RECONCILER_HOLDER_TOOL: &str = "kiln-reconciler";
/// Claim session prefix used for rolling deployment whole-machine claims.
pub const RECONCILER_SESSION_PREFIX: &str = "reconciler";
/// Maximum recorded actions kept in memory by [`DryRunDeployDriver`].
pub const MAX_RECORDED_DRY_RUN_ACTIONS: usize = 256;
/// Maximum single-line byte length for persisted finalizer failure diagnostics.
pub(super) const MAX_ERROR_LINE_BYTES: usize = 240;
/// Maximum byte length accepted for a revision or cleanup argument.
const MAX_DRIVER_ARG_BYTES: usize = 256;

/// Versioned imperative driver port for rolling host deployments and finalizer
/// resource cleanup.
pub trait DeployDriver: Send + Sync {
    /// Deploy `target_rev` onto `host`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation fails or deployment fails.
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String>;

    /// Deploy `target_rev` onto `host`, passing the reconciler's active
    /// `<host> system` claim identity and fencing token so `onix-deploy` can
    /// reuse the reconciler's claim instead of self-conflicting with HTTP 409.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation fails or deployment fails.
    fn run_deploy_with_claim(
        &self,
        host: &str,
        target_rev: &str,
        claim_id: Option<&str>,
        claim_fence: Option<u64>,
    ) -> Result<(), String> {
        let _ = (claim_id, claim_fence);
        self.run_deploy(host, target_rev)
    }

    /// Perform cleanup for finalizer resource `(key, kind)`.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if validation fails or cleanup fails.
    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String>;
}

/// Action recorded by [`DryRunDeployDriver`] without launching external
/// processes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DryRunAction {
    Deploy { host: String, target_rev: String },
    CleanupFinalizer { key: String, kind: String },
}

/// Default safe dry-run [`DeployDriver`] that records planned deploy and
/// finalizer cleanup actions without invoking external processes.
#[derive(Debug, Default)]
pub struct DryRunDeployDriver {
    actions: std::sync::Mutex<Vec<DryRunAction>>,
}

impl DryRunDeployDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            actions: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Snapshot all recorded dry-run actions in execution order.
    #[must_use]
    pub fn recorded_actions(&self) -> Vec<DryRunAction> {
        self.actions
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn record(&self, action: DryRunAction) -> Result<(), String> {
        let mut guard = self
            .actions
            .lock()
            .map_err(|_| "reconcile_dry_run_lock: dry-run driver lock is poisoned".to_owned())?;
        if guard.len() >= MAX_RECORDED_DRY_RUN_ACTIONS {
            let overflow = guard
                .len()
                .saturating_sub(MAX_RECORDED_DRY_RUN_ACTIONS.saturating_sub(1));
            guard.drain(0..overflow);
        }
        guard.push(action);
        Ok(())
    }
}

impl DeployDriver for DryRunDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        validate_driver_host(host)?;
        validate_driver_arg("target_rev", target_rev)?;
        self.record(DryRunAction::Deploy {
            host: host.to_owned(),
            target_rev: target_rev.to_owned(),
        })
    }

    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
        validate_driver_arg("key", key)?;
        validate_driver_arg("kind", kind)?;
        self.record(DryRunAction::CleanupFinalizer {
            key: key.to_owned(),
            kind: kind.to_owned(),
        })
    }
}

pub(super) fn validate_driver_host(host: &str) -> Result<(), String> {
    if !crate::config::machine_label(host) {
        return Err(format!(
            "reconcile_driver_host: invalid machine label '{host}'"
        ));
    }
    Ok(())
}

pub(super) fn validate_driver_arg(field: &str, value: &str) -> Result<(), String> {
    crate::base::require_safe_cli_token(value, MAX_DRIVER_ARG_BYTES, || {
        format!("reconcile_driver_arg: invalid {field} argument for deploy driver")
    })
}
