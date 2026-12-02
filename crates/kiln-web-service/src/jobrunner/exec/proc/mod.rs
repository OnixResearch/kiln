mod isolate;
mod spawn;
#[cfg(test)]
mod tests;

pub(crate) struct StepOutput {
    pub(crate) code: i32,
    #[cfg(test)]
    pub(crate) stdout: bounded_exec::CapturedOutput,
    #[cfg(test)]
    pub(crate) stderr: bounded_exec::CapturedOutput,
    pub(crate) ingress: Result<(), String>,
    pub(crate) cpu_time_us: Option<u64>,
    pub(crate) peak_memory_bytes: Option<u64>,
}

pub(crate) struct SandboxSpec<'a> {
    pub(crate) profile: &'a crate::jobrunner::exec::cfg::WorkerProfile,
    pub(crate) step: &'a crate::jobrunner::exec::cfg::Step,
    pub(crate) environment: &'a std::collections::BTreeMap<String, String>,
    pub(crate) checkout: &'a std::path::Path,
    pub(crate) directory: &'a std::path::Path,
    pub(crate) usage: &'a std::path::Path,
}

pub(crate) struct StepSpec<'a> {
    pub(crate) profile: &'a crate::jobrunner::exec::cfg::WorkerProfile,
    pub(crate) step: &'a crate::jobrunner::exec::cfg::Step,
    pub(crate) environment: &'a std::collections::BTreeMap<String, String>,
    pub(crate) checkout: &'a std::path::Path,
    pub(crate) directory: &'a std::path::Path,
    pub(crate) cancellation: &'a std::sync::atomic::AtomicBool,
    pub(crate) chunk_bytes: usize,
}

pub(crate) fn sandbox_command(
    spec: &SandboxSpec<'_>,
) -> Result<(std::path::PathBuf, Vec<String>), String> {
    isolate::command(spec)
}

#[cfg(test)]
pub(crate) fn execute(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    step: &crate::jobrunner::exec::cfg::Step,
    checkout: &std::path::Path,
    cancellation: &std::sync::atomic::AtomicBool,
) -> Result<StepOutput, String> {
    execute_streamed(
        &StepSpec {
            profile,
            step,
            environment: &step.environment,
            checkout,
            directory: checkout,
            cancellation,
            chunk_bytes: crate::jobrunner::exec::pipe::MAX_CHUNK_BYTES,
        },
        |_| Ok(()),
    )
}

/// The calling thread owns ingress. Reader threads and their fixed-capacity
/// channel apply backpressure; a failed upload is never retried, but readers
/// continue draining until Bounded Exec completes owned-process teardown.
#[cfg(test)]
pub(crate) fn execute_streamed(
    spec: &StepSpec<'_>,
    upload: impl FnMut(&crate::jobrunner::exec::pipe::Chunk) -> Result<(), String>,
) -> Result<StepOutput, String> {
    execute_streamed_with_env(spec, upload)
}

pub(crate) fn execute_streamed_with_env(
    spec: &StepSpec<'_>,
    upload: impl FnMut(&crate::jobrunner::exec::pipe::Chunk) -> Result<(), String>,
) -> Result<StepOutput, String> {
    spawn::execute_with_clock(spec, crate::host::clock(), upload)
}
