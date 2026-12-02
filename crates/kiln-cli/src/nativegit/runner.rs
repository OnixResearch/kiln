const NATIVE_GIT_TIMEOUT_MS: u64 = 120_000;
const NATIVE_GIT_STDOUT_BYTES: usize = 1024 * 1024;
const NATIVE_GIT_STDERR_BYTES: usize = 64 * 1024;
const NATIVE_GIT_POLL_MS: u64 = 25;
const NATIVE_GIT_TEARDOWN_MS: u64 = 2_000;

/// Supervise the complete owner operation, including credential helpers and
/// libgit2 read-back. A killed child leaves committed intents for reconciliation;
/// killing a thread would let an unacknowledged remote effect continue locally.
pub(crate) fn supervise(
    arguments: impl Iterator<Item = String>,
    context: &crate::runtime::ProcessContext,
) -> Result<String, String> {
    let cancellation = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&cancellation))
            .map_err(super::support::text)?;
    }
    let program = context
        .current_exe
        .clone()
        .ok_or_else(|| "cannot resolve current kiln executable path".to_owned())?;
    let current_dir = context
        .current_dir()
        .map(std::path::Path::to_path_buf)
        .map_err(str::to_owned)?;
    let output = bounded_exec::run_with_cancellation(
        bounded_exec::RunRequest {
            command: bounded_exec::CommandSpec {
                program,
                args: std::iter::once(std::ffi::OsString::from(crate::COMMAND_NATIVE_GIT_WORKER))
                    .chain(arguments.map(std::ffi::OsString::from))
                    .collect(),
                current_dir,
                environment_mode: bounded_exec::EnvironmentMode::Inherit,
                environment: Vec::new(),
                input: bounded_exec::Input::Null,
            },
            limits: bounded_exec::ExecutionLimits {
                timeout_ms: NATIVE_GIT_TIMEOUT_MS,
                stdin_max_bytes: 0,
                stdout_max_bytes: NATIVE_GIT_STDOUT_BYTES,
                stderr_max_bytes: NATIVE_GIT_STDERR_BYTES,
                poll_interval_ms: NATIVE_GIT_POLL_MS,
                teardown_timeout_ms: NATIVE_GIT_TEARDOWN_MS,
            },
            termination_scope: bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy: bounded_exec::OutcomePolicy::new(vec![0], true, true).map_err(
                |error| format!("native Git supervisor policy admission failed: {error:?}"),
            )?,
        },
        &cancellation,
    )
    .map_err(|error| {
        format!("native Git supervisor failed; possible effects remain unknown: {error}")
    })?;
    decode_disposition(output.disposition, output.stdout.bytes, output.stderr.bytes)
}

fn decode_disposition(
    disposition: bounded_exec::Disposition,
    stdout_bytes: Vec<u8>,
    stderr_bytes: Vec<u8>,
) -> Result<String, String> {
    match disposition {
        bounded_exec::Disposition::Succeeded => String::from_utf8(stdout_bytes)
            .map(|mut value| {
                if value.ends_with('\n') {
                    value.pop();
                }
                value
            })
            .map_err(super::support::text),
        bounded_exec::Disposition::ExitFailed => {
            let error = String::from_utf8(stderr_bytes).map_err(super::support::text)?;
            if error.is_empty() {
                Err("native Git child failed without an acknowledgement; reconcile the exact request".into())
            } else {
                Err(error)
            }
        }
        bounded_exec::Disposition::TimedOut => Err(
            "native Git deadline expired; possible effects remain unknown; reconcile the exact request"
                .into(),
        ),
        bounded_exec::Disposition::Cancelled => Err(
            "native Git cancelled; possible effects remain unknown; reconcile the exact request"
                .into(),
        ),
        bounded_exec::Disposition::OutputLimitExceeded(_) => Err(
            "native Git output exceeded its bound; possible effects remain unknown; reconcile the exact request"
                .into(),
        ),
    }
}
