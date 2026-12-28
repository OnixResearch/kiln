//! Bounded, zero-zombie child-process runner for [`crate::SwarmClient`].
//!
//! Every spawned child is wrapped in [`ReapingChild`], whose [`Drop`]
//! implementation unconditionally terminates and reaps the child so no
//! `<defunct>` zombie process can ever leak across normal exit, timeout,
//! cancellation, error, or unwind paths.
//!
//! When a child does not exit within the bounded synchronous teardown window,
//! ownership of the `std::process::Child` handle is transferred to a dedicated
//! reaper thread (falling back to synchronous `wait()` if thread spawning
//! fails) instead of dropping the unreaped handle.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use bounded_exec::{
    CapturedOutput, Completion, Disposition, ExecutionLimits, OutcomePolicy, OverflowedStreams,
};

const CAPTURE_BUFFER_BYTES: usize = 8_192;
const WORKER_CHANNEL_CAPACITY: usize = 1;

/// Standard-input source for a bounded child invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ChildInput {
    Null,
    Bytes(Vec<u8>),
}

/// Complete specification for one bounded `iroh-news` child process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BoundedRunSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub current_dir: PathBuf,
    pub environment: Vec<(OsString, OsString)>,
    pub input: ChildInput,
    pub limits: ExecutionLimits,
    pub outcome_policy: OutcomePolicy,
}

/// Result of one completed bounded execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BoundedRunOutput {
    pub completion: Completion,
    pub exit_code: Option<i32>,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub disposition: Disposition,
}

/// Failure executing a bounded child process.
#[derive(Debug)]
pub(crate) enum BoundedRunError {
    InvalidLimits,
    InvalidSpec,
    InputLimitExceeded,
    SpawnFailed,
    MissingPipe,
    Io(io::Error),
    CaptureOverflow,
    WorkerFailed,
}

impl BoundedRunError {
    /// Whether the failure prevented the child from starting.
    #[must_use]
    pub(crate) const fn is_spawn_failure(&self) -> bool {
        matches!(
            self,
            Self::InvalidLimits | Self::InvalidSpec | Self::InputLimitExceeded | Self::SpawnFailed
        )
    }

    /// Bounded, operator-safe diagnostic string.
    #[must_use]
    pub(crate) const fn detail(&self) -> &'static str {
        match self {
            Self::SpawnFailed => "swarm client is unavailable",
            Self::InvalidLimits
            | Self::InvalidSpec
            | Self::InputLimitExceeded
            | Self::MissingPipe
            | Self::Io(_)
            | Self::CaptureOverflow
            | Self::WorkerFailed => "swarm client failed",
        }
    }
}

/// RAII guard owning a live [`Child`] that guarantees the child is killed and
/// reaped on every exit path, including early errors and unwinds.
pub(crate) struct ReapingChild {
    child: Option<Child>,
    poll_interval: Duration,
    teardown_timeout: Duration,
}

impl ReapingChild {
    /// Wrap a freshly spawned [`Child`] with bounded synchronous reap timing.
    #[must_use]
    pub(crate) const fn new(
        child: Child,
        poll_interval: Duration,
        teardown_timeout: Duration,
    ) -> Self {
        Self {
            child: Some(child),
            poll_interval,
            teardown_timeout,
        }
    }

    /// Take the child's stdin pipe if present.
    pub(crate) fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.child.as_mut().and_then(|child| child.stdin.take())
    }

    /// Take the child's stdout pipe if present.
    pub(crate) fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.child.as_mut().and_then(|child| child.stdout.take())
    }

    /// Take the child's stderr pipe if present.
    pub(crate) fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.child.as_mut().and_then(|child| child.stderr.take())
    }

    /// Non-blocking poll for child exit. Marks the child as reaped once an
    /// [`ExitStatus`] is collected.
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.child = None;
        }
        Ok(status)
    }

    /// Terminate the child if still running and ensure it is reaped without
    /// leaking a `<defunct>` zombie process.
    pub(crate) fn terminate_and_reap(&mut self) -> Option<ExitStatus> {
        let child = self.child.take()?;
        terminate_and_reap_owned(child, self.poll_interval, self.teardown_timeout)
    }
}

impl Drop for ReapingChild {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            let _status =
                terminate_and_reap_owned(child, self.poll_interval, self.teardown_timeout);
        }
    }
}

/// Kill `child` (if not already exited) and reap it.
///
/// Polls `try_wait()` up to `teardown_timeout`. If the child has still not
/// finished exiting when the bounded synchronous window elapses, ownership of
/// `child` is transferred to a dedicated background reaper thread (or waited on
/// synchronously if thread spawning fails) so the handle is never dropped
/// unreaped.
fn terminate_and_reap_owned(
    mut child: Child,
    poll_interval: Duration,
    teardown_timeout: Duration,
) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }

    let _kill_result = child.kill();

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        let elapsed = started.elapsed();
        if elapsed >= teardown_timeout {
            break;
        }
        let remaining = teardown_timeout.saturating_sub(elapsed);
        let sleep_for = poll_interval.min(remaining);
        if !sleep_for.is_zero() {
            thread::sleep(sleep_for);
        }
    }

    // Never drop an unreaped `Child`: hand ownership to a dedicated reaper
    // thread that blocks in `wait()` until the OS collects the exit status.
    // If spawning the reaper thread fails, reap synchronously on this thread.
    let pending = Arc::new(Mutex::new(Some(child)));
    let pending_for_thread = Arc::clone(&pending);
    let spawn_result = thread::Builder::new()
        .name("kiln-swarm-reaper".to_owned())
        .spawn(move || {
            let taken = pending_for_thread
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(mut handle) = taken {
                let _kill_retry = handle.kill();
                let _reaped = handle.wait();
            }
        });

    if spawn_result.is_err()
        && let Some(mut handle) = pending.lock().ok().and_then(|mut guard| guard.take())
    {
        let _kill_retry = handle.kill();
        return handle.wait().ok();
    }
    None
}

/// Execute `spec` with cleared environment, bounded I/O capture, deadline,
/// optional cancellation flag, and guaranteed zombie-free reaping.
pub(crate) fn run_bounded(
    spec: BoundedRunSpec,
    cancellation: Option<&AtomicBool>,
) -> Result<BoundedRunOutput, BoundedRunError> {
    validate_spec(&spec)?;

    let BoundedRunSpec {
        program,
        args,
        current_dir,
        environment,
        input,
        limits,
        outcome_policy,
    } = spec;

    let mut command = Command::new(&program);
    command.args(&args);
    command.current_dir(&current_dir);
    command.env_clear();
    command.envs(environment);
    match &input {
        ChildInput::Null => {
            command.stdin(Stdio::null());
        }
        ChildInput::Bytes(_) => {
            command.stdin(Stdio::piped());
        }
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let spawned = command.spawn().map_err(|_| BoundedRunError::SpawnFailed)?;
    let poll_interval = Duration::from_millis(limits.poll_interval_ms);
    let teardown_timeout = Duration::from_millis(limits.teardown_timeout_ms);
    let mut child = ReapingChild::new(spawned, poll_interval, teardown_timeout);

    let stdin = match &input {
        ChildInput::Null => None,
        ChildInput::Bytes(_) => Some(child.take_stdin().ok_or(BoundedRunError::MissingPipe)?),
    };
    let stdout = child.take_stdout().ok_or(BoundedRunError::MissingPipe)?;
    let stderr = child.take_stderr().ok_or(BoundedRunError::MissingPipe)?;

    let stdin_worker = start_stdin_worker(stdin, input)?;
    let stdout_worker = start_capture_worker(stdout, limits.stdout_max_bytes, "kiln-swarm-stdout")?;
    let stderr_worker = start_capture_worker(stderr, limits.stderr_max_bytes, "kiln-swarm-stderr")?;

    let (completion, exit_status) = wait_for_completion(&mut child, limits, cancellation)?;

    let teardown_budget = TeardownBudget::new(limits.teardown_timeout_ms);
    let stdin_result = finish_stdin_worker(stdin_worker, completion, teardown_budget);
    let stdout_result = finish_capture_worker(stdout_worker, completion, teardown_budget);
    let stderr_result = finish_capture_worker(stderr_worker, completion, teardown_budget);

    stdin_result?;
    let stdout = stdout_result?;
    let stderr = stderr_result?;
    let exit_code = exit_status.and_then(|status| status.code());
    let disposition = classify(
        completion,
        exit_code,
        stdout.truncated,
        stderr.truncated,
        &outcome_policy,
    );

    Ok(BoundedRunOutput {
        completion,
        exit_code,
        stdout,
        stderr,
        disposition,
    })
}

fn validate_spec(spec: &BoundedRunSpec) -> Result<(), BoundedRunError> {
    spec.limits
        .validate()
        .map_err(|_| BoundedRunError::InvalidLimits)?;
    if spec.program.as_os_str().is_empty()
        || !spec.program.is_absolute()
        || spec.current_dir.as_os_str().is_empty()
        || !spec.current_dir.is_absolute()
    {
        return Err(BoundedRunError::InvalidSpec);
    }
    let input_len = match &spec.input {
        ChildInput::Null => 0,
        ChildInput::Bytes(bytes) => bytes.len(),
    };
    if input_len > spec.limits.stdin_max_bytes {
        return Err(BoundedRunError::InputLimitExceeded);
    }
    let mut names = BTreeSet::new();
    for (name, _) in &spec.environment {
        if !names.insert(name.clone()) {
            return Err(BoundedRunError::InvalidSpec);
        }
    }
    Ok(())
}

fn wait_for_completion(
    child: &mut ReapingChild,
    limits: ExecutionLimits,
    cancellation: Option<&AtomicBool>,
) -> Result<(Completion, Option<ExitStatus>), BoundedRunError> {
    let started = Instant::now();
    let timeout = Duration::from_millis(limits.timeout_ms);
    let poll_interval = Duration::from_millis(limits.poll_interval_ms);
    loop {
        if cancellation.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            let status = child.terminate_and_reap();
            return Ok((Completion::Cancelled, status));
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok((Completion::Exited, Some(status))),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                let _status = child.terminate_and_reap();
                return Err(BoundedRunError::Io(error));
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            let status = child.terminate_and_reap();
            return Ok((Completion::TimedOut, status));
        }
        let sleep_for = poll_interval.min(timeout.saturating_sub(elapsed));
        if !sleep_for.is_zero() {
            thread::sleep(sleep_for);
        }
    }
}

#[derive(Clone, Copy)]
struct TeardownBudget {
    started: Instant,
    timeout: Duration,
}

impl TeardownBudget {
    fn new(timeout_ms: u64) -> Self {
        Self {
            started: Instant::now(),
            timeout: Duration::from_millis(timeout_ms),
        }
    }

    fn remaining(self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }
}

struct WorkerHandle<T> {
    receiver: mpsc::Receiver<Result<T, BoundedRunError>>,
    thread: thread::JoinHandle<()>,
}

fn start_stdin_worker(
    stdin: Option<std::process::ChildStdin>,
    input: ChildInput,
) -> Result<Option<WorkerHandle<()>>, BoundedRunError> {
    let (Some(mut stdin), ChildInput::Bytes(bytes)) = (stdin, input) else {
        return Ok(None);
    };
    let (sender, receiver) = mpsc::sync_channel(WORKER_CHANNEL_CAPACITY);
    let handle = thread::Builder::new()
        .name("kiln-swarm-stdin".to_owned())
        .spawn(move || {
            let result = stdin
                .write_all(&bytes)
                .and_then(|()| stdin.flush())
                .map_err(BoundedRunError::Io);
            let _sent = sender.send(result);
        })
        .map_err(BoundedRunError::Io)?;
    Ok(Some(WorkerHandle {
        receiver,
        thread: handle,
    }))
}

fn start_capture_worker<R>(
    reader: R,
    limit_bytes: usize,
    name: &str,
) -> Result<WorkerHandle<CapturedOutput>, BoundedRunError>
where
    R: io::Read + Send + 'static,
{
    let (sender, receiver) = mpsc::sync_channel(WORKER_CHANNEL_CAPACITY);
    let handle = thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let result = read_bounded(reader, limit_bytes);
            let _sent = sender.send(result);
        })
        .map_err(BoundedRunError::Io)?;
    Ok(WorkerHandle {
        receiver,
        thread: handle,
    })
}

fn read_bounded<R: io::Read>(
    mut reader: R,
    limit_bytes: usize,
) -> Result<CapturedOutput, BoundedRunError> {
    let mut retained = Vec::new();
    let mut observed_bytes: usize = 0;
    let mut buffer = [0_u8; CAPTURE_BUFFER_BYTES];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(BoundedRunError::Io(error)),
        };
        observed_bytes = observed_bytes
            .checked_add(count)
            .ok_or(BoundedRunError::CaptureOverflow)?;
        let remaining = limit_bytes.saturating_sub(retained.len());
        let keep = count.min(remaining);
        if let Some(slice) = buffer.get(..keep) {
            retained.extend_from_slice(slice);
        }
    }
    let truncated = observed_bytes > retained.len();
    Ok(CapturedOutput {
        bytes: retained,
        observed_bytes,
        truncated,
    })
}

fn finish_stdin_worker(
    worker: Option<WorkerHandle<()>>,
    completion: Completion,
    budget: TeardownBudget,
) -> Result<(), BoundedRunError> {
    let Some(worker) = worker else {
        return Ok(());
    };
    let result = finish_worker(worker, budget);
    if completion != Completion::Exited && is_expected_stdin_teardown(&result) {
        return Ok(());
    }
    result
}

fn is_expected_stdin_teardown(result: &Result<(), BoundedRunError>) -> bool {
    match result {
        Err(BoundedRunError::Io(error)) => matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
        ),
        Err(BoundedRunError::WorkerFailed) => true,
        Ok(())
        | Err(
            BoundedRunError::InvalidLimits
            | BoundedRunError::InvalidSpec
            | BoundedRunError::InputLimitExceeded
            | BoundedRunError::SpawnFailed
            | BoundedRunError::MissingPipe
            | BoundedRunError::CaptureOverflow,
        ) => false,
    }
}

fn finish_capture_worker(
    worker: WorkerHandle<CapturedOutput>,
    completion: Completion,
    budget: TeardownBudget,
) -> Result<CapturedOutput, BoundedRunError> {
    match finish_worker(worker, budget) {
        Ok(captured) => Ok(captured),
        Err(_) if completion != Completion::Exited => Ok(CapturedOutput {
            bytes: Vec::new(),
            observed_bytes: 0,
            truncated: false,
        }),
        Err(error) => Err(error),
    }
}

fn finish_worker<T>(worker: WorkerHandle<T>, budget: TeardownBudget) -> Result<T, BoundedRunError> {
    match worker.receiver.recv_timeout(budget.remaining()) {
        Ok(result) => {
            if worker.thread.join().is_err() {
                return Err(BoundedRunError::WorkerFailed);
            }
            result
        }
        Err(mpsc::RecvTimeoutError::Timeout) => Err(BoundedRunError::WorkerFailed),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _joined = worker.thread.join();
            Err(BoundedRunError::WorkerFailed)
        }
    }
}

fn classify(
    completion: Completion,
    exit_code: Option<i32>,
    stdout_truncated: bool,
    stderr_truncated: bool,
    policy: &OutcomePolicy,
) -> Disposition {
    match completion {
        Completion::TimedOut => return Disposition::TimedOut,
        Completion::Cancelled => return Disposition::Cancelled,
        Completion::Exited => {}
    }

    let rejected_stdout = stdout_truncated && policy.rejects_stdout_truncation();
    let rejected_stderr = stderr_truncated && policy.rejects_stderr_truncation();
    let overflow = match (rejected_stdout, rejected_stderr) {
        (true, true) => Some(OverflowedStreams::Both),
        (true, false) => Some(OverflowedStreams::Stdout),
        (false, true) => Some(OverflowedStreams::Stderr),
        (false, false) => None,
    };
    if let Some(streams) = overflow {
        return Disposition::OutputLimitExceeded(streams);
    }

    if exit_code.is_some_and(|code| policy.accepted_exit_codes().contains(&code)) {
        Disposition::Succeeded
    } else {
        Disposition::ExitFailed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    fn is_live_or_zombie_child(pid: u32) -> bool {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(after_comm) = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start()) else {
            return false;
        };
        let mut fields = after_comm.split_whitespace();
        let _state = fields.next();
        let ppid = fields.next().and_then(|value| value.parse::<u32>().ok());
        ppid == Some(std::process::id())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dropping_reaping_child_kills_and_reaps_without_zombie_leak() {
        let child = Command::new("/bin/sh")
            .args(["-c", "while :; do :; done"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|error| unreachable!("spawn failed: {error}"));
        let pid = child.id();

        {
            // Even with a 1ms synchronous teardown window, Drop must reap via
            // either the fast path or the reaper fallback with zero zombies.
            let _guard =
                ReapingChild::new(child, Duration::from_millis(1), Duration::from_millis(1));
            thread::sleep(Duration::from_millis(10));
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && is_live_or_zombie_child(pid) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !is_live_or_zombie_child(pid),
            "child pid {pid} leaked as live or <defunct> zombie after ReapingChild::drop"
        );
    }
}
