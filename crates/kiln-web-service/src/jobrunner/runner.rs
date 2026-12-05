struct StepContext<'a> {
    profile: &'a crate::worker::WorkerProfile,
    context: &'a crate::worker::SourceContext,
    source: &'a crate::jobrunner::exec::cfg::PreparedSource,
    service: &'a crate::worker::ServiceClient,
    binding: &'a crate::jobrunner::rpc::http::RunBinding,
    directory: &'a std::path::Path,
    cancellation: &'a std::sync::atomic::AtomicBool,
    slice_plan: Option<&'a crate::jobrunner::slice_and_triage::JobSlicePlan>,
}

struct JobState<'a> {
    total_artifact_bytes: usize,
    total_report_bytes: usize,
    log_uploads: crate::jobrunner::rpc::LogUploads,
    telemetry_sequences: std::collections::BTreeMap<&'a str, u64>,
    last_failure_triage: Option<crate::jobrunner::slice_and_triage::JobTriageAction>,
}

// r[impl kiln.web.worker]
pub fn run_job(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &std::sync::atomic::AtomicBool,
) -> Result<i32, String> {
    run_job_with_slice(profile, context, cancellation, None)
}

/// Execute a job run with an optional pure affected-slice plan that narrows
/// execution targets when repository-relative changed paths stay within package
/// boundaries.
pub fn run_job_with_slice(
    profile: &crate::worker::WorkerProfile,
    context: &crate::worker::SourceContext,
    cancellation: &std::sync::atomic::AtomicBool,
    slice_plan: Option<&crate::jobrunner::slice_and_triage::JobSlicePlan>,
) -> Result<i32, String> {
    if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(130);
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
    let step_ctx = StepContext {
        profile,
        context,
        source: &source,
        service: &service,
        binding: &binding,
        directory: &directory,
        cancellation,
        slice_plan,
    };
    let mut state = JobState {
        total_artifact_bytes: 0,
        total_report_bytes: 0,
        log_uploads: crate::jobrunner::rpc::LogUploads::new(),
        telemetry_sequences: std::collections::BTreeMap::new(),
        last_failure_triage: None,
    };
    for (step_index, step) in profile.steps.iter().enumerate() {
        if !crate::jobrunner::slice_and_triage::step_selected_for_execution(
            &step.node_id,
            binding.nodes.iter().map(|node| node.id.as_str()),
            slice_plan,
        ) {
            continue;
        }
        if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(130);
        }
        let code = run_step(&step_ctx, &mut state, step_index, step)?;
        if code != 0 {
            if let Some(triage) = state.last_failure_triage.as_ref() {
                // Fixed worker-owned classification labels only; never format
                // child output, credentials, or provider error payloads.
                eprintln!(
                    "kiln worker: step failure triaged class={} action={}",
                    triage.spec().failure_class.as_str(),
                    triage.kind_label(),
                );
            }
            return Ok(code);
        }
        if cancellation.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(130);
        }
    }
    Ok(0)
}

fn run_step<'a>(
    ctx: &StepContext<'a>,
    state: &mut JobState<'a>,
    step_index: usize,
    step: &'a crate::worker::Step,
) -> Result<i32, String> {
    let sequence = state
        .telemetry_sequences
        .get(step.node_id.as_str())
        .copied()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("worker telemetry sequence exhausted")?;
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
    let mut stderr_excerpt = crate::jobrunner::slice_and_triage::BoundedStderrExcerpt::new();
    let output = crate::jobrunner::exec::proc::execute_streamed_with_env(&spec, |chunk| {
        if chunk.stream == crate::jobrunner::exec::pipe::Stream::Stderr {
            stderr_excerpt.push_bytes(&chunk.bytes);
        }
        ctx.service
            .upload_log_chunk(&target, chunk, &mut state.log_uploads)
    })?;
    if output.code != 0 {
        state.last_failure_triage =
            crate::jobrunner::slice_and_triage::record_step_failure_triage(
                ctx.binding,
                step,
                output.code,
                &stderr_excerpt,
                ctx.slice_plan,
                &kiln_core::failure_triage::RetryHistory::default(),
            );
    }
    let measurement = clock.finish(crate::jobrunner::exec::io::StepSummary {
        step_index: u32::try_from(step_index).map_err(|_| "worker step index exceeds bound")?,
        exit_code: output.code,
        cpu_time_us: output.cpu_time_us,
        peak_memory_bytes: output.peak_memory_bytes,
        cache: Vec::new(),
    });
    let ingress = publish_step_outputs(
        ctx,
        state,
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
    if state.telemetry_sequences.len() >= ctx.profile.steps.len()
        && !state
            .telemetry_sequences
            .contains_key(step.node_id.as_str())
    {
        return Err("worker telemetry sequence bound exceeded".into());
    }
    state
        .telemetry_sequences
        .insert(step.node_id.as_str(), sequence);
    crate::jobrunner::finish_step(output.code, ingress)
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
    state: &mut JobState<'_>,
    publish: StepPublish<'_>,
    mut cache_observations: Vec<crate::cache::CacheObservation>,
) -> Result<(), String> {
    // Reports must survive process failure and failed log/artifact ingress.
    let reports = ctx.service.upload_reports(
        &crate::jobrunner::exec::io::ReportBatch {
            profile: ctx.profile,
            source: &ctx.source.resolution,
            binding: ctx.binding,
            step: publish.step,
            checkout: &ctx.source.checkout,
        },
        &mut state.total_report_bytes,
    );
    let artifacts = upload_step_artifacts(ctx, publish.step, &mut state.total_artifact_bytes);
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
