//! Remote ref observation and the per-target poller task.

use kiln_ci_core::monorepo::{ChangedFallback, ChangedFiles};

use super::actor::TriggerHandle;
use super::config::PollTarget;
use super::coordinator::RefChange;
use crate::orchestrate::plane::{ControlPlaneStatus, PlaneComponent, TriggerCounter};

const LS_REMOTE_TIMEOUT_MS: u64 = 30_000;
const LS_REMOTE_MAX_OUTPUT_BYTES: u32 = 64 * 1024;
const SHA1_HEX_BYTES: usize = 40;
const SHA256_HEX_BYTES: usize = 64;

/// Observes the current revision of one remote ref (blocking).
pub trait RefObserver: Send + Sync + std::fmt::Debug {
    /// Current revision of `ref_name` at `remote`; `None` when the ref is absent.
    /// Implementations MUST return promptly (after tearing down any child
    /// process) once `cancel` is raised, so shutdown never waits out a
    /// remote that is hanging.
    ///
    /// # Errors
    /// Returns a bounded diagnostic when the remote cannot be queried or the
    /// observation was cancelled.
    fn observe(
        &self,
        remote: &str,
        ref_name: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>, String>;
}

/// `git ls-remote` observer run as a bounded, cancellable child process.
#[derive(Clone, Debug)]
pub struct GitRefObserver {
    git: std::path::PathBuf,
}

impl GitRefObserver {
    /// Observer using the configured `git` executable.
    #[must_use]
    pub const fn new(git: std::path::PathBuf) -> Self {
        Self { git }
    }
}

impl RefObserver for GitRefObserver {
    fn observe(
        &self,
        remote: &str,
        ref_name: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>, String> {
        let mut child = crate::exec::Child::new(
            &self.git,
            std::path::Path::new("."),
            LS_REMOTE_TIMEOUT_MS,
            LS_REMOTE_MAX_OUTPUT_BYTES,
        )
        .env("GIT_TERMINAL_PROMPT", "0");
        for key in ["PATH", "HOME"] {
            if let Some(value) = crate::runtime::env_var_os(key) {
                child = child.env(key, value);
            }
        }
        let finished = run_cancellable(child.args(["ls-remote", remote, ref_name]), cancel)?;
        if !finished.succeeded() {
            return Err(format!(
                "git ls-remote failed: {}",
                crate::exec::detail(&finished.stderr)
            ));
        }
        parse_ls_remote(&finished.stdout_text()?, ref_name)
    }
}

/// Run `child` like [`crate::exec::Child::run`], but tear its process group
/// down as soon as `cancel` is raised instead of waiting for the deadline.
fn run_cancellable(
    child: crate::exec::Child,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<crate::exec::Finished, String> {
    let name = child.program.file_name().map_or_else(
        || "child".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let max_output_bytes = child
        .max_output_bytes
        .and_then(|limit| usize::try_from(limit).ok())
        .ok_or_else(|| format!("{name}: output bound exceeds host address space"))?;
    let policy = bounded_exec::OutcomePolicy::new(vec![0], true, true)
        .map_err(|_| format!("{name}: execution policy is invalid"))?;
    let request = bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: child.program,
            args: child.args,
            current_dir: child.current_dir,
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment: child.environment,
            input: bounded_exec::Input::Null,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms: child.timeout_ms,
            stdin_max_bytes: crate::exec::STDIN_MAX_BYTES,
            stdout_max_bytes: max_output_bytes,
            stderr_max_bytes: max_output_bytes,
            poll_interval_ms: crate::exec::POLL_INTERVAL_MS,
            teardown_timeout_ms: crate::exec::TEARDOWN_TIMEOUT_MS,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: policy,
    };
    let output = bounded_exec::run_with_cancellation(request, cancel)
        .map_err(|error| format!("{name} could not run: {error}"))?;
    match (output.completion, output.disposition) {
        (bounded_exec::Completion::TimedOut, _) | (_, bounded_exec::Disposition::TimedOut) => {
            Err(format!("{name} timed out"))
        }
        (bounded_exec::Completion::Cancelled, _) | (_, bounded_exec::Disposition::Cancelled) => {
            Err(format!("{name} was cancelled"))
        }
        (_, bounded_exec::Disposition::OutputLimitExceeded(_)) => {
            Err(format!("{name} output exceeds its bound"))
        }
        (
            bounded_exec::Completion::Exited,
            bounded_exec::Disposition::Succeeded | bounded_exec::Disposition::ExitFailed,
        ) => Ok(crate::exec::Finished {
            program: name,
            exit_code: output.exit_code,
            stdout: output.stdout.bytes,
            stderr: output.stderr.bytes,
        }),
    }
}

/// Extract the revision of exactly `ref_name` from `git ls-remote` output.
fn parse_ls_remote(output: &str, ref_name: &str) -> Result<Option<String>, String> {
    for line in output.lines() {
        let Some((revision, name)) = line.split_once('\t') else {
            continue;
        };
        if name != ref_name {
            continue;
        }
        let is_hex = revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !is_hex || !matches!(revision.len(), SHA1_HEX_BYTES | SHA256_HEX_BYTES) {
            return Err("git ls-remote returned a malformed revision".to_owned());
        }
        return Ok(Some(revision.to_owned()));
    }
    Ok(None)
}

/// Poll one target on its interval until `shutdown` flips, feeding observed
/// revisions to the trigger actor. The first observation happens immediately,
/// so a restart converges to the persisted cursor without waiting an interval.
pub async fn run_poller(
    target: PollTarget,
    observer: std::sync::Arc<dyn RefObserver>,
    handle: TriggerHandle,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    status: std::sync::Arc<ControlPlaneStatus>,
    clock: fn() -> u64,
) {
    let repository = match target.external_ref() {
        Ok(repository) => repository,
        Err(error) => {
            crate::log::warn(
                "ci_trigger.poller_invalid",
                serde_json::json!({ "repository": target.repository, "error": error }),
            );
            return;
        }
    };
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(target.interval_ms));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = shutdown.changed() => break,
        }
        if *shutdown.borrow() {
            break;
        }
        let remote = target.remote.clone();
        let ref_name = target.ref_name.clone();
        let blocking_observer = std::sync::Arc::clone(&observer);
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observer_cancel = std::sync::Arc::clone(&cancel);
        let mut probe = tokio::task::spawn_blocking(move || {
            blocking_observer.observe(&remote, &ref_name, &observer_cancel)
        });
        let observed = tokio::select! {
            joined = &mut probe => joined,
            () = async {
                if shutdown.wait_for(|requested| *requested).await.is_err() {
                    // The sender is gone, which also means shutdown.
                }
            } => {
                // Tear the in-flight probe's child down now and wait for the
                // blocking thread, so shutdown never outlives a hanging remote.
                cancel.store(true, std::sync::atomic::Ordering::Release);
                if probe.await.is_err() {
                    // The probe panicked while being cancelled; nothing to recover.
                }
                break;
            }
        };
        let revision = match observed {
            Ok(Ok(Some(revision))) => revision,
            Ok(Ok(None)) => continue,
            Ok(Err(error)) => {
                status.record_trigger(TriggerCounter::PollError);
                crate::log::warn(
                    "ci_trigger.poll_failed",
                    serde_json::json!({
                        "repository": target.repository,
                        "ref": target.ref_name,
                        "error": error,
                    }),
                );
                continue;
            }
            Err(error) => {
                status.record_trigger(TriggerCounter::PollError);
                crate::log::warn(
                    "ci_trigger.poll_aborted",
                    serde_json::json!({ "repository": target.repository, "error": error.to_string() }),
                );
                continue;
            }
        };
        let change = match RefChange::new(
            repository.clone(),
            &target.ref_name,
            &revision,
            "",
            ChangedFiles::Fallback(ChangedFallback::UnsupportedProvider),
        ) {
            Ok(change) => change,
            Err(error) => {
                status.record_trigger(TriggerCounter::Rejected);
                crate::log::warn(
                    "ci_trigger.poll_rejected",
                    serde_json::json!({ "repository": target.repository, "error": error.to_string() }),
                );
                continue;
            }
        };
        if let Err(error) = handle.poll_ref(change, target.schedulers.clone()).await {
            crate::log::warn(
                "ci_trigger.poll_rejected",
                serde_json::json!({ "repository": target.repository, "error": error.to_string() }),
            );
        }
        status.beat(PlaneComponent::CiTriggers, clock());
    }
}

#[cfg(test)]
mod tests {
    use super::parse_ls_remote;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn selects_the_exact_ref_and_ignores_siblings() -> Result<(), String> {
        let output = format!("{SHA}\trefs/heads/main-old\n{SHA}\trefs/heads/main\n");
        assert_eq!(
            parse_ls_remote(&output, "refs/heads/main")?,
            Some(SHA.to_owned())
        );
        assert_eq!(parse_ls_remote("", "refs/heads/main")?, None);
        Ok(())
    }

    #[test]
    fn rejects_malformed_revisions() {
        assert!(parse_ls_remote("XYZ\trefs/heads/main\n", "refs/heads/main").is_err());
        assert!(parse_ls_remote("abc123\trefs/heads/main\n", "refs/heads/main").is_err());
    }
}
