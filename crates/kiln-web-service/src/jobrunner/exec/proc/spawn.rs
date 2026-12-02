fn build_request(
    spec: &super::StepSpec<'_>,
    endpoints: &crate::jobrunner::exec::pipe::Endpoints,
) -> Result<bounded_exec::RunRequest, String> {
    let (isolated_program, isolated_args) = super::sandbox_command(&super::SandboxSpec {
        profile: spec.profile,
        step: spec.step,
        environment: spec.environment,
        checkout: spec.checkout,
        directory: spec.directory,
        usage: &endpoints.usage_path,
    })?;
    let (program, args) =
        crate::jobrunner::exec::pipe::helper_command(&crate::jobrunner::exec::pipe::HelperSpec {
            stdout: &endpoints.stdout_path,
            stderr: &endpoints.stderr_path,
            program: &isolated_program,
            argv: &isolated_args,
            usage: &endpoints.usage_path,
            limits: spec.profile.execution.as_ref(),
        })?;
    let environment = if spec.profile.execution.is_some() {
        Vec::new()
    } else {
        spec.environment
            .iter()
            .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
            .collect()
    };
    Ok(bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program,
            args,
            current_dir: spec.directory.to_path_buf(),
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment,
            input: bounded_exec::Input::Null,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms: spec.profile.command_timeout_ms,
            stdin_max_bytes: 1,
            stdout_max_bytes: spec.profile.maximum_output_bytes,
            stderr_max_bytes: spec.profile.maximum_output_bytes,
            poll_interval_ms: spec.profile.poll_interval_ms,
            teardown_timeout_ms: spec.profile.teardown_timeout_ms,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: bounded_exec::OutcomePolicy::new(vec![0], true, true)
            .map_err(|_| "worker process policy invalid")?,
    })
}

fn collect_captures(
    readers: Vec<std::thread::ScopedJoinHandle<'_, Result<bounded_exec::CapturedOutput, String>>>,
    ingress: &mut Result<(), String>,
) -> Result<(bounded_exec::CapturedOutput, bounded_exec::CapturedOutput), String> {
    let mut captures = Vec::with_capacity(2);
    for reader in readers {
        match reader.join().map_err(|_| "worker stream thread failed")? {
            Ok(capture) => captures.push(capture),
            Err(error) => {
                if ingress.is_ok() {
                    *ingress = Err(error);
                }
                captures.push(bounded_exec::CapturedOutput {
                    bytes: Vec::new(),
                    observed_bytes: 0,
                    truncated: false,
                });
            }
        }
    }
    let mut iter = captures.into_iter();
    let stdout = iter.next().ok_or("worker stdout capture missing")?;
    let stderr = iter.next().ok_or("worker stderr capture missing")?;
    Ok((stdout, stderr))
}

fn compute_exit_code(
    output: &bounded_exec::ExecutionOutput,
    is_stdout_truncated: bool,
    is_stderr_truncated: bool,
) -> i32 {
    match output.completion {
        bounded_exec::Completion::Cancelled => 130,
        bounded_exec::Completion::TimedOut => 124,
        bounded_exec::Completion::Exited => {
            let code = output
                .exit_code
                .unwrap_or_else(|| output.signal.map_or(1, |signal| 128 + signal))
                .clamp(0, 255);
            if code == 0 && (is_stdout_truncated || is_stderr_truncated) {
                125
            } else {
                code
            }
        }
    }
}

fn read_resources(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    usage_path: &std::path::Path,
    completion: bounded_exec::Completion,
    code: i32,
) -> Option<crate::jobrunner::exec::pipe::ResourceRecord> {
    // Cancellation/timeout can terminate the accounting adapter before it
    // writes. Unknown usage stays absent rather than guessed from the host.
    if completion != bounded_exec::Completion::Exited
        || (profile.execution.is_some() && code == 126)
    {
        return None;
    }
    // 126 is the reserved accountant/launcher failure exit. Never
    // consume a preexisting metrics file after failed publication.
    crate::worker::files::regular(usage_path, 4096, false)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<crate::jobrunner::exec::pipe::ResourceRecord>(&bytes).ok()
        })
        .filter(|record| record.exit_code == code)
}

fn finish_output(
    spec: &super::StepSpec<'_>,
    usage_path: &std::path::Path,
    output: &bounded_exec::ExecutionOutput,
    captures: (bounded_exec::CapturedOutput, bounded_exec::CapturedOutput),
    ingress: Result<(), String>,
) -> super::StepOutput {
    let (stdout, stderr) = captures;
    let code = compute_exit_code(output, stdout.truncated, stderr.truncated);
    let resources = read_resources(spec.profile, usage_path, output.completion, code);
    eprintln!(
        "kiln worker: step {} completed; exit={} stdout_truncated={} stderr_truncated={}",
        spec.step.node_id, code, stdout.truncated, stderr.truncated,
    );
    super::StepOutput {
        code,
        #[cfg(test)]
        stdout,
        #[cfg(test)]
        stderr,
        ingress,
        cpu_time_us: resources.as_ref().map(|r| r.cpu_time_us),
        peak_memory_bytes: resources.as_ref().map(|r| r.peak_memory_bytes),
    }
}

struct ReaderContext<'a> {
    limit: usize,
    chunk_bytes: usize,
    teardown_ms: u64,
    done: &'a std::sync::atomic::AtomicBool,
    clock: crate::host::Clock,
}

fn start_readers<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    endpoints: &'env crate::jobrunner::exec::pipe::Endpoints,
    context: ReaderContext<'env>,
    sender: std::sync::mpsc::SyncSender<crate::jobrunner::exec::pipe::Chunk>,
) -> Vec<std::thread::ScopedJoinHandle<'scope, Result<bounded_exec::CapturedOutput, String>>> {
    let ReaderContext {
        limit,
        chunk_bytes,
        teardown_ms,
        done,
        clock,
    } = context;
    let pairs = [
        (
            &endpoints.stdout,
            crate::jobrunner::exec::pipe::Stream::Stdout,
            sender.clone(),
            clock.clone(),
        ),
        (
            &endpoints.stderr,
            crate::jobrunner::exec::pipe::Stream::Stderr,
            sender,
            clock,
        ),
    ];
    pairs
        .into_iter()
        .map(|(listener, stream, tx, reader_clock)| {
            scope.spawn(move || {
                crate::jobrunner::exec::pipe::read_stream(
                    &crate::jobrunner::exec::pipe::ReadSpec {
                        listener,
                        stream,
                        limit,
                        chunk_bytes,
                        teardown_ms,
                        done,
                        clock: reader_clock,
                    },
                    tx,
                )
            })
        })
        .collect()
}

pub(super) fn execute_with_clock(
    spec: &super::StepSpec<'_>,
    clock: crate::host::Clock,
    mut upload: impl FnMut(&crate::jobrunner::exec::pipe::Chunk) -> Result<(), String>,
) -> Result<super::StepOutput, String> {
    if spec.chunk_bytes == 0 {
        return Err("worker log chunk bound invalid".into());
    }
    let chunk_bytes = spec
        .chunk_bytes
        .min(crate::jobrunner::exec::pipe::MAX_CHUNK_BYTES);
    let endpoints = crate::jobrunner::exec::pipe::Endpoints::new()?;
    let request = build_request(spec, &endpoints)?;
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let supervisor = scope.spawn(|| {
            let result = bounded_exec::run_with_cancellation(request, spec.cancellation);
            done.store(true, std::sync::atomic::Ordering::Release);
            result
        });
        let (sender, receiver) = std::sync::mpsc::sync_channel(8);
        let readers = start_readers(
            scope,
            &endpoints,
            ReaderContext {
                limit: spec.profile.maximum_output_bytes,
                chunk_bytes,
                teardown_ms: spec.profile.teardown_timeout_ms,
                done: &done,
                clock,
            },
            sender,
        );
        let mut ingress = Ok(());
        for chunk in receiver {
            if ingress.is_ok() {
                ingress = upload(&chunk);
            }
        }
        let output = supervisor
            .join()
            .map_err(|_| "worker supervisor thread failed")?
            .map_err(|_| "worker process execution failed")?;
        let captures = collect_captures(readers, &mut ingress)?;
        Ok(finish_output(
            spec,
            &endpoints.usage_path,
            &output,
            captures,
            ingress,
        ))
    })
}
