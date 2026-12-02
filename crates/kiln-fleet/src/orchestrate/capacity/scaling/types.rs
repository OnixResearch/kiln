//! Core compute autoscaling lease types, provisioner port, fail-closed default,
//! and bounded pool/path validators.

/// Schema identifier for persisted local microVM worker lease files.
pub const WORKER_LEASE_SCHEMA: &str = "kiln.fleet-worker-lease.v1";
/// Maximum byte length permitted for one worker lease JSON file.
pub const MAX_WORKER_LEASE_BYTES: u64 = 16 * 1_024;

/// Persisted JSON lease for one provisioned worker slot (`worker-<id>.json`).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerLease {
    pub schema: String,
    pub pool_id: String,
    pub worker_id: String,
    pub provider: kiln_fleet_core::autoscaler::ComputeProviderKind,
    pub created_ms: u64,
}

/// Alias for persisted/tracked compute worker lease records.
pub type ProvisionedWorkerLease = WorkerLease;

/// Summary of newly provisioned workers returned by [`ComputeProvisioner::scale_up`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvisionedWorkers {
    pub pool_id: String,
    pub provider: kiln_fleet_core::autoscaler::ComputeProviderKind,
    pub worker_ids: Vec<String>,
    pub provisioned_ms: u64,
}

/// Result of coordinating a pure [`kiln_fleet_core::autoscaler::AutoscaleDecision`]
/// through a [`ComputeProvisioner`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoscaleApplyReport {
    pub pool_id: String,
    pub provider: kiln_fleet_core::autoscaler::ComputeProviderKind,
    pub decision: kiln_fleet_core::autoscaler::AutoscaleDecision,
    pub applied: bool,
    pub provisioned: Vec<String>,
    pub retired: Vec<String>,
    pub applied_ms: u64,
}

/// Versioned compute provisioner port invoked only after pure planning approves
/// a `ScaleUp` or `ScaleDown` decision.
pub trait ComputeProvisioner: Send + Sync {
    fn kind(&self) -> kiln_fleet_core::autoscaler::ComputeProviderKind;

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<ProvisionedWorkers, String>;

    fn scale_down(&self, pool_id: &str, delta: u32, now_ms: u64) -> Result<Vec<String>, String>;
}

/// Fail-closed default provisioner that refuses live mutations with an operator
/// diagnostic until an explicit live compute provisioner is configured.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailClosedProvisioner {
    kind: kiln_fleet_core::autoscaler::ComputeProviderKind,
    reason: String,
}

impl Default for FailClosedProvisioner {
    fn default() -> Self {
        Self {
            kind: kiln_fleet_core::autoscaler::ComputeProviderKind::DryRun,
            reason: "no live compute provisioner is configured; failing closed before any scaling mutation".into(),
        }
    }
}

impl FailClosedProvisioner {
    #[must_use]
    pub fn new(
        kind: kiln_fleet_core::autoscaler::ComputeProviderKind,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            reason: reason.into(),
        }
    }

    fn unavailable_error(&self, op: &str, pool_id: &str) -> String {
        format!(
            "compute_provisioner_unavailable: cannot {op} pool '{pool_id}' ({:?}): {}",
            self.kind, self.reason
        )
    }
}

impl ComputeProvisioner for FailClosedProvisioner {
    fn kind(&self) -> kiln_fleet_core::autoscaler::ComputeProviderKind {
        self.kind
    }

    fn scale_up(
        &self,
        pool_id: &str,
        _delta: u32,
        _now_ms: u64,
    ) -> Result<ProvisionedWorkers, String> {
        Err(self.unavailable_error("scale_up", pool_id))
    }

    fn scale_down(&self, pool_id: &str, _delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        Err(self.unavailable_error("scale_down", pool_id))
    }
}

pub(super) fn validate_root_dir(root_dir: &std::path::Path) -> Result<(), String> {
    if root_dir.as_os_str().is_empty() {
        return Err("autoscaler_path: root_dir must not be empty".into());
    }
    let text = root_dir
        .to_str()
        .ok_or_else(|| "autoscaler_path: root_dir must be valid UTF-8".to_owned())?;
    if text.chars().any(char::is_control) {
        return Err("autoscaler_path: root_dir must not contain control characters".into());
    }
    for component in root_dir.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err("autoscaler_path: root_dir must not contain '..' traversal".into());
        }
    }
    Ok(())
}

pub(super) fn validate_pool_id(pool_id: &str) -> Result<(), String> {
    let max_bytes = kiln_fleet_core::autoscaler::MAX_POOL_ID_BYTES;
    if pool_id.is_empty() || pool_id.len() > max_bytes {
        return Err(format!(
            "autoscaler_pool_id: pool_id must be 1..={max_bytes} bytes"
        ));
    }
    if !pool_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "autoscaler_pool_id: pool_id '{pool_id}' contains forbidden characters"
        ));
    }
    Ok(())
}
