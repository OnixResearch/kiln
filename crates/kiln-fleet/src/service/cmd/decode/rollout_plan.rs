//! Pure offline CLI planners invoking `kiln_fleet_core::{speculative_build, canary_rollout}`.
//!
//! Enables hermetic local/CI evaluation of multi-arch speculative build
//! dispatch and canary-gated fleet rollout transitions without a live server.

const LOCAL_SPECULATIVE_SCHEMA: &str = "kiln.fleet-speculative-local.v1";
const LOCAL_CANARY_SCHEMA: &str = "kiln.fleet-canary-local.v1";
const DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET: &str = "iroh-cas://fleet-cache";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalSpeculativeInput {
    commit: kiln_fleet_core::speculative_build::CommitEvent,
    builders: Vec<kiln_fleet_core::speculative_build::BuilderNode>,
    #[serde(default)]
    cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    #[serde(default)]
    default_cas_publish_target: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalCanaryInput {
    plan: kiln_fleet_core::canary_rollout::RolloutPlan,
    #[serde(default)]
    events: Vec<kiln_fleet_core::canary_rollout::RolloutEvent>,
}

pub(in crate::service::cmd) fn evaluate_speculative_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input: LocalSpeculativeInput = serde_json::from_str(raw_json).map_err(|error| {
        serde_json::json!({
            "code": "fleet_speculative_input",
            "error": format!("invalid speculative plan input JSON: {error}"),
        })
    })?;

    let default_cas = input
        .default_cas_publish_target
        .as_deref()
        .unwrap_or(DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET);

    let plan = kiln_fleet_core::speculative_build::plan_speculative_builds(
        &input.commit,
        &input.builders,
        &input.cached_closures,
        default_cas,
    )
    .map_err(|error| {
        serde_json::json!({
            "code": "fleet_speculative_invalid",
            "error": error.to_string(),
            "detail": error,
        })
    })?;

    Ok(serde_json::json!({
        "schema": LOCAL_SPECULATIVE_SCHEMA,
        "repo": plan.repo,
        "change_id": plan.change_id,
        "commit_sha": plan.commit_sha,
        "job_count": plan.jobs.len(),
        "skipped_count": plan.skipped.len(),
        "jobs": plan.jobs,
        "skipped": plan.skipped,
    }))
}

pub(in crate::service::cmd) fn run_speculative_plan_local(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    let raw = match super::local_plan::read_local_input(
        arguments,
        "speculative-plan",
        "fleet_speculative_io",
    )? {
        Ok(content) => content,
        Err(error) => return Ok(super::super::transport::refused(&error)),
    };
    match evaluate_speculative_plan_local(&raw) {
        Ok(plan) => {
            println!("{plan}");
            Ok(super::super::EXIT_OK)
        }
        Err(error) => Ok(super::super::transport::refused(&error)),
    }
}

pub(in crate::service::cmd) fn evaluate_canary_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input: LocalCanaryInput = serde_json::from_str(raw_json).map_err(|error| {
        serde_json::json!({
            "code": "fleet_canary_input",
            "error": format!("invalid canary plan input JSON: {error}"),
        })
    })?;

    let mut machine = kiln_fleet_core::canary_rollout::CanaryRolloutMachine::new(input.plan)
        .map_err(|error| {
            serde_json::json!({
                "code": "fleet_canary_invalid_plan",
                "error": error.to_string(),
                "detail": error,
            })
        })?;

    let mut commands = Vec::new();
    for (event_index, event) in input.events.into_iter().enumerate() {
        let emitted = machine.handle_event(event).map_err(|error| {
            let code = match &error {
                kiln_fleet_core::canary_rollout::RolloutError::StaleFence { .. } => {
                    "fleet_canary_stale_fence"
                }
                kiln_fleet_core::canary_rollout::RolloutError::InvalidPlan { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::EmptyWaves
                | kiln_fleet_core::canary_rollout::RolloutError::EmptyWaveHosts { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::MissingHealthGates { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::DuplicateHost { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::DuplicateHealthGate { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::InvalidFenceEpoch
                | kiln_fleet_core::canary_rollout::RolloutError::InvalidWatchdogTimeout {
                    ..
                }
                | kiln_fleet_core::canary_rollout::RolloutError::InvalidTransition { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::WaveMismatch { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::UnknownHostInWave { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::UnexpectedHealthGate { .. }
                | kiln_fleet_core::canary_rollout::RolloutError::AlreadyTerminal => {
                    "fleet_canary_event_rejected"
                }
            };
            serde_json::json!({
                "code": code,
                "event_index": event_index,
                "error": error.to_string(),
                "detail": error,
            })
        })?;
        commands.extend(emitted);
    }

    let halted_subsequent_waves: Vec<String> = match &machine.state {
        kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack {
            failed_wave,
            failed_host,
            ..
        } => {
            let start_wave = if failed_host == "none" {
                *failed_wave
            } else {
                failed_wave.saturating_add(1)
            };
            machine
                .plan
                .waves
                .get(start_wave..)
                .unwrap_or(&[])
                .iter()
                .map(|wave| wave.name.clone())
                .collect()
        }
        kiln_fleet_core::canary_rollout::RolloutState::Pending
        | kiln_fleet_core::canary_rollout::RolloutState::Fencing
        | kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { .. }
        | kiln_fleet_core::canary_rollout::RolloutState::AwaitingHealthProof { .. }
        | kiln_fleet_core::canary_rollout::RolloutState::Advancing { .. }
        | kiln_fleet_core::canary_rollout::RolloutState::Completed => Vec::new(),
    };

    Ok(serde_json::json!({
        "schema": LOCAL_CANARY_SCHEMA,
        "rollout_id": machine.plan.rollout_id,
        "commit_sha": machine.plan.commit_sha,
        "active_fence_epoch": machine.active_fence_epoch(),
        "state": machine.state,
        "commands": commands,
        "completed_waves": machine.completed_waves,
        "halted_subsequent_waves": halted_subsequent_waves,
        "rollback_hosts": machine.rolled_back_hosts,
    }))
}

pub(in crate::service::cmd) fn run_canary_plan_local(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    let raw =
        match super::local_plan::read_local_input(arguments, "canary-plan", "fleet_canary_io")? {
            Ok(content) => content,
            Err(error) => return Ok(super::super::transport::refused(&error)),
        };
    match evaluate_canary_plan_local(&raw) {
        Ok(result) => {
            println!("{result}");
            Ok(super::super::EXIT_OK)
        }
        Err(error) => Ok(super::super::transport::refused(&error)),
    }
}
