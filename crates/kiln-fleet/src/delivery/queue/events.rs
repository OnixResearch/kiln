//! Bounded background command hook dispatch for merge train events.

use std::io::Read;
use std::io::Write;

/// Environment variable set to the matching hook identifier for command hooks.
pub const ENV_MERGE_TRAIN_HOOK_ID: &str = "KILN_MERGE_TRAIN_HOOK_ID";
/// Environment variable set to the event kind (`snake_case`) for command hooks.
pub const ENV_MERGE_TRAIN_EVENT_KIND: &str = "KILN_MERGE_TRAIN_EVENT_KIND";
/// Environment variable set to the repository slug for command hooks.
pub const ENV_MERGE_TRAIN_REPO: &str = "KILN_MERGE_TRAIN_REPO";
/// Environment variable set to the target branch for command hooks.
pub const ENV_MERGE_TRAIN_TARGET: &str = "KILN_MERGE_TRAIN_TARGET";
/// Upper bound on concurrent background merge-train hook execution threads.
pub const MAX_CONCURRENT_HOOK_DISPATCHES: usize = 32;
/// Upper bound on queued pending hook deliveries waiting for an execution slot.
pub const MAX_PENDING_HOOK_EVENTS: usize = 256;
/// Maximum stderr bytes retained from a failing hook command for diagnostics.
const MAX_HOOK_STDERR_BYTES: usize = 4_096;
/// Chunk size used while draining hook stderr.
const STDERR_READ_CHUNK_BYTES: usize = 1_024;
/// Maximum bounded read iterations while draining hook stderr.
const MAX_STDERR_READ_ITERATIONS: usize = 64;
/// Poll cadence while waiting on a hook process with a bounded timeout.
const HOOK_POLL_INTERVAL_MS: u64 = 10;

static IN_FLIGHT_HOOK_DISPATCHES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

static PENDING_HOOK_QUEUE: std::sync::Mutex<std::collections::VecDeque<PendingHookDelivery>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

struct PendingHookDelivery {
    hook: crate::config::MergeTrainHookConfig,
    event: kiln_review_core::merge_train::MergeTrainEvent,
    payload: std::sync::Arc<Vec<u8>>,
}

/// Pure filter returning enabled merge-train hooks subscribed to `kind`.
#[must_use]
pub fn matching_merge_train_hooks(
    hooks: &[crate::config::MergeTrainHookConfig],
    kind: kiln_review_core::merge_train::MergeTrainEventKind,
) -> Vec<&crate::config::MergeTrainHookConfig> {
    hooks.iter().filter(|hook| hook.matches(kind)).collect()
}

/// Current number of pending queued hook deliveries awaiting a worker slot.
#[must_use]
pub fn pending_hook_queue_len() -> usize {
    PENDING_HOOK_QUEUE
        .lock()
        .map(|queue| queue.len())
        .unwrap_or(0)
}

struct InFlightHookGuard;

impl InFlightHookGuard {
    fn try_acquire() -> Option<Self> {
        IN_FLIGHT_HOOK_DISPATCHES
            .fetch_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |current| (current < MAX_CONCURRENT_HOOK_DISPATCHES).then_some(current + 1),
            )
            .ok()
            .map(|_| Self)
    }
}

impl Drop for InFlightHookGuard {
    fn drop(&mut self) {
        IN_FLIGHT_HOOK_DISPATCHES.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// Best-effort, non-blocking dispatch of one provider-neutral [`kiln_review_core::merge_train::MergeTrainEvent`]
/// to every enabled hook in `hooks` matching `event.kind`.
///
/// When all [`MAX_CONCURRENT_HOOK_DISPATCHES`] worker slots are busy, hooks are
/// buffered in a bounded FIFO queue (up to [`MAX_PENDING_HOOK_EVENTS`]) and
/// drained automatically by active workers rather than immediately dropped.
pub fn dispatch_merge_train_event(
    hooks: &[crate::config::MergeTrainHookConfig],
    event: &kiln_review_core::merge_train::MergeTrainEvent,
) {
    let matching = matching_merge_train_hooks(hooks, event.kind);
    if matching.is_empty() {
        return;
    }
    let payload = match serde_json::to_vec(event) {
        Ok(bytes) => std::sync::Arc::new(bytes),
        Err(error) => {
            crate::log::warn(
                "merge_train.hook_encode_failed",
                serde_json::json!({
                    "event_kind": event.kind.as_str(),
                    "repository": event.repository,
                    "target_branch": event.target_branch,
                    "error": error.to_string(),
                }),
            );
            return;
        }
    };

    for hook in matching {
        spawn_hook_thread(hook, event, &payload);
    }
}

fn enqueue_pending_hook(
    hook: &crate::config::MergeTrainHookConfig,
    event: &kiln_review_core::merge_train::MergeTrainEvent,
    payload: &std::sync::Arc<Vec<u8>>,
) {
    let Ok(mut queue) = PENDING_HOOK_QUEUE.lock() else {
        return;
    };
    if queue.len() >= MAX_PENDING_HOOK_EVENTS {
        crate::log::warn(
            "merge_train.hook_queue_full",
            serde_json::json!({
                "hook_id": hook.id,
                "event_kind": event.kind.as_str(),
                "repository": event.repository,
                "target_branch": event.target_branch,
                "queue_cap": MAX_PENDING_HOOK_EVENTS,
            }),
        );
        return;
    }
    queue.push_back(PendingHookDelivery {
        hook: hook.clone(),
        event: event.clone(),
        payload: std::sync::Arc::clone(payload),
    });
}

fn pop_pending_hook() -> Option<PendingHookDelivery> {
    PENDING_HOOK_QUEUE
        .lock()
        .ok()
        .and_then(|mut queue| queue.pop_front())
}

fn spawn_hook_thread(
    hook: &crate::config::MergeTrainHookConfig,
    event: &kiln_review_core::merge_train::MergeTrainEvent,
    payload: &std::sync::Arc<Vec<u8>>,
) {
    let Some(guard) = InFlightHookGuard::try_acquire() else {
        enqueue_pending_hook(hook, event, payload);
        // Re-check once after enqueue in case all in-flight workers exited
        // concurrently while we pushed into the pending queue.
        if let Some(drain_guard) = InFlightHookGuard::try_acquire()
            && let Some(next) = pop_pending_hook()
        {
            launch_worker_with_guard(drain_guard, next);
        }
        return;
    };
    launch_worker_with_guard(
        guard,
        PendingHookDelivery {
            hook: hook.clone(),
            event: event.clone(),
            payload: std::sync::Arc::clone(payload),
        },
    );
}

fn launch_worker_with_guard(guard: InFlightHookGuard, initial: PendingHookDelivery) {
    let thread_name = format!("kiln-mt-hook-{}", initial.hook.id);
    let spawn_result = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let _guard = guard;
            let mut current = Some(initial);
            for _ in 0..=MAX_PENDING_HOOK_EVENTS {
                let Some(item) = current else {
                    break;
                };
                let started_ms = crate::runtime::now_monotonic_ms();
                let outcome = execute_merge_train_hook(&item.hook, &item.event, &item.payload);
                let duration_ms = crate::runtime::now_monotonic_ms().saturating_sub(started_ms);
                log_hook_outcome(&item.hook, &item.event, duration_ms, outcome);
                current = pop_pending_hook();
            }
        });
    if let Err(error) = spawn_result {
        crate::log::warn(
            "merge_train.hook_spawn_failed",
            serde_json::json!({
                "error": error.to_string(),
            }),
        );
    }
}

fn log_hook_outcome(
    hook: &crate::config::MergeTrainHookConfig,
    event: &kiln_review_core::merge_train::MergeTrainEvent,
    duration_ms: u64,
    outcome: Result<(), String>,
) {
    match outcome {
        Ok(()) => crate::log::info(
            "merge_train.hook_delivered",
            serde_json::json!({
                "hook_id": hook.id,
                "event_kind": event.kind.as_str(),
                "repository": event.repository,
                "target_branch": event.target_branch,
                "duration_ms": duration_ms,
            }),
        ),
        Err(error) => crate::log::warn(
            "merge_train.hook_failed",
            serde_json::json!({
                "hook_id": hook.id,
                "event_kind": event.kind.as_str(),
                "repository": event.repository,
                "target_branch": event.target_branch,
                "duration_ms": duration_ms,
                "error": error,
            }),
        ),
    }
}

/// Synchronously execute one validated command hook with explicit `argv`, JSON
/// event payload on stdin, `KILN_MERGE_TRAIN_*` env vars, and a hard timeout.
pub(crate) fn execute_merge_train_hook(
    hook: &crate::config::MergeTrainHookConfig,
    event: &kiln_review_core::merge_train::MergeTrainEvent,
    payload: &[u8],
) -> Result<(), String> {
    let mut child = std::process::Command::new(&hook.executable)
        .args(&hook.args)
        .env(ENV_MERGE_TRAIN_HOOK_ID, &hook.id)
        .env(ENV_MERGE_TRAIN_EVENT_KIND, event.kind.as_str())
        .env(ENV_MERGE_TRAIN_REPO, &event.repository)
        .env(ENV_MERGE_TRAIN_TARGET, &event.target_branch)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("failed to spawn hook command: {error}"))?;

    let payload_owned = payload.to_vec();
    let stdin_writer = child.stdin.take().map(|mut pipe| {
        std::thread::spawn(move || {
            if pipe.write_all(&payload_owned).is_ok() && pipe.flush().is_err() {
                // Child closed stdin before flush completed.
            }
        })
    });

    let stderr_reader = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || drain_bounded_stderr(pipe)));

    let wait_outcome = wait_child_bounded(&mut child, hook.timeout_ms);
    finish_hook_outcome(hook.timeout_ms, wait_outcome, stdin_writer, stderr_reader)
}

fn drain_bounded_stderr(mut pipe: std::process::ChildStderr) -> Vec<u8> {
    let mut captured = Vec::with_capacity(MAX_HOOK_STDERR_BYTES);
    let mut buf = [0u8; STDERR_READ_CHUNK_BYTES];
    for _ in 0..MAX_STDERR_READ_ITERATIONS {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(read_len) => {
                let remaining = MAX_HOOK_STDERR_BYTES.saturating_sub(captured.len());
                if remaining > 0 {
                    let take = remaining.min(read_len);
                    if let Some(chunk) = buf.get(..take) {
                        captured.extend_from_slice(chunk);
                    }
                }
            }
        }
    }
    captured
}

fn terminate_child(child: &mut std::process::Child) {
    if child.kill().is_ok() && child.wait().is_err() {
        // Child already exited before wait completed.
    }
}

fn wait_child_bounded(
    child: &mut std::process::Child,
    timeout_ms: u64,
) -> Result<Option<std::process::ExitStatus>, String> {
    let started_ms = crate::runtime::now_monotonic_ms();
    let deadline_ms = started_ms.saturating_add(timeout_ms);
    let max_polls = timeout_ms.div_ceil(HOOK_POLL_INTERVAL_MS).max(1);
    let mut waited_ms: u64 = 0;
    for _ in 0..=max_polls {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(Some(status)),
            Ok(None) => {
                let now_ms = crate::runtime::now_monotonic_ms();
                if now_ms >= deadline_ms || waited_ms >= timeout_ms {
                    terminate_child(child);
                    return Ok(None);
                }
                let remaining_ms = timeout_ms
                    .saturating_sub(waited_ms)
                    .min(deadline_ms.saturating_sub(now_ms));
                let sleep_ms = remaining_ms.clamp(1, HOOK_POLL_INTERVAL_MS);
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                waited_ms = waited_ms.saturating_add(sleep_ms);
            }
            Err(error) => {
                terminate_child(child);
                return Err(format!("failed waiting on hook command: {error}"));
            }
        }
    }
    terminate_child(child);
    Ok(None)
}

fn finish_hook_outcome(
    timeout_ms: u64,
    wait_outcome: Result<Option<std::process::ExitStatus>, String>,
    stdin_writer: Option<std::thread::JoinHandle<()>>,
    stderr_reader: Option<std::thread::JoinHandle<Vec<u8>>>,
) -> Result<(), String> {
    match wait_outcome {
        Err(reason) => Err(reason),
        Ok(None) => Err(format!("hook command timed out after {timeout_ms}ms")),
        Ok(Some(status)) => {
            if let Some(handle) = stdin_writer
                && handle.join().is_err()
            {
                // Best-effort join on stdin pipe writer thread.
            }
            let stderr_bytes = stderr_reader
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            if status.success() {
                Ok(())
            } else {
                let code_desc = status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| format!("exit code {code}"));
                let snippet = String::from_utf8_lossy(&stderr_bytes);
                let trimmed = snippet.trim();
                if trimmed.is_empty() {
                    Err(format!("hook command failed ({code_desc})"))
                } else {
                    Err(format!("hook command failed ({code_desc}): {trimmed}"))
                }
            }
        }
    }
}
