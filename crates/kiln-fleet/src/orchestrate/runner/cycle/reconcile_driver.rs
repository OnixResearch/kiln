//! Config-gated [`crate::reconcile_exec::DeployDriver`] selection for [`super::Dispatcher`].

/// Active deployment driver mode used by [`super::Dispatcher`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconcileDriverMode {
    /// Safe dry-run driver (records planned actions without spawning `onix-deploy`).
    DryRun,
    /// Real bounded subprocess deploy driver (`onix-deploy` via `bounded-exec`).
    Subprocess,
    /// Explicit caller-injected custom [`crate::reconcile_exec::DeployDriver`].
    Custom,
}

/// Default NixOS path to `onix-deploy` when not discovered on `PATH`.
const DEFAULT_ONIX_DEPLOY_PATH: &str = "/run/current-system/sw/bin/onix-deploy";
/// Optional environment override for the deploy binary path.
const ENV_DEPLOY_BINARY: &str = "KILN_DEPLOY_BINARY";
/// Optional explicit opt-in dry-run override environment flag.
const ENV_RECONCILE_DRY_RUN: &str = "KILN_RECONCILE_DRY_RUN";

pub(super) fn default_reconcile_dry_run() -> bool {
    std::env::var(ENV_RECONCILE_DRY_RUN).is_ok_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

pub(super) fn resolve_deploy_binary() -> std::path::PathBuf {
    if let Some(explicit) = std::env::var_os(ENV_DEPLOY_BINARY)
        && !explicit.is_empty()
    {
        return std::path::PathBuf::from(explicit);
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("onix-deploy");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    std::path::PathBuf::from(DEFAULT_ONIX_DEPLOY_PATH)
}

fn normalize_absolute_dir(path: &std::path::Path) -> Option<std::path::PathBuf> {
    if path.as_os_str().is_empty() {
        return None;
    }
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    std::fs::canonicalize(path)
        .ok()
        .filter(|resolved| resolved.is_absolute() && resolved.is_dir())
}

pub(super) fn resolve_deploy_working_dir(service: &crate::api::Service) -> std::path::PathBuf {
    if let Ok(record) = service.projects.get("onixcomputer/onix-core")
        && let Some(checkout) = record.checkout.as_deref().and_then(normalize_absolute_dir)
    {
        return checkout;
    }
    if let Some(root) = service
        .config
        .cairn_roots
        .get("onixcomputer/onix-core")
        .and_then(|path| normalize_absolute_dir(path))
    {
        return root;
    }
    if let Some(root) = service
        .config
        .repository_scan_roots
        .first()
        .and_then(|path| normalize_absolute_dir(path))
    {
        return root;
    }
    if let Some(parent) = service
        .config
        .implementer
        .database
        .parent()
        .and_then(normalize_absolute_dir)
    {
        return parent;
    }
    std::path::PathBuf::from("/")
}

pub(super) fn build_reconcile_executor(
    coordinator: &str,
    deploy_binary: &std::path::Path,
    working_dir: &std::path::Path,
    is_autonomous_reconcile: bool,
    is_reconcile_dry_run: bool,
) -> (
    crate::reconcile_exec::ReconcileExecutor,
    ReconcileDriverMode,
) {
    if is_autonomous_reconcile && !is_reconcile_dry_run {
        let driver: std::sync::Arc<dyn crate::reconcile_exec::DeployDriver> =
            std::sync::Arc::new(crate::reconcile_exec::SubprocessDeployDriver::new(
                deploy_binary.to_path_buf(),
                working_dir.to_path_buf(),
            ));
        (
            crate::reconcile_exec::ReconcileExecutor::new(coordinator, driver),
            ReconcileDriverMode::Subprocess,
        )
    } else {
        (
            crate::reconcile_exec::ReconcileExecutor::new_dry_run(coordinator),
            ReconcileDriverMode::DryRun,
        )
    }
}

impl super::Dispatcher {
    /// Current [`ReconcileDriverMode`] active on the reconciler.
    #[must_use]
    pub const fn reconcile_driver_mode(&self) -> ReconcileDriverMode {
        self.reconcile_driver_mode
    }

    /// Explicitly request dry-run (`true`) or real subprocess (`false`)
    /// reconciliation execution, updating the active [`crate::reconcile_exec::DeployDriver`]
    /// immediately unless overridden by [`Self::set_reconcile_driver`].
    pub fn set_reconcile_dry_run(&mut self, is_dry_run: bool) {
        self.reconcile_dry_run = is_dry_run;
        let is_autonomous = self.service.live_policy_snapshot().autonomous_reconcile;
        self.sync_reconcile_driver(is_autonomous);
    }

    /// Configure explicit `onix-deploy` binary and working directory paths for
    /// real reconciliation rollouts.
    pub fn set_deploy_driver_paths(
        &mut self,
        deploy_binary: std::path::PathBuf,
        working_dir: std::path::PathBuf,
    ) {
        self.deploy_binary = deploy_binary;
        self.deploy_working_dir = working_dir;
        self.reconcile_driver_overridden = false;
        let is_autonomous = self.service.live_policy_snapshot().autonomous_reconcile;
        self.sync_reconcile_driver(is_autonomous);
    }

    pub(super) fn sync_reconcile_driver(&mut self, is_autonomous: bool) {
        sync_reconcile_driver_state(
            &mut self.reconciler,
            &mut self.reconcile_driver_mode,
            self.reconcile_driver_overridden,
            self.reconcile_dry_run,
            &self.deploy_binary,
            &self.deploy_working_dir,
            is_autonomous,
        );
    }
}

pub(super) fn sync_reconcile_driver_state(
    reconciler: &mut crate::reconcile_exec::ReconcileExecutor,
    reconcile_driver_mode: &mut ReconcileDriverMode,
    is_overridden: bool,
    is_dry_run: bool,
    deploy_binary: &std::path::Path,
    deploy_working_dir: &std::path::Path,
    is_autonomous: bool,
) {
    if is_overridden {
        return;
    }
    let target_mode = if is_autonomous && !is_dry_run {
        ReconcileDriverMode::Subprocess
    } else {
        ReconcileDriverMode::DryRun
    };
    if *reconcile_driver_mode == target_mode {
        return;
    }
    match target_mode {
        ReconcileDriverMode::Subprocess => {
            let driver: std::sync::Arc<dyn crate::reconcile_exec::DeployDriver> =
                std::sync::Arc::new(crate::reconcile_exec::SubprocessDeployDriver::new(
                    deploy_binary.to_path_buf(),
                    deploy_working_dir.to_path_buf(),
                ));
            reconciler.set_driver(driver);
        }
        ReconcileDriverMode::DryRun => {
            let driver: std::sync::Arc<dyn crate::reconcile_exec::DeployDriver> =
                std::sync::Arc::new(crate::reconcile_exec::DryRunDeployDriver::new());
            reconciler.set_driver(driver);
        }
        ReconcileDriverMode::Custom => {}
    }
    *reconcile_driver_mode = target_mode;
}
