//! Speculative attempt workspace dispatch and commutative Pijul merge-train
//! coordinator tying together:
//! 1. Kiln claim scopes + monotonic fence -> `WriteScopePolicySpec`
//! 2. O(1) `BranchManager` branch + live FUSE-3 mount + off-FUSE `BuildCacheConfig`
//! 3. Out-of-band UDS `ControlClient::export_delta`
//! 4. `PijulDeltaBridge::record_branch_delta` -> commutative `compose_staging_channel`
//! 5. Verification gate on materialized staging snapshot -> advance `main` +
//!    deterministic 1-way `project_git_view` mirrors.

use std::path::{Path, PathBuf};

use fuser::BackgroundSession;
use kiln_adapter_pijul::PijulDeltaBridge;
use kiln_core::types::Diagnostic;
use kiln_provider_api::workspace_branch::{
    BranchCreateRequest, BranchDeltaManifest, GitViewProjection, PijulComposeObservation,
    PijulComposeRequest, PijulDeltaPort, PijulRecordedChange, SplitViewPolicy, WorkspaceMountPort,
    WriteScopePolicySpec,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use kiln_workspace_branchfs::{BranchVfs, BuildCacheConfig, BuildCacheHandle, ControlClient};

use crate::spawn_branch_mount;

/// Live mounted speculative attempt workspace provisioned for a claimed worker.
pub struct MountedAttemptWorkspace {
    pub branch_id: String,
    pub claim_fence: u64,
    pub mountpoint: PathBuf,
    pub build_cache: BuildCacheHandle,
    session: Option<BackgroundSession>,
}

impl std::fmt::Debug for MountedAttemptWorkspace {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MountedAttemptWorkspace")
            .field("branch_id", &self.branch_id)
            .field("claim_fence", &self.claim_fence)
            .field("mountpoint", &self.mountpoint)
            .field("build_cache", &self.build_cache)
            .finish_non_exhaustive()
    }
}

/// Parameters for provisioning one [`MountedAttemptWorkspace`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MountedAttemptSpec {
    pub branch_id: String,
    pub claim_fence: u64,
    pub policy: WriteScopePolicySpec,
    pub quota_bytes: Option<u64>,
    pub mountpoint: PathBuf,
}

impl MountedAttemptWorkspace {
    /// Provision a scoped copy-on-write branch via the out-of-band UDS
    /// `ControlClient`, allocate an off-FUSE `CARGO_TARGET_DIR`, and mount the
    /// live Linux FUSE-3 workspace at `spec.mountpoint`.
    ///
    /// # Errors
    /// Fails if branch creation, cache provisioning, or FUSE-3 mounting fails.
    pub fn provision(
        control: &mut ControlClient,
        vfs: BranchVfs,
        cache_config: &BuildCacheConfig,
        spec: MountedAttemptSpec,
    ) -> PortResult<Self> {
        let _summary = control.create_branch(BranchCreateRequest {
            branch_id: Some(spec.branch_id.clone()),
            claim_fence: spec.claim_fence,
            policy: spec.policy,
            quota_bytes: spec.quota_bytes,
        })?;
        let build_cache = cache_config
            .provision(&spec.branch_id, "cargo-target")
            .map_err(|error| {
                PortFailure::Infrastructure(InfrastructureFailure {
                    code: "branchfs_cache_provision_failed".to_string(),
                    message: error.to_string(),
                })
            })?;
        let session =
            spawn_branch_mount(vfs, spec.branch_id.clone(), &spec.mountpoint).map_err(|error| {
                PortFailure::Infrastructure(InfrastructureFailure {
                    code: "branchfs_fuse_mount_failed".to_string(),
                    message: error.to_string(),
                })
            })?;
        Ok(Self {
            branch_id: spec.branch_id,
            claim_fence: spec.claim_fence,
            mountpoint: spec.mountpoint,
            build_cache,
            session: Some(session),
        })
    }

    /// Export this attempt's delta manifest via the out-of-band UDS control
    /// socket, verify the fence matches, unmount FUSE-3, and reclaim the build
    /// cache.
    ///
    /// # Errors
    /// Fails if delta export fails or the returned fence mismatches.
    pub fn finish_and_export(mut self, control: &ControlClient) -> PortResult<BranchDeltaManifest> {
        let manifest = control.export_delta(&self.branch_id)?;
        if manifest.claim_fence != self.claim_fence {
            return Err(PortFailure::Domain(Diagnostic::new(
                "workspace_fence_mismatch",
                "workspace.claim_fence",
                "exported workspace delta fence differs from mounted attempt fence",
            )));
        }
        drop(self.session.take());
        let _ = self.build_cache.cleanup();
        Ok(manifest)
    }

    /// Abort the attempt, unmount FUSE-3, discard the delta branch, and reclaim
    /// the build cache.
    ///
    /// # Errors
    /// Returns [`PortFailure`] if aborting via the control plane fails.
    pub fn abort(mut self, control: &mut ControlClient) -> PortResult<()> {
        drop(self.session.take());
        let _ = self.build_cache.cleanup();
        control.abort_branch(&self.branch_id)
    }
}

/// Target 1-way Git mirror bound to a declarative [`SplitViewPolicy`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitMirrorTarget {
    pub policy: SplitViewPolicy,
    pub target_git_repo: PathBuf,
    pub target_ref: String,
}

/// Receipt of a completed commutative merge-train batch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeTrainReceipt {
    pub staging_observation: PijulComposeObservation,
    pub recorded_changes: Vec<PijulRecordedChange>,
    pub projected_mirrors: Vec<GitViewProjection>,
}

/// Commutative Pijul merge-train coordinator:
/// records each candidate's `BranchDeltaManifest` as an independent Pijul
/// change, composes them on an ephemeral staging channel, runs a caller-owned
/// verification gate against the materialized staging snapshot, and ONLY when
/// verification passes advances `target_channel` and projects all configured
/// 1-way Git split-view mirrors.
#[derive(Clone, Debug)]
pub struct MergeTrainCoordinator {
    bridge: PijulDeltaBridge,
    base_channel: String,
}

impl MergeTrainCoordinator {
    /// Construct a coordinator bound to `bridge` and `base_channel` (e.g. `"main"`).
    #[must_use]
    pub const fn new(bridge: PijulDeltaBridge, base_channel: String) -> Self {
        Self {
            bridge,
            base_channel,
        }
    }

    /// Record candidate deltas, compose them commutatively on `staging_channel`,
    /// run `verify_staging` on the materialized staging directory, and on pass
    /// project all configured 1-way Git split-view mirrors.
    ///
    /// If `verify_staging` returns `Err(reason)`, returns
    /// `PortFailure::Domain("merge_train_verification_failed")` and writes ZERO
    /// Git mirror updates.
    ///
    /// # Errors
    /// Returns [`PortFailure`] on delta recording failure, staging composition
    /// conflict, verification gate failure, or split-view leak refusal.
    pub fn run_batch<F>(
        &self,
        staging_channel: &str,
        staging_checkout_dir: &Path,
        candidates: &[(&str, &BranchDeltaManifest, &str)],
        mirrors: &[GitMirrorTarget],
        verify_staging: F,
    ) -> PortResult<MergeTrainReceipt>
    where
        F: FnOnce(&Path) -> Result<(), String>,
    {
        let mut recorded_changes = Vec::with_capacity(candidates.len());
        let mut change_hashes = Vec::with_capacity(candidates.len());

        for (candidate_channel, manifest, message) in candidates {
            let recorded = self.bridge.record_branch_delta(
                &self.base_channel,
                candidate_channel,
                manifest,
                message,
            )?;
            change_hashes.push(recorded.change_hash.native_id.as_str().to_string());
            recorded_changes.push(recorded);
        }

        let staging_observation = self.bridge.compose_staging_channel(&PijulComposeRequest {
            base_channel: self.base_channel.clone(),
            staging_channel: staging_channel.to_string(),
            change_hashes,
        })?;

        self.bridge
            .materialize_channel_snapshot(staging_channel, staging_checkout_dir)?;

        if let Err(reason) = verify_staging(staging_checkout_dir) {
            return Err(PortFailure::Domain(Diagnostic::new(
                "merge_train_verification_failed",
                "merge_train.verify",
                &reason,
            )));
        }

        let mut projected_mirrors = Vec::with_capacity(mirrors.len());
        for mirror in mirrors {
            let projection = self.bridge.project_git_view(
                staging_channel,
                &mirror.policy,
                &mirror.target_git_repo,
                &mirror.target_ref,
            )?;
            projected_mirrors.push(projection);
        }

        Ok(MergeTrainReceipt {
            staging_observation,
            recorded_changes,
            projected_mirrors,
        })
    }
}
