//! Watchdog health-gate action execution and active canary rollout stepping.

use super::reconcile::{coordinator_principal, route_live_json_post};
use super::{
    AutonomousRolloutState, ExecutedWatchdogAction, MAX_RETAINED_ROLLOUT_EVALUATIONS,
    RolloutTickInput, RolloutTickReport,
};

pub(super) fn execute_watchdog_rollout_actions(
    service: &crate::api::Service,
    state: &mut AutonomousRolloutState,
    report: &RolloutTickReport,
    drained_probes: &[crate::gateway::core::IngestedWatchdogProbe],
    input: &RolloutTickInput,
    now_ms: u64,
    is_autonomous_reconcile: bool,
) {
    let principal = coordinator_principal(&service.config.machine);
    let enrolled_machines = service.config.machines();
    let mut mutated = false;

    for (idx, (host, action)) in report.watchdog_actions.iter().enumerate() {
        let matched_probe = drained_probes
            .iter()
            .find(|entry| entry.probe.host == *host)
            .map(|entry| (&entry.probe, entry.policy.clone()))
            .or_else(|| {
                input
                    .watchdog_probes
                    .iter()
                    .find(|probe| probe.host == *host)
                    .map(|probe| (probe, input.watchdog_policy.clone()))
            });
        let evaluation_summary = report
            .watchdog_evaluations
            .get(idx)
            .map(|eval| eval.summary.as_str())
            .unwrap_or("");

        match action {
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AutoRollback => {
                state.watchdog_auto_rollbacks_executed_total = state
                    .watchdog_auto_rollbacks_executed_total
                    .saturating_add(1);
                let canary_commands =
                    step_active_canary_on_watchdog(state, host, *action, matched_probe);
                let mut host_paused = false;
                if is_autonomous_reconcile && enrolled_machines.contains(host.as_str()) {
                    let reason = if evaluation_summary.is_empty() {
                        format!("watchdog auto-rollback for {host}")
                    } else {
                        format!("watchdog auto-rollback for {host}: {evaluation_summary}")
                    };
                    let pause_path = format!("/v1/machines/{host}/pause");
                    let payload = serde_json::json!({ "reason": reason });
                    match route_live_json_post(service, &principal, &pause_path, &payload, now_ms) {
                        Ok(_) => {
                            host_paused = true;
                            state.watchdog_paused_hosts.insert(host.clone());
                        }
                        Err(error) => {
                            crate::log::warn(
                                "dispatch.autonomous_rollout_pause_failed",
                                serde_json::json!({
                                    "observed_ms": now_ms,
                                    "host": host,
                                    "error": error,
                                }),
                            );
                        }
                    }
                }
                crate::log::warn(
                    "dispatch.autonomous_rollout_watchdog_rollback",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "host_paused": host_paused,
                        "canary_command_count": canary_commands.len(),
                        "summary": evaluation_summary,
                    }),
                );
                record_executed_watchdog_action(
                    state,
                    ExecutedWatchdogAction {
                        observed_ms: now_ms,
                        host: host.clone(),
                        action: *action,
                        host_paused,
                        host_resumed: false,
                        canary_commands,
                    },
                );
                mutated = true;
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave => {
                state.watchdog_wave_advances_executed_total = state
                    .watchdog_wave_advances_executed_total
                    .saturating_add(1);
                let canary_commands =
                    step_active_canary_on_watchdog(state, host, *action, matched_probe);
                let mut host_resumed = false;
                if is_autonomous_reconcile && state.watchdog_paused_hosts.remove(host) {
                    let resume_path = format!("/v1/machines/{host}/resume");
                    match route_live_json_post(
                        service,
                        &principal,
                        &resume_path,
                        &serde_json::json!({}),
                        now_ms,
                    ) {
                        Ok(_) => {
                            host_resumed = true;
                        }
                        Err(error) => {
                            state.watchdog_paused_hosts.insert(host.clone());
                            crate::log::warn(
                                "dispatch.autonomous_rollout_resume_failed",
                                serde_json::json!({
                                    "observed_ms": now_ms,
                                    "host": host,
                                    "error": error,
                                }),
                            );
                        }
                    }
                }
                crate::log::info(
                    "dispatch.autonomous_rollout_watchdog_advance",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "host_resumed": host_resumed,
                        "canary_command_count": canary_commands.len(),
                        "summary": evaluation_summary,
                    }),
                );
                record_executed_watchdog_action(
                    state,
                    ExecutedWatchdogAction {
                        observed_ms: now_ms,
                        host: host.clone(),
                        action: *action,
                        host_paused: false,
                        host_resumed,
                        canary_commands,
                    },
                );
                mutated = true;
            }
            kiln_fleet_core::canary_rollout::WatchdogRolloutAction::HoldAndRetry { .. } => {
                crate::log::info(
                    "dispatch.autonomous_rollout_watchdog_hold",
                    serde_json::json!({
                        "observed_ms": now_ms,
                        "host": host,
                        "action": action,
                    }),
                );
            }
        }
    }
    if mutated {
        service.notify_watch();
    }
}

fn step_active_canary_on_watchdog(
    state: &mut AutonomousRolloutState,
    host: &str,
    action: kiln_fleet_core::canary_rollout::WatchdogRolloutAction,
    matched_probe: Option<(
        &kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
        Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    )>,
) -> Vec<kiln_fleet_core::canary_rollout::RolloutCommand> {
    let Some(active) = state.active_canary_rollout.as_mut() else {
        return Vec::new();
    };
    let wave_idx = match active.machine.state {
        kiln_fleet_core::canary_rollout::RolloutState::AwaitingHealthProof { wave_idx }
        | kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { wave_idx } => wave_idx,
        _ => return Vec::new(),
    };
    let host_in_wave = active
        .machine
        .plan
        .waves
        .get(wave_idx)
        .is_some_and(|wave| wave.hosts.iter().any(|target| target.host == host));
    if !host_in_wave {
        return Vec::new();
    }
    let Some((probe, policy)) = matched_probe else {
        return Vec::new();
    };
    let mut emitted = Vec::new();
    match active.machine.handle_event(
        kiln_fleet_core::canary_rollout::RolloutEvent::WatchdogProbeReported {
            event_fence: active.fence_epoch,
            wave_idx,
            probe: probe.clone(),
            policy,
        },
    ) {
        Ok(cmds) => {
            active.emitted_commands.extend(cmds.iter().cloned());
            emitted.extend(cmds);
        }
        Err(error) => {
            crate::log::warn(
                "dispatch.autonomous_rollout_canary_step_failed",
                serde_json::json!({ "host": host, "wave_idx": wave_idx, "error": error.to_string() }),
            );
            return emitted;
        }
    }
    if matches!(
        action,
        kiln_fleet_core::canary_rollout::WatchdogRolloutAction::AdvanceNextWave
    ) && matches!(
        active.machine.state,
        kiln_fleet_core::canary_rollout::RolloutState::Advancing { .. }
    ) {
        match active.machine.handle_event(
            kiln_fleet_core::canary_rollout::RolloutEvent::AdvanceWave {
                event_fence: active.fence_epoch,
            },
        ) {
            Ok(cmds) => {
                active.emitted_commands.extend(cmds.iter().cloned());
                emitted.extend(cmds);
            }
            Err(error) => {
                crate::log::warn(
                    "dispatch.autonomous_rollout_canary_advance_failed",
                    serde_json::json!({ "host": host, "wave_idx": wave_idx, "error": error.to_string() }),
                );
            }
        }
    }
    emitted
}

fn record_executed_watchdog_action(
    state: &mut AutonomousRolloutState,
    executed: ExecutedWatchdogAction,
) {
    while state.recent_executed_watchdog_actions.len() >= MAX_RETAINED_ROLLOUT_EVALUATIONS {
        let _ = state.recent_executed_watchdog_actions.pop_front();
    }
    state.recent_executed_watchdog_actions.push_back(executed);
}
