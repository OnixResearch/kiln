use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_ci_core::ci_scheduler::{CancelReason, StepExecutionState};
use kiln_types::{Alias, AttemptId, DEFAULT_MAX_ID_BYTES};

use crate::jobrunner::exec::cfg::DEFAULT_STEP_CONCURRENCY;
use crate::jobrunner::molten_dag::{
    MoltenDagExecutionSummary, MoltenDagHostPool, MoltenJobDagSession, canonical_step_output_value,
};
use crate::jobrunner::slice_and_triage::{
    AdmittedStepSchedule, BoundedStderrExcerpt, EnrichedJobTriageAction, JobSlicePlan,
    build_admitted_step_tracker, effective_step_retry_limit, job_step_stack_identity,
    resolve_job_slice_plan, triage_step_failure_with_mneme,
};
use crate::jobrunner::triage_store::{
    FailureHandoffRequest, JobFailureHandoffRecord, emit_and_submit_failure_handoff,
    load_mneme_memories, load_retry_history, persist_retry_history, resolve_state_dir,
    retry_history_key,
};

/// Detailed execution summary returned by [`run_job_detailed`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobExecutionReport {
    pub exit_code: i32,
    pub slice_plan: Option<JobSlicePlan>,
    pub executed_steps: Vec<String>,
    pub skipped_steps: Vec<String>,
    pub auto_retries: u32,
    pub handoffs: Vec<JobFailureHandoffRecord>,
    pub molten_summary: Option<MoltenDagExecutionSummary>,
}

struct StepContext<'a> {
    profile: &'a crate::worker::WorkerProfile,
    context: &'a crate::worker::SourceContext,
    source: &'a crate::jobrunner::exec::cfg::PreparedSource,
    service: &'a crate::worker::ServiceClient,
    binding: &'a crate::jobrunner::rpc::http::RunBinding,
    directory: &'a std::path::Path,
    cancellation: &'a AtomicBool,
    slice_plan: Option<&'a JobSlicePlan>,
    shared: &'a SharedJobState,
}

struct SharedJobState {
    total_artifact_bytes: Mutex<usize>,
    total_report_bytes: Mutex<usize>,
    log_uploads: Mutex<crate::jobrunner::rpc::LogUploads>,
    telemetry_sequences: Mutex<BTreeMap<String, u64>>,
}

impl SharedJobState {
    fn new() -> Self {
        Self {
            total_artifact_bytes: Mutex::new(0),
            total_report_bytes: Mutex::new(0),
            log_uploads: Mutex::new(crate::jobrunner::rpc::LogUploads::new()),
            telemetry_sequences: Mutex::new(BTreeMap::new()),
        }
    }
}

enum StepAttemptOutcome {
    Succeeded,
    Cancelled,
    Failed {
        code: i32,
        stderr_excerpt: BoundedStderrExcerpt,
    },
}

struct StepWorkerMessage {
    node_id: String,
    attempt_id: AttemptId,
    result: Result<StepAttemptOutcome, String>,
}

// r[impl kiln.web.worker]
// r[impl kiln.ci.jobrunner.slice_dag]
pub fn run_job(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &AtomicBool,
) -> Result<i32, String> {
    run_job_with_launch(profile, context, cancellation, &[], None)
}

/// Execute a job run while planning an exact affected slice from explicit
/// changed paths, `WorkerProfile`, `KILN_CHANGED_PATHS`, or `base_revision` /
/// `KILN_BASE_REVISION`, falling back to a full run when no change basis exists.
pub fn run_job_with_launch(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &AtomicBool,
    changed_paths: &[String],
    base_revision: Option<&str>,
) -> Result<i32, String> {
    let slice_plan = resolve_job_slice_plan(profile, context, changed_paths, base_revision)?;
    run_job_with_slice(profile, context, cancellation, slice_plan.as_ref())
}

/// Execute a job run with an optional pure affected-slice plan that narrows
/// execution targets when repository-relative changed paths stay within package
/// boundaries.
pub fn run_job_with_slice(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &AtomicBool,
    slice_plan: Option<&JobSlicePlan>,
) -> Result<i32, String> {
    Ok(run_job_detailed(profile, context, cancellation, slice_plan)?.exit_code)
}

pub(crate) fn run_job_detailed(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &AtomicBool,
    slice_plan: Option<&JobSlicePlan>,
) -> Result<JobExecutionReport, String> {
    if cancellation.load(Ordering::SeqCst) {
        return Ok(JobExecutionReport {
            exit_code: 130,
            slice_plan: slice_plan.cloned(),
            executed_steps: Vec::new(),
            skipped_steps: Vec::new(),
            auto_retries: 0,
            handoffs: Vec::new(),
            molten_summary: None,
        });
    }
    let _slot = crate::jobrunner::rpc::beat::acquire_slot(profile)?;
    let source = crate::jobrunner::exec::cfg::prepare(profile, context)?;
    let service = crate::worker::ServiceClient::new(profile)?;
    let binding = service.await_binding(profile, &source.resolution, cancellation)?;
    // r[impl kiln.untrusted.execution]
    if binding.is_untrusted() && !profile.untrusted_capable {
        return Err("untrusted run refused: worker is not declared untrusted-capable".into());
    }
    let directory = crate::jobrunner::exec::cfg::project_directory(
        &source.checkout,
        binding.project_root.as_deref(),
    )?;

    let Some(mut schedule) = build_admitted_step_tracker(profile, &binding, slice_plan)? else {
        let skipped_steps = profile
            .steps
            .iter()
            .map(|step| step.node_id.clone())
            .collect();
        return Ok(JobExecutionReport {
            exit_code: 0,
            slice_plan: slice_plan.cloned(),
            executed_steps: Vec::new(),
            skipped_steps,
            auto_retries: 0,
            handoffs: Vec::new(),
            molten_summary: None,
        });
    };

    let state_dir = resolve_state_dir(profile)?;
    let shared = SharedJobState::new();
    let step_ctx = StepContext {
        profile,
        context,
        source: &source,
        service: &service,
        binding: &binding,
        directory: &directory,
        cancellation,
        slice_plan,
        shared: &shared,
    };

    execute_dag_schedule(&step_ctx, &mut schedule, &state_dir, slice_plan)
}

// r[impl kiln.aspen_molten.job_dag_dataspace]
fn execute_dag_schedule(
    ctx: &StepContext<'_>,
    schedule: &mut AdmittedStepSchedule,
    state_dir: &std::path::Path,
    slice_plan: Option<&JobSlicePlan>,
) -> Result<JobExecutionReport, String> {
    let mut molten_session = MoltenJobDagSession::from_admitted_schedule(
        &ctx.binding.id,
        ctx.profile,
        schedule,
        slice_plan,
        &MoltenDagHostPool::local_default(),
    )?;
    let max_concurrency = ctx
        .profile
        .max_step_concurrency
        .unwrap_or(DEFAULT_STEP_CONCURRENCY)
        .max(1);
    let mut attempt_counter: u64 = 0;
    let mut in_flight: BTreeSet<String> = BTreeSet::new();
    let mut executed_steps: Vec<String> = Vec::new();
    let mut auto_retries: u32 = 0;
    let mut handoffs: Vec<JobFailureHandoffRecord> = Vec::new();
    let mut stop_dispatch = false;
    let mut failure_exit_code: Option<i32> = None;
    let mut cancelled_exit = false;
    let mut fatal_error: Option<String> = None;

    std::thread::scope(|scope| -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel::<StepWorkerMessage>();

        loop {
            if ctx.cancellation.load(Ordering::SeqCst) && !stop_dispatch {
                stop_dispatch = true;
                cancelled_exit = true;
            }

            if !stop_dispatch {
                let ready = collect_ready_pending_steps(schedule, &molten_session, &in_flight);
                for node_id in ready {
                    if in_flight.len() >= max_concurrency {
                        break;
                    }
                    let step = step_for_node(ctx.profile, schedule, &node_id)?;
                    let step_index = *schedule
                        .step_indices
                        .get(&node_id)
                        .ok_or_else(|| "admitted step index missing".to_owned())?;
                    let alias = Alias::new(node_id.clone())
                        .map_err(|err| format!("step alias invalid: {}", err.message))?;
                    attempt_counter = attempt_counter.saturating_add(1);
                    let attempt_id = build_attempt_id(&ctx.binding.attempt_id, attempt_counter)?;
                    schedule
                        .tracker
                        .start_step(&alias, attempt_id.clone())
                        .map_err(|err| {
                            format!("step tracker start failed ({}): {}", err.code, err.message)
                        })?;
                    molten_session.offload_step(&node_id, attempt_id.as_str())?;
                    in_flight.insert(node_id.clone());
                    spawn_step_attempt(
                        scope,
                        tx.clone(),
                        ctx,
                        step_index,
                        step,
                        node_id,
                        attempt_id,
                    );
                }
            }

            if in_flight.is_empty() {
                break;
            }

            let message = rx
                .recv()
                .map_err(|_| "jobrunner worker channel closed unexpectedly".to_owned())?;
            in_flight.remove(&message.node_id);

            let alias = Alias::new(message.node_id.clone())
                .map_err(|err| format!("step alias invalid: {}", err.message))?;
            let step = step_for_node(ctx.profile, schedule, &message.node_id)?;
            let step_index = *schedule
                .step_indices
                .get(&message.node_id)
                .ok_or_else(|| "admitted step index missing".to_owned())?;

            match message.result {
                Err(err) => {
                    let _ignored = schedule
                        .tracker
                        .complete_step(&alias, &message.attempt_id, false);
                    let _ignored = molten_session.record_step_failed(
                        &message.node_id,
                        message.attempt_id.as_str(),
                        1,
                        "fatal_step_error",
                        true,
                    );
                    schedule.tracker.cancel_downstream_pending(&alias);
                    stop_dispatch = true;
                    if fatal_error.is_none() {
                        fatal_error = Some(err);
                    }
                }
                Ok(StepAttemptOutcome::Cancelled) => {
                    let _ignored = schedule
                        .tracker
                        .request_cancel(&alias, CancelReason::UserRequested);
                    let _ignored = schedule
                        .tracker
                        .acknowledge_cancel(&alias, &message.attempt_id);
                    molten_session.record_step_failed(
                        &message.node_id,
                        message.attempt_id.as_str(),
                        130,
                        "cancelled",
                        true,
                    )?;
                    schedule.tracker.cancel_downstream_pending(&alias);
                    stop_dispatch = true;
                    cancelled_exit = true;
                }
                Ok(StepAttemptOutcome::Succeeded) => {
                    schedule
                        .tracker
                        .complete_step(&alias, &message.attempt_id, true)
                        .map_err(|err| {
                            format!(
                                "step tracker completion failed ({}): {}",
                                err.code, err.message
                            )
                        })?;
                    molten_session.record_step_completed(
                        &message.node_id,
                        message.attempt_id.as_str(),
                        canonical_step_output_value(&message.node_id, message.attempt_id.as_str(), 0),
                    )?;
                    executed_steps.push(message.node_id.clone());
                    let stack_identity =
                        job_step_stack_identity(ctx.binding, &message.node_id, slice_plan);
                    let retry_key =
                        retry_history_key(&ctx.binding.id, &message.node_id, &stack_identity);
                    let default_max = effective_step_retry_limit(step);
                    let mut history = load_retry_history(state_dir, &retry_key, default_max)?;
                    if history.prior_attempts > 0 || !history.previously_passed_on_same_snapshot {
                        history.previously_passed_on_same_snapshot = true;
                        persist_retry_history(state_dir, &retry_key, history, Some(0), None)?;
                    }
                }
                Ok(StepAttemptOutcome::Failed {
                    code,
                    stderr_excerpt,
                }) => {
                    schedule
                        .tracker
                        .complete_step(&alias, &message.attempt_id, false)
                        .map_err(|err| {
                            format!(
                                "step tracker failure recording failed ({}): {}",
                                err.code, err.message
                            )
                        })?;

                    let stack_identity =
                        job_step_stack_identity(ctx.binding, &message.node_id, slice_plan);
                    let retry_key =
                        retry_history_key(&ctx.binding.id, &message.node_id, &stack_identity);
                    let default_max = effective_step_retry_limit(step);
                    let mut history = load_retry_history(state_dir, &retry_key, default_max)?;
                    let memories = load_mneme_memories(ctx.profile, state_dir)?;
                    let action = triage_step_failure_with_mneme(
                        ctx.binding,
                        step,
                        code,
                        &stderr_excerpt,
                        &stack_identity,
                        &history,
                        &memories,
                    )
                    .map_err(|err| format!("step failure triage rejected: {err}"))?;

                    match &action {
                        EnrichedJobTriageAction::AutoRetry {
                            attempt_number,
                            spec,
                        } if !stop_dispatch && !ctx.cancellation.load(Ordering::SeqCst) => {
                            molten_session.record_step_failed(
                                &message.node_id,
                                message.attempt_id.as_str(),
                                code,
                                spec.failure_class.as_str(),
                                false,
                            )?;
                            history.prior_attempts = *attempt_number;
                            persist_retry_history(
                                state_dir,
                                &retry_key,
                                history,
                                Some(code),
                                Some(spec.failure_class.as_str()),
                            )?;
                            attempt_counter = attempt_counter.saturating_add(1);
                            let next_attempt_id =
                                build_attempt_id(&ctx.binding.attempt_id, attempt_counter)?;
                            schedule
                                .tracker
                                .retry_step(&alias, next_attempt_id.clone())
                                .map_err(|err| {
                                    format!(
                                        "step retry transition failed ({}): {}",
                                        err.code, err.message
                                    )
                                })?;
                            molten_session
                                .offload_step(&message.node_id, next_attempt_id.as_str())?;
                            auto_retries = auto_retries.saturating_add(1);
                            in_flight.insert(message.node_id.clone());
                            spawn_step_attempt(
                                scope,
                                tx.clone(),
                                ctx,
                                step_index,
                                step,
                                message.node_id,
                                next_attempt_id,
                            );
                        }
                        EnrichedJobTriageAction::AutoRetry { spec, .. } => {
                            molten_session.record_step_failed(
                                &message.node_id,
                                message.attempt_id.as_str(),
                                code,
                                spec.failure_class.as_str(),
                                true,
                            )?;
                            persist_retry_history(
                                state_dir,
                                &retry_key,
                                history,
                                Some(code),
                                Some(spec.failure_class.as_str()),
                            )?;
                            schedule.tracker.cancel_downstream_pending(&alias);
                            stop_dispatch = true;
                            if failure_exit_code.is_none() {
                                failure_exit_code = Some(code);
                            }
                        }
                        EnrichedJobTriageAction::AutoRebase { .. }
                        | EnrichedJobTriageAction::DispatchEnrichedRepair(_)
                        | EnrichedJobTriageAction::Escalate { .. } => {
                            let spec_ref = action.spec();
                            molten_session.record_step_failed(
                                &message.node_id,
                                message.attempt_id.as_str(),
                                code,
                                spec_ref.failure_class.as_str(),
                                true,
                            )?;
                            persist_retry_history(
                                state_dir,
                                &retry_key,
                                history,
                                Some(code),
                                Some(spec_ref.failure_class.as_str()),
                            )?;
                            let lineage = schedule
                                .tracker
                                .lineage(&alias)
                                .map(|entries| entries.to_vec())
                                .unwrap_or_default();
                            let handoff = emit_and_submit_failure_handoff(FailureHandoffRequest {
                                profile: ctx.profile,
                                binding: ctx.binding,
                                node_id: &message.node_id,
                                stack_identity: &stack_identity,
                                action: &action,
                                retry_history: history,
                                attempt_lineage: lineage,
                                state_dir,
                            })?;
                            handoffs.push(handoff);
                            schedule.tracker.cancel_downstream_pending(&alias);
                            stop_dispatch = true;
                            if failure_exit_code.is_none() {
                                failure_exit_code = Some(code);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })?;

    if let Some(err) = fatal_error {
        return Err(err);
    }

    let is_cancelled = cancelled_exit || ctx.cancellation.load(Ordering::SeqCst);
    let exit_code = if is_cancelled {
        130
    } else {
        failure_exit_code.unwrap_or(0)
    };
    molten_session.record_dag_terminal(exit_code, is_cancelled)?;

    Ok(JobExecutionReport {
        exit_code,
        slice_plan: slice_plan.cloned(),
        executed_steps,
        skipped_steps: schedule.skipped_steps.clone(),
        auto_retries,
        handoffs,
        molten_summary: Some(molten_session.summary()),
    })
}

fn collect_ready_pending_steps(
    schedule: &AdmittedStepSchedule,
    molten_session: &MoltenJobDagSession,
    in_flight: &BTreeSet<String>,
) -> Vec<String> {
    let mut ready = Vec::new();
    for node_id in molten_session.ready_steps(in_flight) {
        let Ok(alias) = Alias::new(node_id.clone()) else {
            continue;
        };
        if !matches!(
            schedule.tracker.state(&alias),
            Some(StepExecutionState::Pending)
        ) {
            continue;
        }
        let deps_succeeded = schedule
            .effective_deps
            .get(&node_id)
            .into_iter()
            .flat_map(|deps| deps.iter())
            .all(|dep_id| {
                Alias::new(dep_id.clone()).is_ok_and(|dep_alias| {
                    matches!(
                        schedule.tracker.state(&dep_alias),
                        Some(StepExecutionState::Succeeded { .. })
                    )
                })
            });
        if deps_succeeded {
            ready.push(node_id);
        }
    }
    ready
}

fn step_for_node<'a>(
    profile: &'a crate::worker::WorkerProfile,
    schedule: &AdmittedStepSchedule,
    node_id: &str,
) -> Result<&'a crate::worker::Step, String> {
    let idx = *schedule
        .step_indices
        .get(node_id)
        .ok_or_else(|| "step index missing".to_owned())?;
    profile
        .steps
        .get(idx)
        .ok_or_else(|| "step definition missing".to_owned())
}

fn build_attempt_id(base_attempt: &str, counter: u64) -> Result<AttemptId, String> {
    let candidate = format!("{base_attempt}-s{counter}");
    if candidate.len() <= DEFAULT_MAX_ID_BYTES
        && let Ok(id) = AttemptId::new(candidate)
    {
        return Ok(id);
    }
    let digest = blake3::hash(base_attempt.as_bytes()).to_hex().to_string();
    let short_hash = digest.get(..24).unwrap_or(digest.as_str());
    AttemptId::new(format!("att-{short_hash}-s{counter}"))
        .map_err(|err| format!("attempt id invalid: {}", err.message))
}

fn spawn_step_attempt<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    tx: std::sync::mpsc::Sender<StepWorkerMessage>,
    ctx: &'env StepContext<'env>,
    step_index: usize,
    step: &'env crate::worker::Step,
    node_id: String,
    attempt_id: AttemptId,
) {
    scope.spawn(move || {
        let result = run_step_attempt(ctx, step_index, step);
        let _ignored = tx.send(StepWorkerMessage {
            node_id,
            attempt_id,
            result,
        });
    });
}

fn run_step_attempt(
    ctx: &StepContext<'_>,
    step_index: usize,
    step: &crate::worker::Step,
) -> Result<StepAttemptOutcome, String> {
    let sequence = {
        let mut sequences = ctx
            .shared
            .telemetry_sequences
            .lock()
            .map_err(|_| "worker telemetry lock poisoned".to_owned())?;
        if sequences.len() >= ctx.profile.steps.len() && !sequences.contains_key(step.node_id.as_str())
        {
            return Err("worker telemetry sequence bound exceeded".into());
        }
        let next = sequences
            .get(step.node_id.as_str())
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("worker telemetry sequence exhausted")?;
        sequences.insert(step.node_id.clone(), next);
        next
    };

    let (cache_key, cache_observations) = restore_step_cache(ctx, step)?;
    let mut step_environment = crate::jobrunner::step_runtime_environment(
        step,
        ctx.context,
        ctx.binding.runbook.as_ref(),
    )?;
    if let Some(plan) = ctx.slice_plan {
        for (key, value) in plan.metadata_entries() {
            step_environment.entry(key.to_owned()).or_insert(value);
        }
    }
    let clock = crate::jobrunner::exec::io::StepClock::start()?;
    let target = crate::jobrunner::rpc::http::RunTarget {
        profile: ctx.profile,
        source: &ctx.source.resolution,
        binding: ctx.binding,
        node_id: &step.node_id,
    };
    let spec = crate::jobrunner::exec::proc::StepSpec {
        profile: ctx.profile,
        step,
        environment: &step_environment,
        checkout: &ctx.source.checkout,
        directory: ctx.directory,
        cancellation: ctx.cancellation,
        chunk_bytes: ctx.binding.log_bounds.maximum_chunk_bytes,
    };
    let mut stderr_excerpt = BoundedStderrExcerpt::new();
    let output = crate::jobrunner::exec::proc::execute_streamed_with_env(&spec, |chunk| {
        if chunk.stream == crate::jobrunner::exec::pipe::Stream::Stderr {
            stderr_excerpt.push_bytes(&chunk.bytes);
        }
        let mut log_uploads = ctx
            .shared
            .log_uploads
            .lock()
            .map_err(|_| "worker log upload lock poisoned".to_owned())?;
        ctx.service.upload_log_chunk(&target, chunk, &mut log_uploads)
    })?;

    let measurement = clock.finish(crate::jobrunner::exec::io::StepSummary {
        step_index: u32::try_from(step_index).map_err(|_| "worker step index exceeds bound")?,
        exit_code: output.code,
        cpu_time_us: output.cpu_time_us,
        peak_memory_bytes: output.peak_memory_bytes,
        cache: Vec::new(),
    });
    let ingress = publish_step_outputs(
        ctx,
        StepPublish {
            step,
            code: output.code,
            ingress: output.ingress,
            measurement,
            cache_key: cache_key.as_ref(),
            sequence,
        },
        cache_observations,
    );
    let final_code = crate::jobrunner::finish_step(output.code, ingress)?;
    if final_code == 0 {
        Ok(StepAttemptOutcome::Succeeded)
    } else if final_code == 130 && ctx.cancellation.load(Ordering::SeqCst) {
        Ok(StepAttemptOutcome::Cancelled)
    } else {
        Ok(StepAttemptOutcome::Failed {
            code: final_code,
            stderr_excerpt,
        })
    }
}

struct StepPublish<'a> {
    step: &'a crate::worker::Step,
    code: i32,
    ingress: Result<(), String>,
    measurement: Result<crate::telemetry::StepTelemetry, String>,
    cache_key: Option<&'a crate::cache::CacheKey>,
    sequence: u64,
}

fn publish_step_outputs(
    ctx: &StepContext<'_>,
    publish: StepPublish<'_>,
    mut cache_observations: Vec<crate::cache::CacheObservation>,
) -> Result<(), String> {
    // Reports must survive process failure and failed log/artifact ingress.
    let reports = {
        let mut total_report_bytes = ctx
            .shared
            .total_report_bytes
            .lock()
            .map_err(|_| "worker report budget lock poisoned".to_owned())?;
        ctx.service.upload_reports(
            &crate::jobrunner::exec::io::ReportBatch {
                profile: ctx.profile,
                source: &ctx.source.resolution,
                binding: ctx.binding,
                step: publish.step,
                checkout: &ctx.source.checkout,
            },
            &mut total_report_bytes,
        )
    };
    let artifacts = {
        let mut total_artifact_bytes = ctx
            .shared
            .total_artifact_bytes
            .lock()
            .map_err(|_| "worker artifact budget lock poisoned".to_owned())?;
        upload_step_artifacts(ctx, publish.step, &mut total_artifact_bytes)
    };
    let mut uploaded = publish.ingress.and(reports).and(artifacts);
    if publish.code == 0
        && uploaded.is_ok()
        && let (Some(config), Some(key)) = (&publish.step.cache, publish.cache_key)
    {
        let target = crate::worker::cache::TransferTarget {
            service: ctx.service,
            binding: ctx.binding,
            node_id: &publish.step.node_id,
            config,
            checkout: &ctx.source.checkout,
        };
        match crate::worker::cache::publish(&target, key, true) {
            Ok(observation) => cache_observations.push(observation),
            Err(error) => uploaded = Err(error),
        }
    }
    let telemetry = publish.measurement.and_then(|mut measured| {
        measured.cache = cache_observations;
        ctx.service.upload_telemetry(
            &crate::jobrunner::exec::io::TelemetryTarget {
                source: &ctx.source.resolution,
                binding: ctx.binding,
                node_id: &publish.step.node_id,
                sequence: publish.sequence,
            },
            measured,
        )
    });
    uploaded.and(telemetry)
}

fn restore_step_cache(
    ctx: &StepContext<'_>,
    step: &crate::worker::Step,
) -> Result<
    (
        Option<crate::cache::CacheKey>,
        Vec<crate::cache::CacheObservation>,
    ),
    String,
> {
    let mut observations = Vec::with_capacity(2);
    let Some(config) = step.cache.as_ref().filter(|_| !ctx.binding.is_untrusted()) else {
        return Ok((None, observations));
    };
    let target = crate::worker::cache::TransferTarget {
        service: ctx.service,
        binding: ctx.binding,
        node_id: &step.node_id,
        config,
        checkout: &ctx.source.checkout,
    };
    let (key, observation) = crate::worker::cache::restore(&target, &ctx.profile.project_id)?;
    let is_publish_permitted = observation.permits_publication();
    observations.push(observation);
    Ok((is_publish_permitted.then_some(key), observations))
}

fn upload_step_artifacts(
    ctx: &StepContext<'_>,
    step: &crate::worker::Step,
    total_artifact_bytes: &mut usize,
) -> Result<(), String> {
    let target = crate::jobrunner::rpc::http::RunTarget {
        profile: ctx.profile,
        source: &ctx.source.resolution,
        binding: ctx.binding,
        node_id: &step.node_id,
    };
    for artifact in &step.artifacts {
        let bytes = crate::worker::files::artifact(
            &ctx.source.checkout,
            artifact,
            ctx.profile.maximum_artifact_bytes,
        )?;
        *total_artifact_bytes = total_artifact_bytes
            .checked_add(bytes.len())
            .ok_or("worker artifact total overflow")?;
        if *total_artifact_bytes > ctx.profile.maximum_total_artifact_bytes {
            return Err("worker artifact total exceeds bound".into());
        }
        let name = artifact
            .file_name()
            .and_then(|segment| segment.to_str())
            .ok_or("worker artifact name invalid")?;
        ctx.service.upload(&target, name, &bytes)?;
    }
    Ok(())
}
