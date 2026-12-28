//! Pure single-tick convergence reconciler and outcome/report data structures.

use std::collections::BTreeSet;

use kiln_adapter_iroh::{
    ConvergenceAction, ConvergenceBlockReason, ConvergenceDeferReason, DesiredHostGeneration,
    DiskHealthReport, FleetStateError, HostConvergenceInput, LiveHostTelemetry, SignedEnvelope,
    VerifyJobRequest, VerifyJobResult, evaluate_disk_health, parse_ed25519_public_key_hex,
    plan_host_convergence, validate_verify_result, verify_desired_generation,
    verify_live_telemetry,
};
use serde::{Deserialize, Serialize};

use super::config::{
    CONVERGE_TICK_OUTCOME_SCHEMA, ConvergeDaemonError, PendingSwitchMarker, QuorumStatus,
    ReceiptEnforcement, WaveGateStatus,
};
use super::ports::ConvergeHostPort;

/// Pure typed input bundle for [`reconcile_convergence_tick`].
#[derive(Clone, Debug)]
pub struct ReconcileTickInput<'a> {
    pub tick: u64,
    pub self_endpoint_id: &'a str,
    pub trusted_authority_keys: &'a BTreeSet<String>,
    pub desired: &'a SignedEnvelope<DesiredHostGeneration>,
    pub live: &'a SignedEnvelope<LiveHostTelemetry>,
    pub qemu_receipt: Option<&'a VerifyJobResult>,
    pub receipt_enforcement: ReceiptEnforcement,
    pub quorum_status: QuorumStatus,
    pub wave_gate_status: WaveGateStatus,
    pub now_ms: u64,
    pub min_free_bytes: u64,
    pub min_issued_ms: Option<u64>,
    pub max_future_skew_ms: u64,
    pub max_telemetry_age_ms: u64,
}

/// Structured terminal status for a single convergence tick.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ConvergeTickStatus {
    NoDesiredState,
    AlreadyConverged,
    Blocked {
        reason: ConvergenceBlockReason,
    },
    Deferred {
        reason: ConvergenceDeferReason,
    },
    Applied {
        generation_store_path: String,
        generation_blake3: String,
        receipt_blake3: String,
    },
    Quarantined {
        generation_blake3: String,
        issued_ms: u64,
        reason: String,
    },
}

/// Deterministic structured record emitted by [`reconcile_convergence_tick`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConvergeTickOutcome {
    pub schema: String,
    pub tick: u64,
    pub host: String,
    pub endpoint_id: String,
    pub evaluated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired_config_rev: Option<String>,
    pub live_gen_blake3: String,
    pub disk_health: DiskHealthReport,
    pub receipt_verified: bool,
    pub fetched_closure: bool,
    pub activated_generation: bool,
    pub status: ConvergeTickStatus,
}

/// Bounded summary emitted when [`run_convergence_daemon_on_mesh`] / [`run_convergence_daemon`] exits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConvergeDaemonReport {
    pub schema: String,
    pub host: String,
    pub endpoint_id: String,
    pub ticks_completed: u64,
    pub applied_count: u64,
    pub blocked_count: u64,
    pub deferred_count: u64,
    pub already_converged_count: u64,
    pub no_desired_count: u64,
    pub quarantined_count: u64,
    pub rejected_tick_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub outcomes: Vec<ConvergeTickOutcome>,
}

/// Pure single-tick convergence reconciler with fail-closed receipt and safety gating.
///
/// Enforces checks in strict order:
/// 1. Validates authority-signed [`SignedEnvelope<DesiredHostGeneration>`] and host-signed
///    [`SignedEnvelope<LiveHostTelemetry>`] signatures and host/endpoint bindings.
/// 2. Enforces mandatory QEMU Gate 1–10 receipt validation via [`validate_verify_result`]
///    when [`ReceiptEnforcement::Required`] is active, failing closed on missing receipt,
///    `passed == false`, mismatched `generation_blake3`, tampered canonical JSON, or
///    mismatched `receipt_blake3`.
/// 3. Runs [`plan_host_convergence`] (checking disk headroom, Raft quorum, rollout-wave
///    gating, staleness, future clock skew, and monotonic replay watermark) and canonical
///    store-path convergence equality (`current_gen_store_path == generation_store_path`).
/// 4. Acquires the exclusive GC lock, fetches closure, and activates generation ONLY on
///    [`ConvergenceAction::Converge`], returning a structured deterministic [`ConvergeTickOutcome`].
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on any cryptographic, binding, receipt, lock, or host-port failure.
pub fn reconcile_convergence_tick(
    input: &ReconcileTickInput<'_>,
    port: &dyn ConvergeHostPort,
) -> Result<ConvergeTickOutcome, ConvergeDaemonError> {
    // 1. Validate authority-signed DesiredHostGeneration and host-signed LiveHostTelemetry.
    let _verifying_key = parse_ed25519_public_key_hex(input.self_endpoint_id, "self_endpoint_id")?;
    verify_desired_generation(input.desired, input.trusted_authority_keys, input.now_ms)?;
    verify_live_telemetry(input.live)?;

    if input.desired.payload.endpoint_id != input.self_endpoint_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::EndpointMismatch {
                expected: input.self_endpoint_id.to_owned(),
                actual: input.desired.payload.endpoint_id.clone(),
            },
        ));
    }
    if input.live.payload.endpoint_id != input.self_endpoint_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::EndpointMismatch {
                expected: input.self_endpoint_id.to_owned(),
                actual: input.live.payload.endpoint_id.clone(),
            },
        ));
    }
    if input.desired.payload.host != input.live.payload.host {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::HostMismatch {
                desired_host: input.desired.payload.host.clone(),
                live_host: input.live.payload.host.clone(),
            },
        ));
    }

    // 2. Enforce mandatory QEMU Gate 1-10 receipt validation when required.
    let receipt_verified = match input.receipt_enforcement {
        ReceiptEnforcement::Optional => false,
        ReceiptEnforcement::Required { max_receipt_bytes } => {
            let Some(receipt) = input.qemu_receipt else {
                return Err(ConvergeDaemonError::MissingQemuReceipt {
                    generation_blake3: input.desired.payload.generation_blake3.clone(),
                    expected_receipt_blake3: input.desired.payload.receipt_blake3.clone(),
                });
            };
            let verify_request = VerifyJobRequest {
                host: input.desired.payload.host.clone(),
                generation_store_path: input.desired.payload.generation_store_path.clone(),
                generation_blake3: input.desired.payload.generation_blake3.clone(),
                from_gen_store_path: Some(input.live.payload.current_gen_store_path.clone()),
            };
            verify_request.validate()?;
            validate_verify_result(&verify_request, receipt, max_receipt_bytes)?;
            if !receipt.passed {
                return Err(ConvergeDaemonError::ReceiptNotPassed {
                    generation_blake3: receipt.generation_blake3.clone(),
                    receipt_blake3: receipt.receipt_blake3.clone(),
                });
            }
            if receipt.receipt_blake3 != input.desired.payload.receipt_blake3 {
                return Err(ConvergeDaemonError::ReceiptDigestMismatch {
                    expected: input.desired.payload.receipt_blake3.clone(),
                    actual: receipt.receipt_blake3.clone(),
                });
            }
            true
        }
    };

    // 3. Plan host convergence (ENOSPC disk headroom, quorum, wave gating, staleness, skew).
    let planned_action = plan_host_convergence(&HostConvergenceInput {
        self_endpoint_id: input.self_endpoint_id,
        trusted_authority_keys: input.trusted_authority_keys,
        desired: input.desired,
        live: &input.live.payload,
        raft_quorum_ok: matches!(input.quorum_status, QuorumStatus::Healthy),
        earlier_waves_converged: matches!(input.wave_gate_status, WaveGateStatus::Ready),
        now_ms: input.now_ms,
        min_free_bytes: input.min_free_bytes,
        min_issued_ms: input.min_issued_ms,
        max_future_skew_ms: input.max_future_skew_ms,
        max_telemetry_age_ms: input.max_telemetry_age_ms,
    })?;

    // Defense-in-depth against re-switching onto the identical content-addressed Nix store path
    // even if authority metadata hashing differs from path hashing.
    let action = if input.live.payload.current_gen_store_path
        == input.desired.payload.generation_store_path
    {
        ConvergenceAction::AlreadyConverged
    } else {
        planned_action
    };

    let disk_health = evaluate_disk_health(
        input.live.payload.disk_free_bytes,
        input.live.payload.disk_total_bytes,
        input.min_free_bytes,
    );

    // 4. Acquire exclusive GC lock, fetch closure, and activate ONLY on ConvergenceAction::Converge.
    let (fetched_closure, activated_generation, status) = match action {
        ConvergenceAction::AlreadyConverged => (false, false, ConvergeTickStatus::AlreadyConverged),
        ConvergenceAction::Blocked { reason } => {
            (false, false, ConvergeTickStatus::Blocked { reason })
        }
        ConvergenceAction::Deferred { reason } => {
            (false, false, ConvergeTickStatus::Deferred { reason })
        }
        ConvergenceAction::Converge {
            generation_store_path,
            generation_blake3,
            receipt_blake3,
        } => {
            let _gc_lock = port.acquire_gc_lock()?;
            port.fetch_store_closure(&generation_store_path, &generation_blake3)?;
            let short_id = generation_blake3.get(..12).unwrap_or("target");
            let pending_marker = PendingSwitchMarker {
                target_gen_store_path: generation_store_path.clone(),
                generation_blake3: generation_blake3.clone(),
                prev_gen_store_path: input.live.payload.current_gen_store_path.clone(),
                switch_unit: format!("onixos-converged-switch-{short_id}"),
                issued_ms: input.desired.payload.issued_ms,
            };
            port.record_pending_switch(&pending_marker)?;
            port.activate_generation(&generation_store_path, &generation_blake3)?;
            (
                true,
                true,
                ConvergeTickStatus::Applied {
                    generation_store_path,
                    generation_blake3,
                    receipt_blake3,
                },
            )
        }
    };

    Ok(ConvergeTickOutcome {
        schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
        tick: input.tick,
        host: input.live.payload.host.clone(),
        endpoint_id: input.self_endpoint_id.to_owned(),
        evaluated_at_ms: input.now_ms,
        desired_config_rev: Some(input.desired.payload.config_rev.clone()),
        live_gen_blake3: input.live.payload.current_gen_blake3.clone(),
        disk_health,
        receipt_verified,
        fetched_closure,
        activated_generation,
        status,
    })
}
