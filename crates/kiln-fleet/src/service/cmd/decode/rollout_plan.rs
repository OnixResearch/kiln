//! Pure planners invoking `kiln_fleet_core::{speculative_build, canary_rollout}`.
//!
//! Shared single source of truth for offline CLI (`--local`), HTTP
//! (`POST /v1/fleet/{speculative-plan,canary-plan}`), and MCP
//! (`kiln_speculative_plan`, `kiln_canary_plan`) evaluation, including
//! `onix-watchdog` health-gate evaluation and live Kiln fleet snapshot hydration.

const LOCAL_SPECULATIVE_SCHEMA: &str = "kiln.fleet-speculative-local.v1";
const LOCAL_CANARY_SCHEMA: &str = "kiln.fleet-canary-local.v1";
pub(crate) const HTTP_SPECULATIVE_SCHEMA: &str = "kiln.fleet-speculative.v1";
pub(crate) const HTTP_CANARY_SCHEMA: &str = "kiln.fleet-canary.v1";
const DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET: &str = "iroh-cas://fleet-cache";

/// Structured evaluation error shared by HTTP and CLI planners.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RolloutPlanEvalError {
    pub(crate) status: u16,
    pub(crate) body: serde_json::Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SpeculativePlanInput {
    pub(crate) commit: kiln_fleet_core::speculative_build::CommitEvent,
    #[serde(default)]
    pub(crate) builders: Option<Vec<kiln_fleet_core::speculative_build::BuilderNode>>,
    #[serde(default)]
    pub(crate) use_live_fleet: bool,
    #[serde(default)]
    pub(crate) cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    #[serde(default)]
    pub(crate) default_cas_publish_target: Option<String>,
}

/// Live fleet builder pool and audit summary hydrated by the HTTP service when
/// `use_live_fleet: true`.
pub(crate) struct LiveSpeculativeFleetContext {
    pub(crate) builders: Vec<kiln_fleet_core::speculative_build::BuilderNode>,
    pub(crate) summary: serde_json::Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CanaryPlanInput {
    pub(crate) plan: kiln_fleet_core::canary_rollout::RolloutPlan,
    #[serde(default)]
    pub(crate) events: Vec<kiln_fleet_core::canary_rollout::RolloutEvent>,
    #[serde(default)]
    pub(crate) watchdog_probes: Vec<kiln_fleet_core::canary_rollout::WatchdogHealthProbe>,
    #[serde(default)]
    pub(crate) watchdog_policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    #[serde(default)]
    pub(crate) use_live_fleet: bool,
}

/// Live fleet host-readiness statuses and audit summary hydrated by the HTTP
/// service when `use_live_fleet: true`.
pub(crate) struct LiveCanaryFleetContext {
    pub(crate) hosts: Vec<kiln_fleet_core::canary_rollout::LiveHostGateStatus>,
    pub(crate) summary: serde_json::Value,
}

pub(crate) fn parse_speculative_plan_body(
    body: &[u8],
) -> Result<SpeculativePlanInput, RolloutPlanEvalError> {
    let raw_json = std::str::from_utf8(body).map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": "fleet_speculative_input",
            "error": format!("speculative plan request body is not UTF-8: {error}"),
        }),
    })?;
    parse_speculative_plan_str(raw_json)
}

fn parse_speculative_plan_str(
    raw_json: &str,
) -> Result<SpeculativePlanInput, RolloutPlanEvalError> {
    serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": "fleet_speculative_input",
            "error": format!("invalid speculative plan input JSON: {error}"),
        }),
    })
}

pub(crate) fn evaluate_speculative_plan_parsed(
    input: &SpeculativePlanInput,
    schema: &str,
    live_fleet: Option<LiveSpeculativeFleetContext>,
) -> Result<serde_json::Value, RolloutPlanEvalError> {
    let (builders_slice, live_summary): (
        &[kiln_fleet_core::speculative_build::BuilderNode],
        Option<serde_json::Value>,
    ) = if input.use_live_fleet {
        let Some(ctx) = live_fleet else {
            return Err(RolloutPlanEvalError {
                status: 400,
                body: serde_json::json!({
                    "code": "fleet_speculative_input",
                    "error": "use_live_fleet requires a live Kiln fleet service (HTTP POST /v1/fleet/speculative-plan or MCP kiln_speculative_plan)",
                }),
            });
        };
        let default_cas = input
            .default_cas_publish_target
            .as_deref()
            .unwrap_or(DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET);
        let plan = kiln_fleet_core::speculative_build::plan_speculative_builds(
            &input.commit,
            &ctx.builders,
            &input.cached_closures,
            default_cas,
        )
        .map_err(|error| RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_speculative_invalid",
                "error": error.to_string(),
                "detail": error,
            }),
        })?;
        return Ok(build_speculative_response(schema, &plan, Some(ctx.summary)));
    } else {
        let Some(builders) = input.builders.as_deref() else {
            return Err(RolloutPlanEvalError {
                status: 400,
                body: serde_json::json!({
                    "code": "fleet_speculative_input",
                    "error": "speculative plan requires `builders` unless `use_live_fleet` is true",
                }),
            });
        };
        (builders, None)
    };

    let default_cas = input
        .default_cas_publish_target
        .as_deref()
        .unwrap_or(DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET);

    let plan = kiln_fleet_core::speculative_build::plan_speculative_builds(
        &input.commit,
        builders_slice,
        &input.cached_closures,
        default_cas,
    )
    .map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": "fleet_speculative_invalid",
            "error": error.to_string(),
            "detail": error,
        }),
    })?;

    Ok(build_speculative_response(schema, &plan, live_summary))
}

fn build_speculative_response(
    schema: &str,
    plan: &kiln_fleet_core::speculative_build::SpeculativeBuildPlan,
    live_fleet: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut response = serde_json::json!({
        "schema": schema,
        "repo": plan.repo,
        "change_id": plan.change_id,
        "commit_sha": plan.commit_sha,
        "job_count": plan.jobs.len(),
        "skipped_count": plan.skipped.len(),
        "jobs": plan.jobs,
        "skipped": plan.skipped,
    });
    if let Some(summary) = live_fleet
        && let Some(obj) = response.as_object_mut()
    {
        obj.insert("live_fleet".to_owned(), summary);
    }
    response
}

pub(crate) fn evaluate_speculative_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input = parse_speculative_plan_str(raw_json).map_err(|error| error.body)?;
    evaluate_speculative_plan_parsed(&input, LOCAL_SPECULATIVE_SCHEMA, None)
        .map_err(|error| error.body)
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

pub(crate) fn parse_canary_plan_body(body: &[u8]) -> Result<CanaryPlanInput, RolloutPlanEvalError> {
    let raw_json = std::str::from_utf8(body).map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": "fleet_canary_input",
            "error": format!("canary plan request body is not UTF-8: {error}"),
        }),
    })?;
    parse_canary_plan_str(raw_json)
}

fn parse_canary_plan_str(raw_json: &str) -> Result<CanaryPlanInput, RolloutPlanEvalError> {
    serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": "fleet_canary_input",
            "error": format!("invalid canary plan input JSON: {error}"),
        }),
    })
}

fn map_rollout_event_error(
    event_index: usize,
    error: kiln_fleet_core::canary_rollout::RolloutError,
) -> RolloutPlanEvalError {
    let (status, code) = match &error {
        kiln_fleet_core::canary_rollout::RolloutError::StaleFence { .. } => {
            (409, "fleet_canary_stale_fence")
        }
        kiln_fleet_core::canary_rollout::RolloutError::InvalidPlan { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::EmptyWaves
        | kiln_fleet_core::canary_rollout::RolloutError::EmptyWaveHosts { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::MissingHealthGates { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::DuplicateHost { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::DuplicateHealthGate { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::InvalidFenceEpoch
        | kiln_fleet_core::canary_rollout::RolloutError::InvalidWatchdogTimeout { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::InvalidTransition { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::WaveMismatch { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::UnknownHostInWave { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::UnexpectedHealthGate { .. }
        | kiln_fleet_core::canary_rollout::RolloutError::AlreadyTerminal => {
            (400, "fleet_canary_event_rejected")
        }
    };
    RolloutPlanEvalError {
        status,
        body: serde_json::json!({
            "code": code,
            "event_index": event_index,
            "error": error.to_string(),
            "detail": error,
        }),
    }
}

pub(crate) fn evaluate_canary_plan_parsed(
    input: CanaryPlanInput,
    schema: &str,
    live_fleet: Option<LiveCanaryFleetContext>,
) -> Result<serde_json::Value, RolloutPlanEvalError> {
    if input.use_live_fleet && live_fleet.is_none() {
        return Err(RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_canary_input",
                "error": "use_live_fleet requires a live Kiln fleet service (HTTP POST /v1/fleet/canary-plan or MCP kiln_canary_plan)",
            }),
        });
    }

    let mut machine = kiln_fleet_core::canary_rollout::CanaryRolloutMachine::new(input.plan)
        .map_err(|error| RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_canary_invalid_plan",
                "error": error.to_string(),
                "detail": error,
            }),
        })?;

    let mut commands = Vec::new();
    for (event_index, event) in input.events.into_iter().enumerate() {
        let emitted = if let Some(ctx) = live_fleet.as_ref() {
            machine.handle_event_with_live_fleet(event, &ctx.hosts)
        } else {
            machine.handle_event(event)
        }
        .map_err(|error| map_rollout_event_error(event_index, error))?;
        commands.extend(emitted);
    }

    let mut watchdog_evaluations: Vec<kiln_fleet_core::canary_rollout::WatchdogGateEvaluation> =
        Vec::new();
    if !input.watchdog_probes.is_empty() {
        let policy = input.watchdog_policy.unwrap_or_default();
        for (probe_index, probe) in input.watchdog_probes.iter().enumerate() {
            let active_wave_matches = match machine.state {
                kiln_fleet_core::canary_rollout::RolloutState::AwaitingHealthProof { wave_idx } => {
                    machine
                        .plan
                        .waves
                        .get(wave_idx)
                        .is_some_and(|w| w.hosts.iter().any(|h| h.host == probe.host))
                        .then_some(wave_idx)
                }
                kiln_fleet_core::canary_rollout::RolloutState::Pending
                | kiln_fleet_core::canary_rollout::RolloutState::Fencing
                | kiln_fleet_core::canary_rollout::RolloutState::DeployingWave { .. }
                | kiln_fleet_core::canary_rollout::RolloutState::Advancing { .. }
                | kiln_fleet_core::canary_rollout::RolloutState::Completed
                | kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack { .. } => {
                    None
                }
            };
            if let Some(wave_idx) = active_wave_matches {
                let (evaluation, emitted) = machine
                    .apply_watchdog_probe(machine.active_fence_epoch(), wave_idx, probe, &policy)
                    .map_err(|error| map_rollout_event_error(probe_index, error))?;
                watchdog_evaluations.push(evaluation);
                commands.extend(emitted);
            } else {
                watchdog_evaluations.push(
                    kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(probe, &policy),
                );
            }
        }
    }

    let halted_subsequent_waves: Vec<String> = match &machine.state {
        kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack {
            failed_wave,
            failed_host,
            ..
        } => {
            let blocked_before_deploy =
                failed_host == "none" || !machine.rolled_back_hosts.contains(failed_host);
            let start_wave = if blocked_before_deploy {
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

    let mut response = serde_json::json!({
        "schema": schema,
        "rollout_id": machine.plan.rollout_id,
        "commit_sha": machine.plan.commit_sha,
        "active_fence_epoch": machine.active_fence_epoch(),
        "state": machine.state,
        "commands": commands,
        "completed_waves": machine.completed_waves,
        "halted_subsequent_waves": halted_subsequent_waves,
        "rollback_hosts": machine.rolled_back_hosts,
    });
    if let Some(obj) = response.as_object_mut() {
        if !watchdog_evaluations.is_empty() {
            obj.insert(
                "watchdog_evaluations".to_owned(),
                serde_json::json!(watchdog_evaluations),
            );
        }
        if let Some(ctx) = live_fleet {
            obj.insert("live_fleet".to_owned(), ctx.summary);
        }
    }
    Ok(response)
}

pub(crate) fn evaluate_canary_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let input = parse_canary_plan_str(raw_json).map_err(|error| error.body)?;
    evaluate_canary_plan_parsed(input, LOCAL_CANARY_SCHEMA, None).map_err(|error| error.body)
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
