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
pub(crate) const HTTP_WATCHDOG_PROBE_SCHEMA: &str = "kiln.fleet-watchdog-probe.v1";
pub(crate) const HTTP_WATCHDOG_PROBES_SCHEMA: &str = "kiln.fleet-watchdog-probes.v1";
pub(crate) const HTTP_ROLLOUT_STATUS_SCHEMA: &str = "kiln.fleet-rollout-status.v1";
const DEFAULT_SPECULATIVE_CAS_PUBLISH_TARGET: &str = "iroh-cas://fleet-cache";
const DEFAULT_LIVE_SPECULATIVE_REPO: &str = "onixcomputer/onix-core";
const DEFAULT_LIVE_HOST_PRIORITY: u32 = 100;

/// Structured evaluation error shared by HTTP and CLI planners.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RolloutPlanEvalError {
    pub(crate) status: u16,
    pub(crate) body: serde_json::Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeculativePlanWire {
    #[serde(default)]
    commit: Option<kiln_fleet_core::speculative_build::CommitEvent>,
    #[serde(default)]
    commit_rev: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    change_id: Option<String>,
    #[serde(default)]
    arches: Option<Vec<kiln_fleet_core::speculative_build::TargetArch>>,
    #[serde(default)]
    builders: Option<Vec<kiln_fleet_core::speculative_build::BuilderNode>>,
    #[serde(default)]
    use_live_fleet: bool,
    #[serde(default)]
    cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    #[serde(default)]
    default_cas_publish_target: Option<String>,
}

pub(crate) struct SpeculativePlanInput {
    pub(crate) commit: kiln_fleet_core::speculative_build::CommitEvent,
    pub(crate) builders: Option<Vec<kiln_fleet_core::speculative_build::BuilderNode>>,
    pub(crate) use_live_fleet: bool,
    pub(crate) cached_closures: Vec<kiln_fleet_core::speculative_build::CachedClosure>,
    pub(crate) default_cas_publish_target: Option<String>,
    target_arches: Option<Vec<kiln_fleet_core::speculative_build::TargetArch>>,
    synthesized_from_rev: bool,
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
    #[serde(default)]
    pub(crate) rising_tide_policy:
        Option<kiln_fleet_core::rising_tide_gate::RolloutRisingTidePolicy>,
    #[serde(default)]
    pub(crate) rising_tide_receipts:
        Vec<kiln_fleet_core::rising_tide_gate::RisingTideReceiptSummary>,
}

/// Live fleet host-readiness statuses and audit summary hydrated by the HTTP
/// service when `use_live_fleet: true`.
pub(crate) struct LiveCanaryFleetContext {
    pub(crate) hosts: Vec<kiln_fleet_core::canary_rollout::LiveHostGateStatus>,
    pub(crate) summary: serde_json::Value,
}

fn parse_utf8_body<T>(
    body: &[u8],
    code: &str,
    label: &str,
    parse: impl FnOnce(&str) -> Result<T, RolloutPlanEvalError>,
) -> Result<T, RolloutPlanEvalError> {
    let raw_json = std::str::from_utf8(body).map_err(|error| RolloutPlanEvalError {
        status: 400,
        body: serde_json::json!({
            "code": code,
            "error": format!("{label} request body is not UTF-8: {error}"),
        }),
    })?;
    parse(raw_json)
}

pub(crate) fn parse_speculative_plan_body(
    body: &[u8],
) -> Result<SpeculativePlanInput, RolloutPlanEvalError> {
    parse_utf8_body(
        body,
        "fleet_speculative_input",
        "speculative plan",
        parse_speculative_plan_str,
    )
}

fn parse_speculative_plan_str(
    raw_json: &str,
) -> Result<SpeculativePlanInput, RolloutPlanEvalError> {
    let wire: SpeculativePlanWire =
        serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_speculative_input",
                "error": format!("invalid speculative plan input JSON: {error}"),
            }),
        })?;
    match (wire.commit, wire.commit_rev) {
        (Some(_), Some(_)) => Err(RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_speculative_input",
                "error": "specify either `commit` or `commit_rev`, not both",
            }),
        }),
        (None, None) => Err(RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_speculative_input",
                "error": "speculative plan requires `commit` or `commit_rev`",
            }),
        }),
        (Some(commit), None) => {
            if wire.repo.is_some() || wire.change_id.is_some() {
                return Err(RolloutPlanEvalError {
                    status: 400,
                    body: serde_json::json!({
                        "code": "fleet_speculative_input",
                        "error": "`repo` and `change_id` may only be specified with `commit_rev`",
                    }),
                });
            }
            Ok(SpeculativePlanInput {
                commit,
                builders: wire.builders,
                use_live_fleet: wire.use_live_fleet,
                cached_closures: wire.cached_closures,
                default_cas_publish_target: wire.default_cas_publish_target,
                target_arches: wire.arches,
                synthesized_from_rev: false,
            })
        }
        (None, Some(rev)) => {
            if rev.is_empty()
                || rev
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            {
                return Err(RolloutPlanEvalError {
                    status: 400,
                    body: serde_json::json!({
                        "code": "fleet_speculative_input",
                        "error": "`commit_rev` must be a non-empty token without whitespace",
                    }),
                });
            }
            if !wire.use_live_fleet {
                return Err(RolloutPlanEvalError {
                    status: 400,
                    body: serde_json::json!({
                        "code": "fleet_speculative_input",
                        "error": "`commit_rev` shorthand requires `use_live_fleet: true`",
                    }),
                });
            }
            let commit_sha =
                kiln_fleet_core::GitRevision::parse(&rev).map_err(|_| RolloutPlanEvalError {
                    status: 400,
                    body: serde_json::json!({
                        "code": "fleet_speculative_input",
                        "error": "`commit_rev` must be a non-empty token without whitespace",
                    }),
                })?;
            let commit = kiln_fleet_core::speculative_build::CommitEvent {
                repo: wire
                    .repo
                    .unwrap_or_else(|| DEFAULT_LIVE_SPECULATIVE_REPO.to_owned()),
                change_id: wire.change_id.unwrap_or_else(|| rev.clone()),
                commit_sha,
                affected_hosts: Vec::new(),
            };
            Ok(SpeculativePlanInput {
                commit,
                builders: wire.builders,
                use_live_fleet: wire.use_live_fleet,
                cached_closures: wire.cached_closures,
                default_cas_publish_target: wire.default_cas_publish_target,
                target_arches: wire.arches,
                synthesized_from_rev: true,
            })
        }
    }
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
        let effective_commit = resolve_live_speculative_commit(input, &ctx.builders);
        let plan = kiln_fleet_core::speculative_build::plan_speculative_builds(
            &effective_commit,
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

fn resolve_live_speculative_commit(
    input: &SpeculativePlanInput,
    builders: &[kiln_fleet_core::speculative_build::BuilderNode],
) -> kiln_fleet_core::speculative_build::CommitEvent {
    let default_arches = [
        kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
        kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
    ];
    let allowed_arches: &[kiln_fleet_core::speculative_build::TargetArch] =
        match input.target_arches.as_deref() {
            Some(list) if !list.is_empty() => list,
            _ => &default_arches,
        };
    if input.synthesized_from_rev && input.commit.affected_hosts.is_empty() {
        let affected_hosts = builders
            .iter()
            .filter(|builder| allowed_arches.contains(&builder.arch))
            .map(|builder| kiln_fleet_core::speculative_build::AffectedHost {
                host: builder.machine.clone(),
                target_arch: builder.arch,
                priority: DEFAULT_LIVE_HOST_PRIORITY,
                cas_publish_target: None,
            })
            .collect();
        return kiln_fleet_core::speculative_build::CommitEvent {
            repo: input.commit.repo.clone(),
            change_id: input.commit.change_id.clone(),
            commit_sha: input.commit.commit_sha.clone(),
            affected_hosts,
        };
    }
    if let Some(filter) = input.target_arches.as_deref()
        && !filter.is_empty()
    {
        let affected_hosts = input
            .commit
            .affected_hosts
            .iter()
            .filter(|target| filter.contains(&target.target_arch))
            .cloned()
            .collect();
        return kiln_fleet_core::speculative_build::CommitEvent {
            repo: input.commit.repo.clone(),
            change_id: input.commit.change_id.clone(),
            commit_sha: input.commit.commit_sha.clone(),
            affected_hosts,
        };
    }
    input.commit.clone()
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

fn evaluate_local_plan<I>(
    raw_json: &str,
    parse: impl FnOnce(&str) -> Result<I, RolloutPlanEvalError>,
    evaluate: impl FnOnce(I) -> Result<serde_json::Value, RolloutPlanEvalError>,
) -> Result<serde_json::Value, serde_json::Value> {
    let input = parse(raw_json).map_err(|error| error.body)?;
    evaluate(input).map_err(|error| error.body)
}

pub(crate) fn evaluate_speculative_plan_local(
    raw_json: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    evaluate_local_plan(raw_json, parse_speculative_plan_str, |input| {
        evaluate_speculative_plan_parsed(&input, LOCAL_SPECULATIVE_SCHEMA, None)
    })
}

pub(crate) fn parse_canary_plan_body(body: &[u8]) -> Result<CanaryPlanInput, RolloutPlanEvalError> {
    parse_utf8_body(
        body,
        "fleet_canary_input",
        "canary plan",
        parse_canary_plan_str,
    )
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

    let rising_tide_decision = match input.rising_tide_policy {
        Some(policy) => {
            let gate = kiln_fleet_core::rising_tide_gate::RisingTideRolloutGate::new(policy);
            let decision = gate.evaluate(&input.rising_tide_receipts);
            if decision.is_denied() {
                return Err(RolloutPlanEvalError {
                    status: 409,
                    body: serde_json::json!({
                        "code": "fleet_canary_rising_tide_denied",
                        "error": decision.summary(),
                        "rising_tide_gate": decision,
                    }),
                });
            }
            Some(decision)
        }
        None if !input.rising_tide_receipts.is_empty() => {
            return Err(RolloutPlanEvalError {
                status: 400,
                body: serde_json::json!({
                    "code": "fleet_canary_rising_tide_input",
                    "error": "`rising_tide_receipts` requires an explicit `rising_tide_policy`",
                }),
            });
        }
        None => None,
    };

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
        if let Some(decision) = rising_tide_decision {
            obj.insert("rising_tide_gate".to_owned(), serde_json::json!(decision));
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
    evaluate_local_plan(raw_json, parse_canary_plan_str, |input| {
        evaluate_canary_plan_parsed(input, LOCAL_CANARY_SCHEMA, None)
    })
}

fn strip_live_flag(arguments: &[String]) -> Result<Vec<String>, super::super::args::Usage> {
    let live_count = arguments
        .iter()
        .filter(|arg| arg.as_str() == "--live")
        .count();
    if live_count == 0 {
        return Err(super::super::args::Usage("--live is required".into()));
    }
    if live_count > 1 {
        return Err(super::super::args::Usage("--live is repeated".into()));
    }
    Ok(arguments
        .iter()
        .filter(|arg| arg.as_str() != "--live")
        .cloned()
        .collect())
}

fn parse_arch_csv(
    raw: &str,
) -> Result<Vec<kiln_fleet_core::speculative_build::TargetArch>, super::super::args::Usage> {
    let mut arches = Vec::new();
    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(super::super::args::Usage(
                "--arch must be a non-empty comma-separated list of x86_64-linux,aarch64-linux"
                    .into(),
            ));
        }
        let arch = match token {
            "x86_64-linux" => kiln_fleet_core::speculative_build::TargetArch::X86_64Linux,
            "aarch64-linux" => kiln_fleet_core::speculative_build::TargetArch::Aarch64Linux,
            other => {
                return Err(super::super::args::Usage(format!(
                    "invalid --arch `{other}` (expected x86_64-linux or aarch64-linux)"
                )));
            }
        };
        if !arches.contains(&arch) {
            arches.push(arch);
        }
    }
    if arches.is_empty() {
        return Err(super::super::args::Usage(
            "--arch must specify at least one architecture".into(),
        ));
    }
    Ok(arches)
}

fn read_json_object_with_live_fleet(
    input_path: &str,
    io_error_code: &str,
    input_error_code: &str,
) -> Result<serde_json::Value, serde_json::Value> {
    let raw = std::fs::read_to_string(input_path).map_err(|error| {
        serde_json::json!({
            "code": io_error_code,
            "error": format!("failed to read {input_path}: {error}"),
        })
    })?;
    let mut value: serde_json::Value = serde_json::from_str(&raw).map_err(|error| {
        serde_json::json!({
            "code": input_error_code,
            "error": format!("invalid plan input JSON: {error}"),
        })
    })?;
    let Some(obj) = value.as_object_mut() else {
        return Err(serde_json::json!({
            "code": input_error_code,
            "error": "plan input JSON must be an object",
        }));
    };
    obj.insert("use_live_fleet".to_owned(), serde_json::json!(true));
    Ok(value)
}

pub(in crate::service::cmd) fn parse_speculative_plan_live(
    arguments: &[String],
) -> Result<Result<super::super::args::ParsedRequest, serde_json::Value>, super::super::args::Usage>
{
    if arguments.iter().any(|arg| arg.as_str() == "--local") {
        return Err(super::super::args::Usage(
            "speculative-plan accepts either --local or --live, not both".into(),
        ));
    }
    let filtered = strip_live_flag(arguments)?;
    let parsed = super::super::args::flags(
        &filtered,
        &[],
        &[
            "--rev",
            "--arch",
            "--repo",
            "--change-id",
            "--input",
            "--server",
        ],
    )?;
    let has_rev = parsed.contains_key("--rev");
    let has_input = parsed.contains_key("--input");
    if has_rev && has_input {
        return Err(super::super::args::Usage(
            "speculative-plan --live accepts either --rev or --input, not both".into(),
        ));
    }
    if !has_rev && !has_input {
        return Err(super::super::args::Usage(
            "speculative-plan --live requires --rev <REV> or --input <PATH>".into(),
        ));
    }
    let server = parsed.get("--server").cloned();
    if has_input {
        if parsed.contains_key("--arch")
            || parsed.contains_key("--repo")
            || parsed.contains_key("--change-id")
        {
            return Err(super::super::args::Usage(
                "--arch, --repo, and --change-id cannot be combined with --input".into(),
            ));
        }
        let input_path = super::super::args::required(&parsed, "--input")?;
        let body = match read_json_object_with_live_fleet(
            &input_path,
            "fleet_speculative_io",
            "fleet_speculative_input",
        ) {
            Ok(body) => body,
            Err(error) => return Ok(Err(error)),
        };
        return Ok(Ok(super::super::args::ParsedRequest {
            server,
            method: "POST",
            path: "/v1/fleet/speculative-plan".to_owned(),
            body: Some(body),
        }));
    }

    let rev = super::super::args::required(&parsed, "--rev")?;
    if rev.is_empty()
        || rev
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(super::super::args::Usage(
            "--rev must be a non-empty revision token without whitespace".into(),
        ));
    }
    let mut body = serde_json::json!({
        "commit_rev": rev,
        "use_live_fleet": true,
    });
    if let Some(raw_arches) = parsed.get("--arch") {
        let arches = parse_arch_csv(raw_arches)?;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("arches".to_owned(), serde_json::json!(arches));
        }
    }
    if let Some(repo) = parsed.get("--repo") {
        if repo.is_empty()
            || repo
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(super::super::args::Usage(
                "--repo must be a non-empty OWNER/REPO token".into(),
            ));
        }
        if let Some(obj) = body.as_object_mut() {
            obj.insert("repo".to_owned(), serde_json::json!(repo));
        }
    }
    if let Some(change_id) = parsed.get("--change-id") {
        if change_id.is_empty()
            || change_id
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(super::super::args::Usage(
                "--change-id must be a non-empty token".into(),
            ));
        }
        if let Some(obj) = body.as_object_mut() {
            obj.insert("change_id".to_owned(), serde_json::json!(change_id));
        }
    }

    Ok(Ok(super::super::args::ParsedRequest {
        server,
        method: "POST",
        path: "/v1/fleet/speculative-plan".to_owned(),
        body: Some(body),
    }))
}

pub(in crate::service::cmd) fn parse_canary_plan_live(
    arguments: &[String],
) -> Result<Result<super::super::args::ParsedRequest, serde_json::Value>, super::super::args::Usage>
{
    if arguments.iter().any(|arg| arg.as_str() == "--local") {
        return Err(super::super::args::Usage(
            "canary-plan accepts either --local or --live, not both".into(),
        ));
    }
    let filtered = strip_live_flag(arguments)?;
    let parsed = super::super::args::flags(&filtered, &["--input"], &["--server"])?;
    let input_path = super::super::args::required(&parsed, "--input")?;
    let body = match read_json_object_with_live_fleet(
        &input_path,
        "fleet_canary_io",
        "fleet_canary_input",
    ) {
        Ok(body) => body,
        Err(error) => return Ok(Err(error)),
    };
    Ok(Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/fleet/canary-plan".to_owned(),
        body: Some(body),
    }))
}

fn run_local_or_live_plan(
    arguments: &[String],
    command: &str,
    usage_hint: &str,
    run_local: impl FnOnce(&[String]) -> Result<i32, super::super::args::Usage>,
    parse_live: impl FnOnce(
        &[String],
    ) -> Result<
        Result<super::super::args::ParsedRequest, serde_json::Value>,
        super::super::args::Usage,
    >,
) -> Result<i32, super::super::args::Usage> {
    let has_local = arguments.iter().any(|arg| arg.as_str() == "--local");
    let has_live = arguments.iter().any(|arg| arg.as_str() == "--live");
    match (has_local, has_live) {
        (true, true) => Err(super::super::args::Usage(format!(
            "{command} accepts either --local or --live, not both"
        ))),
        (true, false) => run_local(arguments),
        (false, true) => match parse_live(arguments)? {
            Ok(request) => super::super::transport::execute_parsed(request),
            Err(error) => Ok(super::super::transport::refused(&error)),
        },
        (false, false) => Err(super::super::args::Usage(usage_hint.into())),
    }
}

pub(in crate::service::cmd) fn run_rollout_plan(
    is_canary: bool,
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    if is_canary {
        run_local_or_live_plan(
            arguments,
            "canary-plan",
            "canary-plan requires --local --input <PATH> or --live --input <PATH> [--server <URL>]",
            |args| {
                super::local_plan::run_local_plan(
                    args,
                    "canary-plan",
                    "fleet_canary_io",
                    evaluate_canary_plan_local,
                )
            },
            parse_canary_plan_live,
        )
    } else {
        run_local_or_live_plan(
            arguments,
            "speculative-plan",
            "speculative-plan requires --local --input <PATH> or --live --rev <REV> [--arch <ARCHES>] [--server <URL>]",
            |args| {
                super::local_plan::run_local_plan(
                    args,
                    "speculative-plan",
                    "fleet_speculative_io",
                    evaluate_speculative_plan_local,
                )
            },
            parse_speculative_plan_live,
        )
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchdogProbeEnvelope {
    probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
    #[serde(default)]
    policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
}

/// Strict parsed payload for `POST /v1/fleet/watchdog-probe`.
pub(crate) struct WatchdogProbeIngestInput {
    pub(crate) probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
    pub(crate) policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
}

pub(crate) fn parse_watchdog_probe_body(
    body: &[u8],
) -> Result<WatchdogProbeIngestInput, RolloutPlanEvalError> {
    parse_utf8_body(
        body,
        "fleet_watchdog_probe_input",
        "watchdog probe",
        parse_watchdog_probe_str,
    )
}

pub(crate) fn parse_watchdog_probe_str(
    raw_json: &str,
) -> Result<WatchdogProbeIngestInput, RolloutPlanEvalError> {
    let peek: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_watchdog_probe_input",
                "error": format!("invalid watchdog probe JSON: {error}"),
            }),
        })?;
    let Some(obj) = peek.as_object() else {
        return Err(RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_watchdog_probe_input",
                "error": "watchdog probe payload must be a JSON object",
            }),
        });
    };
    let input = if obj.contains_key("probe") {
        let envelope: WatchdogProbeEnvelope =
            serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
                status: 400,
                body: serde_json::json!({
                    "code": "fleet_watchdog_probe_input",
                    "error": format!("invalid watchdog probe envelope JSON: {error}"),
                }),
            })?;
        WatchdogProbeIngestInput {
            probe: envelope.probe,
            policy: envelope.policy,
        }
    } else {
        let probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe =
            serde_json::from_str(raw_json).map_err(|error| RolloutPlanEvalError {
                status: 400,
                body: serde_json::json!({
                    "code": "fleet_watchdog_probe_input",
                    "error": format!("invalid watchdog probe JSON: {error}"),
                }),
            })?;
        WatchdogProbeIngestInput {
            probe,
            policy: None,
        }
    };
    let host = input.probe.host.as_str();
    if host.is_empty()
        || host.len() > kiln_fleet_core::canary_rollout::MAX_ROLLOUT_TOKEN_BYTES
        || !host.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(RolloutPlanEvalError {
            status: 400,
            body: serde_json::json!({
                "code": "fleet_watchdog_probe_input",
                "error": "watchdog probe `host` must be a non-empty bounded ASCII token",
            }),
        });
    }
    Ok(input)
}

fn read_bounded_probe_bytes(
    reader: &mut dyn std::io::Read,
    source_label: &str,
) -> Result<Vec<u8>, serde_json::Value> {
    let limit = u64::try_from(crate::http::MAX_BODY_BYTES).unwrap_or(u64::MAX);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(reader, limit.saturating_add(1)),
        &mut raw,
    )
    .map_err(|error| {
        serde_json::json!({
            "code": "fleet_watchdog_probe_io",
            "error": format!("failed to read {source_label}: {error}"),
        })
    })?;
    if raw.len() > crate::http::MAX_BODY_BYTES {
        return Err(serde_json::json!({
            "code": "fleet_watchdog_probe_io",
            "error": format!("{source_label} exceeds {} bytes", crate::http::MAX_BODY_BYTES),
        }));
    }
    Ok(raw)
}

pub(in crate::service::cmd) fn parse_report_watchdog_probe_with_reader(
    arguments: &[String],
    stdin: &mut dyn std::io::Read,
) -> Result<Result<super::super::args::ParsedRequest, serde_json::Value>, super::super::args::Usage>
{
    let stdin_count = arguments
        .iter()
        .filter(|arg| arg.as_str() == "--stdin")
        .count();
    if stdin_count > 1 {
        return Err(super::super::args::Usage("--stdin is repeated".into()));
    }
    let has_stdin_flag = stdin_count == 1;
    let filtered: Vec<String> = arguments
        .iter()
        .filter(|arg| arg.as_str() != "--stdin")
        .cloned()
        .collect();
    let parsed = super::super::args::flags(&filtered, &[], &["--input", "--server"])?;
    let input_flag = parsed.get("--input").map(String::as_str);
    if has_stdin_flag && input_flag.is_some() {
        return Err(super::super::args::Usage(
            "report-watchdog-probe accepts either --input <PATH|-> or --stdin, not both".into(),
        ));
    }
    if !has_stdin_flag && input_flag.is_none() {
        return Err(super::super::args::Usage(
            "report-watchdog-probe requires --input <PATH|-> or --stdin".into(),
        ));
    }
    let raw = match input_flag {
        Some(path) if path != "-" => {
            let mut file = match std::fs::File::open(path) {
                Ok(file) => file,
                Err(error) => {
                    return Ok(Err(serde_json::json!({
                        "code": "fleet_watchdog_probe_io",
                        "error": format!("failed to open {path}: {error}"),
                    })));
                }
            };
            match read_bounded_probe_bytes(&mut file, path) {
                Ok(bytes) => bytes,
                Err(error) => return Ok(Err(error)),
            }
        }
        _ => match read_bounded_probe_bytes(stdin, "stdin") {
            Ok(bytes) => bytes,
            Err(error) => return Ok(Err(error)),
        },
    };
    if let Err(error) = parse_watchdog_probe_body(&raw) {
        return Ok(Err(error.body));
    }
    let body: serde_json::Value = match serde_json::from_slice(&raw) {
        Ok(value) => value,
        Err(error) => {
            return Ok(Err(serde_json::json!({
                "code": "fleet_watchdog_probe_input",
                "error": format!("invalid watchdog probe JSON: {error}"),
            })));
        }
    };
    Ok(Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: "/v1/fleet/watchdog-probe".to_owned(),
        body: Some(body),
    }))
}

pub(in crate::service::cmd) fn run_report_watchdog_probe(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    let mut stdin = std::io::stdin().lock();
    match parse_report_watchdog_probe_with_reader(arguments, &mut stdin)? {
        Ok(request) => super::super::transport::execute_parsed(request),
        Err(error) => Ok(super::super::transport::refused(&error)),
    }
}

pub(in crate::service::cmd) fn run_watchdog_probes(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    super::super::transport::get_simple(arguments, "/v1/fleet/watchdog-probes")
}

#[derive(Debug, PartialEq)]
pub(in crate::service::cmd) enum RolloutStatusCommand {
    Once(super::super::args::ParsedRequest),
    Follow(super::super::live::rollout_follow::RolloutFollowConfig),
}

fn parse_strict_u64_flag(
    parsed: &super::super::args::Flags,
    name: &str,
) -> Result<u64, super::super::args::Usage> {
    let raw = super::super::args::required(parsed, name)?;
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(super::super::args::Usage(format!(
            "{name} must be a non-negative integer"
        )));
    }
    raw.parse::<u64>()
        .map_err(|_| super::super::args::Usage(format!("{name} must be a non-negative integer")))
}

fn parse_bounded_u64_flag(
    parsed: &super::super::args::Flags,
    name: &str,
    min: u64,
    max: u64,
) -> Result<u64, super::super::args::Usage> {
    let value = parse_strict_u64_flag(parsed, name)?;
    if !(min..=max).contains(&value) {
        return Err(super::super::args::Usage(format!(
            "{name} must be between {min} and {max}"
        )));
    }
    Ok(value)
}

fn validate_rollout_host(raw: &str, name: &str) -> Result<String, super::super::args::Usage> {
    let max_len = super::super::live::rollout_follow::MAX_FOLLOW_HOST_BYTES;
    if raw.is_empty()
        || raw.len() > max_len
        || raw.starts_with('-')
        || !raw
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'/')
    {
        return Err(super::super::args::Usage(format!(
            "{name} must be a non-empty hostname (<= {max_len} bytes) without whitespace, control characters, '/', or leading '-'"
        )));
    }
    Ok(raw.to_owned())
}

pub(in crate::service::cmd) fn parse_rollout_status_command(
    arguments: &[String],
) -> Result<RolloutStatusCommand, super::super::args::Usage> {
    let mut parsed = super::super::args::Flags::new();
    let mut follow = false;
    let mut until_settled = false;
    let mut raw_hosts: Vec<String> = Vec::new();
    let mut iterator = arguments.iter();
    while let Some(name) = iterator.next() {
        match name.as_str() {
            "--follow" => {
                if follow {
                    return Err(super::super::args::Usage("--follow is repeated".into()));
                }
                follow = true;
            }
            "--until-settled" => {
                if until_settled {
                    return Err(super::super::args::Usage(
                        "--until-settled is repeated".into(),
                    ));
                }
                until_settled = true;
            }
            "--host" => {
                let value = iterator
                    .next()
                    .ok_or_else(|| super::super::args::Usage("--host needs a value".into()))?;
                raw_hosts.push(value.clone());
            }
            "--since-seq" | "--interval-ms" | "--max-polls" | "--server" => {
                super::super::args::insert_unique_flag(&mut parsed, name.as_str(), &mut iterator)?;
            }
            other => {
                return Err(super::super::args::Usage(format!(
                    "unknown argument {other}"
                )));
            }
        }
    }

    let since_seq = if parsed.contains_key("--since-seq") {
        Some(parse_strict_u64_flag(&parsed, "--since-seq")?)
    } else {
        None
    };

    if !follow {
        if parsed.contains_key("--interval-ms") {
            return Err(super::super::args::Usage(
                "--interval-ms requires --follow".into(),
            ));
        }
        if parsed.contains_key("--max-polls") {
            return Err(super::super::args::Usage(
                "--max-polls requires --follow".into(),
            ));
        }
        if !raw_hosts.is_empty() {
            return Err(super::super::args::Usage("--host requires --follow".into()));
        }
        if until_settled {
            return Err(super::super::args::Usage(
                "--until-settled requires --follow and --host <HOST>".into(),
            ));
        }
        let path = match since_seq {
            Some(seq) => format!("/v1/fleet/rollout/status?since_seq={seq}"),
            None => "/v1/fleet/rollout/status".to_owned(),
        };
        return Ok(RolloutStatusCommand::Once(
            super::super::args::ParsedRequest {
                server: parsed.get("--server").cloned(),
                method: "GET",
                path,
                body: None,
            },
        ));
    }

    let interval_ms = if parsed.contains_key("--interval-ms") {
        parse_bounded_u64_flag(
            &parsed,
            "--interval-ms",
            super::super::live::rollout_follow::MIN_FOLLOW_INTERVAL_MS,
            super::super::live::rollout_follow::MAX_FOLLOW_INTERVAL_MS,
        )?
    } else {
        super::super::live::rollout_follow::DEFAULT_FOLLOW_INTERVAL_MS
    };
    let max_polls = if parsed.contains_key("--max-polls") {
        Some(parse_bounded_u64_flag(
            &parsed,
            "--max-polls",
            super::super::live::rollout_follow::MIN_FOLLOW_MAX_POLLS,
            super::super::live::rollout_follow::MAX_FOLLOW_MAX_POLLS,
        )?)
    } else {
        None
    };

    let max_hosts = super::super::live::rollout_follow::MAX_FOLLOW_HOSTS;
    if raw_hosts.len() > max_hosts {
        return Err(super::super::args::Usage(format!(
            "--host may be specified at most {max_hosts} times"
        )));
    }
    let mut hosts = Vec::with_capacity(raw_hosts.len());
    let mut seen_hosts = std::collections::BTreeSet::new();
    for raw_host in &raw_hosts {
        let host = validate_rollout_host(raw_host, "--host")?;
        if !seen_hosts.insert(host.clone()) {
            return Err(super::super::args::Usage(format!(
                "duplicate --host `{host}`"
            )));
        }
        hosts.push(host);
    }

    if until_settled && hosts.is_empty() {
        return Err(super::super::args::Usage(
            "--until-settled requires at least one --host <HOST>".into(),
        ));
    }

    Ok(RolloutStatusCommand::Follow(
        super::super::live::rollout_follow::RolloutFollowConfig {
            server: parsed.get("--server").cloned(),
            initial_since_seq: since_seq,
            interval_ms,
            max_polls,
            hosts,
            until_settled,
        },
    ))
}

#[cfg(test)]
pub(in crate::service::cmd) fn parse_rollout_status(
    arguments: &[String],
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    match parse_rollout_status_command(arguments)? {
        RolloutStatusCommand::Once(request) => Ok(request),
        RolloutStatusCommand::Follow(_) => Err(super::super::args::Usage(
            "--follow is not supported in single-shot mode".into(),
        )),
    }
}

pub(in crate::service::cmd) fn run_rollout_status(
    arguments: &[String],
) -> Result<i32, super::super::args::Usage> {
    match parse_rollout_status_command(arguments)? {
        RolloutStatusCommand::Once(request) => super::super::transport::execute_parsed(request),
        RolloutStatusCommand::Follow(config) => super::super::live::rollout_follow::run(&config),
    }
}
