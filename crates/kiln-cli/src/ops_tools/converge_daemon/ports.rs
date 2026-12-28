//! Hexagonal ports and pure manifest-driven fleet readiness evaluator.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_adapter_iroh::{
    DesiredHostGeneration, LiveHostTelemetry, SignedEnvelope, VerifyJobResult,
};

use super::config::{
    ConvergeDaemonError, MAX_BOOTSTRAP_PEERS, PendingSwitchMarker, PendingSwitchOutcome,
    QuorumStatus, RaftQuorumPolicy, WaveGateStatus,
};
use super::persistence::ConvergenceLockGuard;
use crate::ops_tools::iroh_converge::IrohFleetConfig;

/// Hexagonal host port decoupling convergence reconciliation from local host I/O.
pub trait ConvergeHostPort: Send + Sync + fmt::Debug {
    /// Collect current host operational telemetry (generation path/hash, disk headroom, failed units).
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if telemetry cannot be gathered fail-closed.
    fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError>;

    /// Fetch the target Nix/OnixOS store closure for `gen_store_path` / `gen_blake3`
    /// with signature verification enabled.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if closure fetch or signature/path verification fails.
    fn fetch_store_closure(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError>;

    /// Activate the fetched system generation `gen_store_path` / `gen_blake3` via boot
    /// profile update and detached systemd unit with rollback on failure.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if activation fails.
    fn activate_generation(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError>;

    /// Persist a symlink-safe pending-switch marker BEFORE arming the dead-man rollback
    /// timer so a self-restarted daemon can confirm health and disarm the timer.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if persisting the marker fails.
    fn record_pending_switch(
        &self,
        _marker: &PendingSwitchMarker,
    ) -> Result<(), ConvergeDaemonError> {
        Ok(())
    }

    /// Inspect any persisted [`PendingSwitchMarker`] (e.g., after a self-restart mid-switch),
    /// verify post-switch health, disarm the dead-man rollback timer if healthy, or roll back
    /// and report failure.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] on symlink/corrupt marker or I/O failure.
    fn finalize_pending_switch_if_present(
        &self,
    ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
        Ok(None)
    }

    /// Acquire an optional exclusive GC lock guard held across `fetch_store_closure`
    /// and `activate_generation` so GC cannot race generation staging/activation.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if lock acquisition fails.
    fn acquire_gc_lock(&self) -> Result<Option<ConvergenceLockGuard>, ConvergeDaemonError> {
        Ok(None)
    }

    /// Look up an optional signed QEMU Gate 1–10 verification receipt for the target generation.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if loading or parsing a receipt fails.
    fn load_qemu_receipt(
        &self,
        _gen_blake3: &str,
        _receipt_blake3: &str,
    ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
        Ok(None)
    }
}

/// Injectable clock port avoiding ambient wall-clock coupling inside pure/reconciler paths.
pub trait ConvergeClock: Send + Sync + fmt::Debug {
    /// Return current Unix timestamp in milliseconds.
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError`] if the clock precedes UNIX epoch or overflows `u64`.
    fn now_ms(&self) -> Result<u64, ConvergeDaemonError>;
}

/// Injectable fleet readiness port supplying Raft quorum and rollout-wave gating status.
pub trait FleetReadinessPort: Send + Sync + fmt::Debug {
    /// Assess whether fleet Raft quorum is healthy given replicated verified live telemetry.
    fn quorum_status(
        &self,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
    ) -> QuorumStatus;

    /// Assess whether all earlier rollout waves before `target_wave` have converged.
    fn wave_gate_status(
        &self,
        target_wave: u32,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
    ) -> WaveGateStatus;
}

/// System wall-clock implementation of [`ConvergeClock`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemConvergeClock;

impl ConvergeClock for SystemConvergeClock {
    fn now_ms(&self) -> Result<u64, ConvergeDaemonError> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: format!("system clock precedes UNIX epoch: {err}"),
            })?;
        u64::try_from(elapsed.as_millis()).map_err(|_| ConvergeDaemonError::InvalidConfig {
            reason: "system clock milliseconds overflow u64".to_owned(),
        })
    }
}

/// Fail-closed fleet readiness evaluator driven by `onix.iroh-fleet.v1` manifest peer
/// `raft_voter` / `rollout_wave` metadata and cryptographically verified live telemetry.
#[derive(Clone, Debug)]
pub struct ManifestFleetReadiness {
    raft_voter_endpoints: BTreeSet<String>,
    peer_waves: Vec<(String, u32)>,
    quorum_policy: RaftQuorumPolicy,
    max_telemetry_age_ms: u64,
    max_future_skew_ms: u64,
}

impl ManifestFleetReadiness {
    /// Build a fail-closed readiness evaluator from a validated [`IrohFleetConfig`].
    ///
    /// # Errors
    /// Returns [`ConvergeDaemonError::InvalidConfig`] if any peer endpoint ID is invalid.
    pub fn from_fleet_config(
        fleet: &IrohFleetConfig,
        quorum_policy: RaftQuorumPolicy,
        max_telemetry_age_ms: u64,
        max_future_skew_ms: u64,
    ) -> Result<Self, ConvergeDaemonError> {
        let mut raft_voter_endpoints = BTreeSet::new();
        let mut peer_waves = Vec::with_capacity(fleet.peers.len());
        for peer in &fleet.peers {
            let ep = peer
                .effective_endpoint_id()
                .map_err(|err| ConvergeDaemonError::InvalidConfig {
                    reason: err.to_string(),
                })?
                .to_owned();
            if peer.raft_voter {
                let _inserted = raft_voter_endpoints.insert(ep.clone());
            }
            if peer_waves.len() < MAX_BOOTSTRAP_PEERS {
                peer_waves.push((ep, peer.rollout_wave));
            }
        }
        Ok(Self {
            raft_voter_endpoints,
            peer_waves,
            quorum_policy,
            max_telemetry_age_ms,
            max_future_skew_ms,
        })
    }

    fn is_live_fresh_and_healthy(&self, live: &LiveHostTelemetry, now_ms: u64) -> bool {
        if !live.failed_units.is_empty() {
            return false;
        }
        if live.reported_ms > now_ms.saturating_add(self.max_future_skew_ms) {
            return false;
        }
        now_ms.saturating_sub(live.reported_ms) <= self.max_telemetry_age_ms
    }
}

impl FleetReadinessPort for ManifestFleetReadiness {
    fn quorum_status(
        &self,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
    ) -> QuorumStatus {
        let total_voters = self.raft_voter_endpoints.len();
        if total_voters == 0 {
            return QuorumStatus::Unhealthy;
        }
        let mut healthy_voters = 0usize;
        for voter_ep in &self.raft_voter_endpoints {
            let Some(env) = verified_live.get(voter_ep) else {
                continue;
            };
            let raft_ok = match self.quorum_policy {
                RaftQuorumPolicy::RequireRaftCommitIndex => env.payload.raft_commit_index.is_some(),
                RaftQuorumPolicy::PeerHealthMajorityOnly => true,
            };
            if raft_ok && self.is_live_fresh_and_healthy(&env.payload, now_ms) {
                healthy_voters = healthy_voters.saturating_add(1);
            }
        }
        if healthy_voters.saturating_mul(2) > total_voters {
            QuorumStatus::Healthy
        } else {
            QuorumStatus::Unhealthy
        }
    }

    fn wave_gate_status(
        &self,
        target_wave: u32,
        now_ms: u64,
        verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
    ) -> WaveGateStatus {
        if target_wave == 0 {
            return WaveGateStatus::Ready;
        }
        for (peer_ep, peer_wave) in &self.peer_waves {
            if *peer_wave >= target_wave {
                continue;
            }
            let Some(live_env) = verified_live.get(peer_ep) else {
                return WaveGateStatus::EarlierWavesPending;
            };
            if !self.is_live_fresh_and_healthy(&live_env.payload, now_ms) {
                return WaveGateStatus::EarlierWavesPending;
            }
            // Fail closed if an earlier-wave peer's verified desired state has not yet
            // replicated or has not yet converged.
            let Some(desired_env) = verified_desired.get(peer_ep) else {
                return WaveGateStatus::EarlierWavesPending;
            };
            let converged = live_env.payload.current_gen_blake3
                == desired_env.payload.generation_blake3
                || live_env.payload.current_gen_store_path
                    == desired_env.payload.generation_store_path;
            if !converged {
                return WaveGateStatus::EarlierWavesPending;
            }
        }
        WaveGateStatus::Ready
    }
}
