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
    ///
    /// # Errors
    /// Returns a bounded diagnostic when the remote cannot be queried.
    fn observe(&self, remote: &str, ref_name: &str) -> Result<Option<String>, String>;
}

/// `git ls-remote` observer run through the bounded child runner.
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
    fn observe(&self, remote: &str, ref_name: &str) -> Result<Option<String>, String> {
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
        let finished = child.args(["ls-remote", remote, ref_name]).run()?;
        if !finished.succeeded() {
            return Err(format!(
                "git ls-remote failed: {}",
                crate::exec::detail(&finished.stderr)
            ));
        }
        parse_ls_remote(&finished.stdout_text()?, ref_name)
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
        let observed =
            tokio::task::spawn_blocking(move || blocking_observer.observe(&remote, &ref_name))
                .await;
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
