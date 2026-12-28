//! Async Iroh fleet-state mesh daemon loop and peer allowlist/bootstrap wiring.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use iroh::{EndpointAddr, EndpointId};
use kiln_adapter_iroh::{
    DEFAULT_KV_EXPIRY_HORIZON, FleetStateError, FleetStateMesh, FleetStateMeshConfig,
    default_fleet_state_topic_id, evaluate_disk_health, load_iroh_secret_key_readonly,
    parse_ed25519_public_key_hex, parse_endpoint_id,
};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::config::{
    CONVERGE_DAEMON_REPORT_SCHEMA, CONVERGE_TICK_OUTCOME_SCHEMA, ConvergeDaemonConfig,
    ConvergeDaemonError, DEFAULT_FLEET_STATE_UDP_PORT, MAX_BOOTSTRAP_PEERS,
    MAX_RECORDED_OUTCOMES_USIZE, PendingSwitchOutcome,
};
use super::persistence::{load_persisted_watermark, save_persisted_watermark};
use super::ports::{ConvergeClock, ConvergeHostPort, FleetReadinessPort};
use super::reconcile::{
    ConvergeDaemonReport, ConvergeTickOutcome, ConvergeTickStatus, ReconcileTickInput,
    reconcile_convergence_tick,
};
use crate::ops_tools::iroh_converge::{
    IrohFleetConfig, IrohFleetPeerConfig, load_iroh_fleet_config, resolve_peer_udp_socket,
};

/// Run the live pull-based convergence loop over an already-bound [`FleetStateMesh`].
///
/// Loads any persisted monotonic replay watermark, gossips host-signed [`LiveHostTelemetry`],
/// syncs verified [`DesiredHostGeneration`] envelopes, reconciles via
/// [`reconcile_convergence_tick`], advances and atomically persists the replay watermark ONLY
/// after successful activation, and exits cleanly on `max_ticks` or `shutdown` signal.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid config, corrupt watermark, unrecoverable
/// clock/telemetry/mesh failures, or empty trusted authority set.
pub async fn run_convergence_daemon_on_mesh(
    mesh: &FleetStateMesh,
    config: &ConvergeDaemonConfig,
    trusted_authority_keys: &BTreeSet<String>,
    port: &dyn ConvergeHostPort,
    clock: &dyn ConvergeClock,
    readiness: &dyn FleetReadinessPort,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<ConvergeDaemonReport, ConvergeDaemonError> {
    config.validate()?;
    if trusted_authority_keys.is_empty() {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "trusted_authority_keys must not be empty".to_owned(),
        });
    }
    for key in trusted_authority_keys {
        let _verifying_key = parse_ed25519_public_key_hex(key, "trusted_authority_keys")?;
    }

    let mut min_issued_ms = match &config.watermark_path {
        Some(wm_path) => load_persisted_watermark(wm_path)?,
        None => None,
    };

    let self_endpoint_id = mesh.endpoint_id_hex();
    let op_timeout = Duration::from_millis(config.mesh_op_timeout_ms);
    let poll_interval = Duration::from_millis(config.poll_interval_ms);
    let receipt_enforcement = config.receipt_enforcement();

    let mut report = ConvergeDaemonReport {
        schema: CONVERGE_DAEMON_REPORT_SCHEMA.to_owned(),
        host: config.host.clone(),
        endpoint_id: self_endpoint_id.clone(),
        ticks_completed: 0,
        applied_count: 0,
        blocked_count: 0,
        deferred_count: 0,
        already_converged_count: 0,
        no_desired_count: 0,
        quarantined_count: 0,
        rejected_tick_count: 0,
        last_error: None,
        outcomes: Vec::new(),
    };
    let mut quarantined_failure: Option<(u64, String, String)> = None;

    loop {
        if *shutdown.borrow() {
            break;
        }
        let tick = report.ticks_completed.saturating_add(1);
        let now_ms = clock.now_ms()?;

        // Finalize any pending switch persisted before a self-restart mid-switch:
        // verifies post-switch health, disarms the dead-man rollback timer, and persists
        // the replay watermark (or quarantines on failure).
        let pending_still_switching = match port.finalize_pending_switch_if_present()? {
            Some(PendingSwitchOutcome::ConfirmedHealthy { marker }) => {
                let next_wm =
                    min_issued_ms.map_or(marker.issued_ms, |prev| prev.max(marker.issued_ms));
                if let Some(wm_path) = &config.watermark_path {
                    save_persisted_watermark(wm_path, next_wm)?;
                }
                min_issued_ms = Some(next_wm);
                false
            }
            Some(PendingSwitchOutcome::StillSwitching { .. }) => true,
            Some(PendingSwitchOutcome::FailedOrRolledBack { marker, reason }) => {
                quarantined_failure =
                    Some((marker.issued_ms, marker.generation_blake3, reason.clone()));
                report.last_error = Some(reason);
                false
            }
            None => false,
        };

        let live = port.collect_live_telemetry()?;
        let signed_live = timeout(op_timeout, mesh.publish_live_telemetry(live))
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "publish_live_telemetry".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        let desired_map = timeout(op_timeout, mesh.verified_desired_generations_at(now_ms))
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "verified_desired_generations_at".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        let verified_live = timeout(op_timeout, mesh.verified_live_telemetry())
            .await
            .map_err(|_| ConvergeDaemonError::Timeout {
                operation: "verified_live_telemetry".to_owned(),
                timeout_ms: config.mesh_op_timeout_ms,
            })??;

        if pending_still_switching {
            report.deferred_count = report.deferred_count.saturating_add(1);
        } else if let Some(desired) = desired_map.get(&self_endpoint_id) {
            let is_quarantined =
                quarantined_failure
                    .as_ref()
                    .is_some_and(|(q_issued, q_gen, _)| {
                        *q_issued == desired.payload.issued_ms
                            && *q_gen == desired.payload.generation_blake3
                    });
            if is_quarantined {
                let reason = quarantined_failure
                    .as_ref()
                    .map(|(_, _, r)| r.clone())
                    .unwrap_or_else(|| "previous convergence attempt failed".to_owned());
                let disk_health = evaluate_disk_health(
                    signed_live.payload.disk_free_bytes,
                    signed_live.payload.disk_total_bytes,
                    config.min_free_bytes,
                );
                report.quarantined_count = report.quarantined_count.saturating_add(1);
                if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                    report.outcomes.push(ConvergeTickOutcome {
                        schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
                        tick,
                        host: signed_live.payload.host.clone(),
                        endpoint_id: self_endpoint_id.clone(),
                        evaluated_at_ms: now_ms,
                        desired_config_rev: Some(desired.payload.config_rev.clone()),
                        live_gen_blake3: signed_live.payload.current_gen_blake3.clone(),
                        disk_health,
                        receipt_verified: false,
                        fetched_closure: false,
                        activated_generation: false,
                        status: ConvergeTickStatus::Quarantined {
                            generation_blake3: desired.payload.generation_blake3.clone(),
                            issued_ms: desired.payload.issued_ms,
                            reason,
                        },
                    });
                }
            } else {
                let loaded_receipt = port.load_qemu_receipt(
                    &desired.payload.generation_blake3,
                    &desired.payload.receipt_blake3,
                );
                let tick_result = match loaded_receipt {
                    Ok(receipt_opt) => {
                        let quorum_status = readiness.quorum_status(now_ms, &verified_live);
                        let wave_gate_status = readiness.wave_gate_status(
                            desired.payload.rollout_wave,
                            now_ms,
                            &verified_live,
                            &desired_map,
                        );
                        reconcile_convergence_tick(
                            &ReconcileTickInput {
                                tick,
                                self_endpoint_id: &self_endpoint_id,
                                trusted_authority_keys,
                                desired,
                                live: &signed_live,
                                qemu_receipt: receipt_opt.as_ref(),
                                receipt_enforcement,
                                quorum_status,
                                wave_gate_status,
                                now_ms,
                                min_free_bytes: config.min_free_bytes,
                                min_issued_ms,
                                max_future_skew_ms: config.max_future_skew_ms,
                                max_telemetry_age_ms: config.max_telemetry_age_ms,
                            },
                            port,
                        )
                    }
                    Err(err) => Err(err),
                };

                match tick_result {
                    Ok(outcome) => {
                        match &outcome.status {
                            ConvergeTickStatus::Applied { .. } => {
                                report.applied_count = report.applied_count.saturating_add(1);
                                let next_wm = desired.payload.issued_ms;
                                if let Some(wm_path) = &config.watermark_path {
                                    save_persisted_watermark(wm_path, next_wm)?;
                                }
                                min_issued_ms = Some(next_wm);
                                quarantined_failure = None;
                            }
                            ConvergeTickStatus::Blocked { .. } => {
                                report.blocked_count = report.blocked_count.saturating_add(1);
                            }
                            ConvergeTickStatus::Deferred { .. } => {
                                report.deferred_count = report.deferred_count.saturating_add(1);
                            }
                            ConvergeTickStatus::AlreadyConverged => {
                                report.already_converged_count =
                                    report.already_converged_count.saturating_add(1);
                            }
                            ConvergeTickStatus::NoDesiredState => {
                                report.no_desired_count = report.no_desired_count.saturating_add(1);
                            }
                            ConvergeTickStatus::Quarantined { .. } => {
                                report.quarantined_count =
                                    report.quarantined_count.saturating_add(1);
                            }
                        }
                        if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                            report.outcomes.push(outcome);
                        }
                    }
                    Err(err) => {
                        let detail = err.to_string();
                        if matches!(
                            err,
                            ConvergeDaemonError::HostPort { .. }
                                | ConvergeDaemonError::Timeout { .. }
                        ) {
                            quarantined_failure = Some((
                                desired.payload.issued_ms,
                                desired.payload.generation_blake3.clone(),
                                detail.clone(),
                            ));
                        }
                        report.rejected_tick_count = report.rejected_tick_count.saturating_add(1);
                        report.last_error = Some(detail);
                    }
                }
            }
        } else {
            let disk_health = evaluate_disk_health(
                signed_live.payload.disk_free_bytes,
                signed_live.payload.disk_total_bytes,
                config.min_free_bytes,
            );
            report.no_desired_count = report.no_desired_count.saturating_add(1);
            if report.outcomes.len() < MAX_RECORDED_OUTCOMES_USIZE {
                report.outcomes.push(ConvergeTickOutcome {
                    schema: CONVERGE_TICK_OUTCOME_SCHEMA.to_owned(),
                    tick,
                    host: signed_live.payload.host.clone(),
                    endpoint_id: self_endpoint_id.clone(),
                    evaluated_at_ms: now_ms,
                    desired_config_rev: None,
                    live_gen_blake3: signed_live.payload.current_gen_blake3.clone(),
                    disk_health,
                    receipt_verified: false,
                    fetched_closure: false,
                    activated_generation: false,
                    status: ConvergeTickStatus::NoDesiredState,
                });
            }
        }

        report.ticks_completed = tick;
        if let Some(limit) = config.max_ticks
            && report.ticks_completed >= limit
        {
            break;
        }

        tokio::select! {
            () = sleep(poll_interval) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }

    Ok(report)
}

/// Bind a live [`FleetStateMesh`] from `config`, verify that `--iroh-secret-key` matches
/// the manifest's `self_endpoint_id` fail-closed, execute [`run_convergence_daemon_on_mesh`],
/// and shut down the mesh cleanly within `config.shutdown_timeout_ms` without discarding
/// run errors.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] if config/manifest/key binding, mesh bind, loop execution,
/// or bounded shutdown fails.
pub async fn run_convergence_daemon(
    config: &ConvergeDaemonConfig,
    port: &dyn ConvergeHostPort,
    clock: &dyn ConvergeClock,
    readiness: &dyn FleetReadinessPort,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<ConvergeDaemonReport, ConvergeDaemonError> {
    config.validate()?;
    let Some(key_path) = &config.iroh_secret_key_path else {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "iroh_secret_key_path is required so host signing key is bound to manifest self endpoint_id".to_owned(),
        });
    };

    let fleet = load_iroh_fleet_config(&config.fleet_manifest_path).map_err(|err| {
        ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        }
    })?;
    let manifest_self_id =
        fleet
            .resolve_self_endpoint_id()
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
    let secret_key =
        load_iroh_secret_key_readonly(key_path).map_err(|err| ConvergeDaemonError::Io {
            path: key_path.display().to_string(),
            detail: err.to_string(),
        })?;
    let key_public_hex = secret_key.public().to_string();
    if key_public_hex != manifest_self_id {
        return Err(ConvergeDaemonError::FleetState(
            FleetStateError::SignerEndpointMismatch {
                signer: key_public_hex,
                endpoint_id: manifest_self_id,
            },
        ));
    }

    let trusted_authority_keys = fleet
        .resolved_authority_set(&config.trusted_authority_keys)
        .map_err(|err| ConvergeDaemonError::InvalidConfig {
            reason: err.to_string(),
        })?;

    let (allowed_peers, bootstrap_addrs) = build_allowlist_and_bootstrap(&fleet)?;
    let mesh_config = FleetStateMeshConfig {
        topic_id: default_fleet_state_topic_id(),
        trusted_authority_keys: trusted_authority_keys.clone(),
        allowed_peers,
        relay_enabled: config.relay_enabled,
        bind_loopback_only: config.bind_loopback_only,
        anti_entropy_interval: Duration::from_millis(config.poll_interval_ms.clamp(200, 30_000)),
        fast_anti_entropy_interval: Duration::from_millis(config.poll_interval_ms.clamp(40, 5_000)),
        kv_expiry_horizon: DEFAULT_KV_EXPIRY_HORIZON,
    };

    let op_timeout = Duration::from_millis(config.mesh_op_timeout_ms);
    let mesh = timeout(
        op_timeout,
        FleetStateMesh::bind_with_secret_key(secret_key, mesh_config, &bootstrap_addrs),
    )
    .await
    .map_err(|_| ConvergeDaemonError::Timeout {
        operation: "FleetStateMesh::bind_with_secret_key".to_owned(),
        timeout_ms: config.mesh_op_timeout_ms,
    })??;

    let run_res = run_convergence_daemon_on_mesh(
        &mesh,
        config,
        &trusted_authority_keys,
        port,
        clock,
        readiness,
        shutdown,
    )
    .await;

    let shutdown_timeout = Duration::from_millis(config.shutdown_timeout_ms);
    let shutdown_res = match timeout(shutdown_timeout, mesh.shutdown()).await {
        Ok(res) => res.map_err(ConvergeDaemonError::FleetState),
        Err(_) => Err(ConvergeDaemonError::Timeout {
            operation: "FleetStateMesh::shutdown".to_owned(),
            timeout_ms: config.shutdown_timeout_ms,
        }),
    };

    // Never discard an underlying run error if shutdown also fails or times out.
    let report = run_res?;
    shutdown_res?;
    Ok(report)
}

fn build_allowlist_and_bootstrap(
    fleet: &IrohFleetConfig,
) -> Result<(BTreeSet<EndpointId>, Vec<EndpointAddr>), ConvergeDaemonError> {
    let self_endpoint_hex =
        fleet
            .resolve_self_endpoint_id()
            .map_err(|err| ConvergeDaemonError::InvalidConfig {
                reason: err.to_string(),
            })?;
    let mut allowed = BTreeSet::new();
    let self_id = parse_endpoint_id(&self_endpoint_hex, "self_endpoint_id")?;
    let _inserted = allowed.insert(self_id);

    let mut bootstrap = Vec::new();
    for peer in &fleet.peers {
        let ep_hex =
            peer.effective_endpoint_id()
                .map_err(|err| ConvergeDaemonError::InvalidConfig {
                    reason: err.to_string(),
                })?;
        let ep_id = parse_endpoint_id(ep_hex, "peer.endpoint_id")?;
        if allowed.len() >= MAX_BOOTSTRAP_PEERS && !allowed.contains(&ep_id) {
            return Err(ConvergeDaemonError::InvalidConfig {
                reason: format!("fleet peer count exceeds maximum {MAX_BOOTSTRAP_PEERS}"),
            });
        }
        let _inserted = allowed.insert(ep_id);
        if ep_id == self_id {
            continue;
        }
        if let Some(sock_addr) = resolve_peer_fleet_state_socket(peer)?
            && bootstrap.len() < MAX_BOOTSTRAP_PEERS
        {
            bootstrap.push(EndpointAddr::new(ep_id).with_ip_addr(sock_addr));
        }
    }

    Ok((allowed, bootstrap))
}

fn resolve_peer_fleet_state_socket(
    peer: &IrohFleetPeerConfig,
) -> Result<Option<SocketAddr>, ConvergeDaemonError> {
    let fallback_port = peer.iroh_port.unwrap_or(DEFAULT_FLEET_STATE_UDP_PORT);
    resolve_peer_udp_socket(peer, "fleet_state", fallback_port)
        .map_err(|reason| ConvergeDaemonError::InvalidConfig { reason })
}
