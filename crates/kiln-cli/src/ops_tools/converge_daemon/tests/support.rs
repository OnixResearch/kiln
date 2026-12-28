use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use iroh::SecretKey;
use kiln_adapter_iroh::{
    DESIRED_HOST_GENERATION_SCHEMA, DesiredHostGeneration, LIVE_HOST_TELEMETRY_SCHEMA,
    LiveHostTelemetry, SignedEnvelope, VerifyJobResult, compute_canonical_receipt_blake3,
    ed25519_signing_key_from_iroh, sign_desired_generation_from_seed, sign_live_telemetry,
};

use super::super::*;

pub(super) const CURRENT_GEN_PATH: &str =
    "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
pub(super) const TARGET_GEN_PATH: &str =
    "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";

#[derive(Clone, Debug)]
pub(super) struct TestStaticReadiness {
    pub(super) quorum: QuorumStatus,
    pub(super) wave_gate: WaveGateStatus,
}

impl Default for TestStaticReadiness {
    fn default() -> Self {
        Self {
            quorum: QuorumStatus::Healthy,
            wave_gate: WaveGateStatus::Ready,
        }
    }
}

impl FleetReadinessPort for TestStaticReadiness {
    fn quorum_status(
        &self,
        _now_ms: u64,
        _verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
    ) -> QuorumStatus {
        self.quorum
    }

    fn wave_gate_status(
        &self,
        _target_wave: u32,
        _now_ms: u64,
        _verified_live: &BTreeMap<String, SignedEnvelope<LiveHostTelemetry>>,
        _verified_desired: &BTreeMap<String, SignedEnvelope<DesiredHostGeneration>>,
    ) -> WaveGateStatus {
        self.wave_gate
    }
}

pub(super) fn hash_of(label: &str) -> String {
    blake3::hash(label.as_bytes()).to_hex().to_string()
}

pub(super) fn build_valid_qemu_receipt(
    host: &str,
    gen_blake3: &str,
    passed: bool,
) -> Result<VerifyJobResult, ConvergeDaemonError> {
    let mut obj = serde_json::json!({
        "schema": "onix.verify-host-boot-login.v1",
        "host": host,
        "generation_store_path": TARGET_GEN_PATH,
        "generation_blake3": gen_blake3,
        "gates": {
            "gate_1_kernel_boot": true,
            "gate_10_login_shell_closure": passed
        },
        "passed": passed
    });
    let raw_without = obj.to_string();
    let receipt_b3 = compute_canonical_receipt_blake3(&raw_without)?;
    if let Some(map) = obj.as_object_mut() {
        let _prev = map.insert(
            "receipt_blake3".to_owned(),
            serde_json::Value::String(receipt_b3.clone()),
        );
    }
    Ok(VerifyJobResult {
        passed,
        receipt_blake3: receipt_b3,
        generation_blake3: gen_blake3.to_owned(),
        receipt_json: obj.to_string(),
    })
}

#[derive(Debug)]
pub(super) struct FixedClock {
    pub(super) now_ms: u64,
}

impl ConvergeClock for FixedClock {
    fn now_ms(&self) -> Result<u64, ConvergeDaemonError> {
        Ok(self.now_ms)
    }
}

#[derive(Debug)]
struct MockHostState {
    current_gen_store_path: String,
    current_gen_blake3: String,
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    fail_activate: bool,
    receipts: BTreeMap<String, VerifyJobResult>,
    fetched: Vec<(String, String)>,
    activated: Vec<(String, String)>,
    recorded_pending: Vec<PendingSwitchMarker>,
    pending_outcome: Option<PendingSwitchOutcome>,
    finalize_calls: u64,
}

#[derive(Debug)]
pub(super) struct MockConvergeHostPort {
    host: String,
    endpoint_id: String,
    reported_ms: u64,
    state: Mutex<MockHostState>,
}

impl MockConvergeHostPort {
    pub(super) fn new(
        host: &str,
        endpoint_id: &str,
        current_gen_blake3: String,
        disk_free_bytes: u64,
        disk_total_bytes: u64,
        reported_ms: u64,
    ) -> Self {
        Self {
            host: host.to_owned(),
            endpoint_id: endpoint_id.to_owned(),
            reported_ms,
            state: Mutex::new(MockHostState {
                current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
                current_gen_blake3,
                disk_free_bytes,
                disk_total_bytes,
                fail_activate: false,
                receipts: BTreeMap::new(),
                fetched: Vec::new(),
                activated: Vec::new(),
                recorded_pending: Vec::new(),
                pending_outcome: None,
                finalize_calls: 0,
            }),
        }
    }

    pub(super) fn set_current_gen_path(&self, path: String) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        guard.current_gen_store_path = path;
        Ok(())
    }

    pub(super) fn set_pending_outcome(
        &self,
        outcome: Option<PendingSwitchOutcome>,
    ) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        guard.pending_outcome = outcome;
        Ok(())
    }

    pub(super) fn finalize_calls(&self) -> Result<u64, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        Ok(guard.finalize_calls)
    }

    pub(super) fn recorded_pending_count(&self) -> Result<u64, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        u64::try_from(guard.recorded_pending.len())
            .map_err(|_| "recorded pending count overflow".to_owned())
    }

    pub(super) fn set_fail_activate(&self, should_fail: bool) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        guard.fail_activate = should_fail;
        Ok(())
    }

    pub(super) fn insert_receipt(
        &self,
        receipt_key: String,
        receipt: VerifyJobResult,
    ) -> Result<(), String> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        let _prev = guard.receipts.insert(receipt_key, receipt);
        Ok(())
    }

    pub(super) fn counts(&self) -> Result<(u64, u64), String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "mock state mutex poisoned".to_owned())?;
        let fetched =
            u64::try_from(guard.fetched.len()).map_err(|_| "fetched count overflow".to_owned())?;
        let activated = u64::try_from(guard.activated.len())
            .map_err(|_| "activated count overflow".to_owned())?;
        Ok((fetched, activated))
    }
}

impl ConvergeHostPort for MockConvergeHostPort {
    fn collect_live_telemetry(&self) -> Result<LiveHostTelemetry, ConvergeDaemonError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "collect_live_telemetry".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        Ok(LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: self.host.clone(),
            endpoint_id: self.endpoint_id.clone(),
            current_gen_store_path: guard.current_gen_store_path.clone(),
            current_gen_blake3: guard.current_gen_blake3.clone(),
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes: guard.disk_free_bytes,
            disk_total_bytes: guard.disk_total_bytes,
            failed_units: Vec::new(),
            raft_commit_index: Some(42),
            reported_ms: self.reported_ms,
        })
    }

    fn fetch_store_closure(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "fetch_store_closure".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        if guard.fetched.len() < 64 {
            guard
                .fetched
                .push((gen_store_path.to_owned(), gen_blake3.to_owned()));
        }
        Ok(())
    }

    fn activate_generation(
        &self,
        gen_store_path: &str,
        gen_blake3: &str,
    ) -> Result<(), ConvergeDaemonError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "activate_generation".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        if guard.fail_activate {
            return Err(ConvergeDaemonError::HostPort {
                stage: "activate_generation".to_owned(),
                detail: "simulated switch failure".to_owned(),
            });
        }
        if guard.activated.len() < 64 {
            guard
                .activated
                .push((gen_store_path.to_owned(), gen_blake3.to_owned()));
        }
        guard.current_gen_store_path = gen_store_path.to_owned();
        guard.current_gen_blake3 = gen_blake3.to_owned();
        Ok(())
    }

    fn record_pending_switch(
        &self,
        marker: &PendingSwitchMarker,
    ) -> Result<(), ConvergeDaemonError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "record_pending_switch".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        if guard.recorded_pending.len() < 64 {
            guard.recorded_pending.push(marker.clone());
        }
        Ok(())
    }

    fn finalize_pending_switch_if_present(
        &self,
    ) -> Result<Option<PendingSwitchOutcome>, ConvergeDaemonError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "finalize_pending_switch_if_present".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        guard.finalize_calls = guard.finalize_calls.saturating_add(1);
        match &guard.pending_outcome {
            Some(PendingSwitchOutcome::StillSwitching { marker }) => {
                Ok(Some(PendingSwitchOutcome::StillSwitching {
                    marker: marker.clone(),
                }))
            }
            Some(_) => Ok(guard.pending_outcome.take()),
            None => Ok(None),
        }
    }

    fn load_qemu_receipt(
        &self,
        _gen_blake3: &str,
        receipt_blake3: &str,
    ) -> Result<Option<VerifyJobResult>, ConvergeDaemonError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| ConvergeDaemonError::HostPort {
                stage: "load_qemu_receipt".to_owned(),
                detail: "mock state mutex poisoned".to_owned(),
            })?;
        Ok(guard.receipts.get(receipt_blake3).cloned())
    }
}

pub(super) fn make_desired_envelope_with_issued(
    endpoint_id: &str,
    gen_blake3: &str,
    receipt_blake3: &str,
    authority_seed: &[u8; 32],
    issued_ms: u64,
    expires_ms: u64,
) -> Result<SignedEnvelope<DesiredHostGeneration>, ConvergeDaemonError> {
    let env = sign_desired_generation_from_seed(
        DesiredHostGeneration {
            schema: DESIRED_HOST_GENERATION_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id: endpoint_id.to_owned(),
            config_rev: "rev-2026-12-19".to_owned(),
            generation_store_path: TARGET_GEN_PATH.to_owned(),
            generation_blake3: gen_blake3.to_owned(),
            receipt_blake3: receipt_blake3.to_owned(),
            rollout_wave: 1,
            issued_ms,
            expires_ms,
        },
        authority_seed,
    )?;
    Ok(env)
}

pub(super) fn make_desired_envelope(
    endpoint_id: &str,
    gen_blake3: &str,
    receipt_blake3: &str,
    authority_seed: &[u8; 32],
    now_ms: u64,
) -> Result<SignedEnvelope<DesiredHostGeneration>, ConvergeDaemonError> {
    make_desired_envelope_with_issued(
        endpoint_id,
        gen_blake3,
        receipt_blake3,
        authority_seed,
        now_ms.saturating_sub(2_000),
        now_ms.saturating_add(120_000),
    )
}

pub(super) fn make_signed_live(
    host_secret: &SecretKey,
    gen_blake3: String,
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    reported_ms: u64,
) -> Result<SignedEnvelope<LiveHostTelemetry>, ConvergeDaemonError> {
    let signing_key = ed25519_signing_key_from_iroh(host_secret);
    let endpoint_id = host_secret.public().to_string();
    let env = sign_live_telemetry(
        LiveHostTelemetry {
            schema: LIVE_HOST_TELEMETRY_SCHEMA.to_owned(),
            host: "aspen1".to_owned(),
            endpoint_id,
            current_gen_store_path: CURRENT_GEN_PATH.to_owned(),
            current_gen_blake3: gen_blake3,
            running_pid_exe_hashes: BTreeMap::new(),
            disk_free_bytes,
            disk_total_bytes,
            failed_units: Vec::new(),
            raft_commit_index: Some(99),
            reported_ms,
        },
        &signing_key,
    )?;
    Ok(env)
}

pub(super) fn daemon_config_for_test(max_ticks: u64) -> ConvergeDaemonConfig {
    let mut cfg = ConvergeDaemonConfig::with_defaults(
        "aspen1".to_owned(),
        PathBuf::from("/etc/kiln/iroh-fleet.json"),
    );
    cfg.poll_interval_ms = 25;
    cfg.mesh_op_timeout_ms = 5_000;
    cfg.shutdown_timeout_ms = 5_000;
    cfg.require_qemu_receipt = true;
    cfg.bind_loopback_only = true;
    cfg.relay_enabled = false;
    cfg.max_ticks = Some(max_ticks);
    cfg
}
