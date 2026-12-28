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

    fn build_ls_remote_child(&self, remote: &str, ref_name: &str) -> crate::exec::Child {
        let mut child = crate::exec::Child::new(
            &self.git,
            std::path::Path::new("/"),
            LS_REMOTE_TIMEOUT_MS,
            LS_REMOTE_MAX_OUTPUT_BYTES,
        )
        .env("GIT_TERMINAL_PROMPT", "0");
        for key in ["PATH", "HOME"] {
            if let Some(value) = crate::runtime::env_var_os(key) {
                child = child.env(key, value);
            }
        }
        child.args(["ls-remote", remote, ref_name])
    }
}

impl RefObserver for GitRefObserver {
    fn observe(
        &self,
        remote: &str,
        ref_name: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>, String> {
        let child = self.build_ls_remote_child(remote, ref_name);
        let finished = run_cancellable(child, cancel)?;
        if !finished.succeeded() {
            return Err(format!(
                "git ls-remote failed: {}",
                crate::exec::detail(&finished.stderr)
            ));
        }
        parse_ls_remote(&finished.stdout_text()?, ref_name)
    }
}

/// Resolve `cwd` to a non-empty absolute directory path before invoking
/// `bounded_exec`, so relative or empty working directories never fail inside
/// `bounded_exec` with `"working directory is not absolute"`.
fn resolve_absolute_cwd(cwd: &std::path::Path) -> Result<std::path::PathBuf, String> {
    if cwd.as_os_str().is_empty() {
        return Err("working directory must not be empty".to_owned());
    }
    if cwd.is_absolute() {
        return Ok(cwd.to_path_buf());
    }
    let resolved = std::fs::canonicalize(cwd).map_err(|err| {
        format!(
            "cannot resolve working directory `{}`: {err}",
            cwd.display()
        )
    })?;
    if !resolved.is_dir() {
        return Err(format!(
            "working directory `{}` is not a directory",
            resolved.display()
        ));
    }
    Ok(resolved)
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
    let current_dir = resolve_absolute_cwd(&child.current_dir)
        .map_err(|err| format!("{name} could not run: {err}"))?;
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
            current_dir,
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
        if !(kiln_types::is_lowercase_hex_len(revision, SHA1_HEX_BYTES)
            || kiln_types::is_lowercase_hex_len(revision, SHA256_HEX_BYTES))
        {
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
    use super::{
        GitRefObserver, RefObserver, parse_ls_remote, resolve_absolute_cwd, run_cancellable,
    };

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

    #[test]
    fn ls_remote_child_runs_in_root_cwd_to_avoid_transient_cwd_errors() {
        let observer = GitRefObserver::new(std::path::PathBuf::from("git"));
        let child =
            observer.build_ls_remote_child("https://example.invalid/repo.git", "refs/heads/main");
        assert_eq!(child.current_dir, std::path::PathBuf::from("/"));
        assert_eq!(
            child.args,
            vec![
                std::ffi::OsString::from("ls-remote"),
                std::ffi::OsString::from("https://example.invalid/repo.git"),
                std::ffi::OsString::from("refs/heads/main"),
            ]
        );
        assert!(
            child.environment.iter().any(|(k, v)| {
                k == std::ffi::OsStr::new("GIT_TERMINAL_PROMPT") && v == std::ffi::OsStr::new("0")
            }),
            "expected GIT_TERMINAL_PROMPT=0 in {:?}",
            child.environment
        );
    }

    #[test]
    fn observe_reads_real_local_repo_using_root_cwd() -> Result<(), String> {
        let unique = format!(
            "kiln-observer-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&root).map_err(|err| format!("mkdir temp: {err}"))?;
        let run_git = |args: &[&str]| -> Result<String, String> {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .map_err(|err| format!("spawn git {args:?}: {err}"))?;
            if !out.status.success() {
                return Err(format!(
                    "git {args:?} failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        let res = (|| -> Result<(), String> {
            run_git(&["init", "--initial-branch=main"])?;
            run_git(&["config", "user.email", "test@onix.invalid"])?;
            run_git(&["config", "user.name", "Onix Test"])?;
            std::fs::write(root.join("README.md"), "ok\n")
                .map_err(|err| format!("write README: {err}"))?;
            run_git(&["add", "README.md"])?;
            run_git(&["commit", "-m", "initial"])?;
            let head = run_git(&["rev-parse", "HEAD"])?;

            let git_bin = std::env::var_os("PATH")
                .into_iter()
                .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
                .map(|dir| dir.join("git"))
                .find(|candidate| candidate.is_file())
                .ok_or_else(|| "git executable not found on PATH".to_owned())?;
            let observer = GitRefObserver::new(git_bin);
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let observed = observer.observe(&root.to_string_lossy(), "refs/heads/main", &cancel)?;
            assert_eq!(observed, Some(head));
            let missing =
                observer.observe(&root.to_string_lossy(), "refs/heads/missing", &cancel)?;
            assert_eq!(missing, None);
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&root);
        res
    }

    #[test]
    fn run_cancellable_resolves_relative_cwd_and_fails_closed_on_empty_or_missing_cwd()
    -> Result<(), String> {
        let cancel = std::sync::atomic::AtomicBool::new(false);

        // 1. Empty cwd fails closed before invoking bounded-exec (never "working directory is not absolute").
        let empty_err = resolve_absolute_cwd(std::path::Path::new(""))
            .err()
            .ok_or_else(|| "expected empty cwd to fail closed".to_owned())?;
        assert!(
            empty_err.contains("must not be empty")
                && !empty_err.contains("working directory is not absolute"),
            "unexpected empty cwd error: {empty_err}"
        );
        let empty_child = crate::exec::Child::new(
            std::path::Path::new("git"),
            std::path::Path::new(""),
            super::LS_REMOTE_TIMEOUT_MS,
            super::LS_REMOTE_MAX_OUTPUT_BYTES,
        );
        let empty_run_err = run_cancellable(empty_child, &cancel)
            .err()
            .ok_or_else(|| "expected run_cancellable with empty cwd to fail closed".to_owned())?;
        assert!(
            !empty_run_err.contains("working directory is not absolute"),
            "empty cwd must fail closed cleanly, got: {empty_run_err}"
        );

        // 2. Non-existent relative cwd fails closed cleanly before bounded-exec.
        let missing_rel = std::path::Path::new("definitely-missing-kiln-relative-cwd-987654");
        let missing_err = resolve_absolute_cwd(missing_rel)
            .err()
            .ok_or_else(|| "expected missing relative cwd to fail closed".to_owned())?;
        assert!(
            missing_err.contains("cannot resolve working directory")
                && !missing_err.contains("working directory is not absolute"),
            "unexpected missing relative cwd error: {missing_err}"
        );

        // 3. Relative "." resolves to an absolute existing directory and runs cleanly without
        //    hitting bounded-exec's "working directory is not absolute" error.
        let resolved_dot = resolve_absolute_cwd(std::path::Path::new("."))?;
        assert!(
            resolved_dot.is_absolute() && resolved_dot.is_dir(),
            "expected `.` to resolve to an absolute directory, got {}",
            resolved_dot.display()
        );
        let git_bin = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .map(|dir| dir.join("git"))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| "git executable not found on PATH".to_owned())?;
        let dot_child = crate::exec::Child::new(
            &git_bin,
            std::path::Path::new("."),
            super::LS_REMOTE_TIMEOUT_MS,
            super::LS_REMOTE_MAX_OUTPUT_BYTES,
        )
        .arg("--version");
        let finished = run_cancellable(dot_child, &cancel)?;
        assert!(
            finished.succeeded(),
            "expected git --version with relative `.` cwd to succeed"
        );
        Ok(())
    }
}
