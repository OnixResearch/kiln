//! Pure git-ref watcher for `worker-daemon --shadow-only --watch-ref <REF>`.
//!
//! Resolves a watched local git reference (via `git2`, no subprocesses) and
//! submits an idempotent `POST /api/runs` (`request_id = watch-ref-<sha>`)
//! whenever the ref moves to a commit SHA that has no existing run in the
//! project. Bounded retries and bounded seen-revision tracking ensure neither
//! restarts nor transient errors can tight-loop or double-submit.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use super::transport::Client;
use super::worker_daemon::{MAX_DISCOVERED_RUNS, retry_backoff_ms};

const MAX_WATCH_REF_BYTES: usize = 256;
const MAX_SUBMIT_ATTEMPTS: u32 = 3;

/// Validate a `--watch-ref` value (`refs/...`, no traversal or shell metachars).
///
/// # Errors
/// Fails closed if the ref is not a well-formed `refs/...` git reference.
pub(super) fn validate_watch_ref(value: &str) -> Result<(), String> {
    let invalid = !value.starts_with("refs/")
        || value.len() <= "refs/".len()
        || value.len() > MAX_WATCH_REF_BYTES
        || value.ends_with('/')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("//")
        || value.bytes().any(|byte| {
            byte <= 0x20
                || byte == 0x7f
                || matches!(byte, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        });
    if invalid {
        return Err("worker-daemon --watch-ref must be a valid git ref under refs/".into());
    }
    Ok(())
}

/// Extract all known 40-hex `source_revision` values (active or terminal) from
/// `GET /api/runs?project_id=…`.
///
/// # Errors
/// Fails closed when the envelope is not a bounded run list.
pub(super) fn parse_known_revisions(value: &serde_json::Value) -> Result<BTreeSet<String>, String> {
    let rows = value
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .filter(|rows| rows.len() <= MAX_DISCOVERED_RUNS)
        .ok_or("watch-ref run list response invalid")?;
    let mut known = BTreeSet::new();
    for row in rows {
        if let Some(revision) = row.get("source_revision").and_then(serde_json::Value::as_str)
            && crate::jobrunner::exec::cfg::hex(revision, 20)
        {
            known.insert(revision.to_owned());
        }
    }
    Ok(known)
}

/// Port for resolving a watched git ref and submitting idempotent project runs.
pub(super) trait RefWatchPort {
    /// Resolve the watched git reference to its current 40-hex commit SHA.
    fn resolve_revision(&self) -> Result<String, String>;
    /// All source revisions currently known to the project (active or terminal).
    fn known_revisions(&self) -> Result<BTreeSet<String>, String>;
    /// Submit an idempotent CI run for `revision`; returns the admitted run id.
    fn submit_run(&self, revision: &str) -> Result<String, String>;
}

/// Outcome of one ref-watch poll step.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct RefWatchStep {
    pub(super) did_work: bool,
    pub(super) soonest_retry_ms: Option<u64>,
    pub(super) was_cancelled: bool,
}

/// Stateful, bounded tracker driving ref-change run submission inside
/// `drive_shadow_only_with_watch`.
#[derive(Default)]
pub(super) struct RefWatchTracker {
    triggered: BTreeSet<String>,
    in_flight: BTreeMap<String, (u32, u64)>,
}

impl RefWatchTracker {
    fn record_triggered(&mut self, revision: String) {
        if self.triggered.len() >= MAX_DISCOVERED_RUNS && !self.triggered.contains(&revision) {
            self.triggered.clear();
        }
        self.triggered.insert(revision);
    }

    pub(super) fn step(
        &mut self,
        watcher: &dyn RefWatchPort,
        poll_ms: u64,
        cancellation: &AtomicBool,
        now_ms: &dyn Fn() -> u64,
        log: &mut dyn FnMut(&str),
    ) -> RefWatchStep {
        let is_cancelled = || cancellation.load(Ordering::SeqCst);
        if is_cancelled() {
            return RefWatchStep {
                was_cancelled: true,
                ..RefWatchStep::default()
            };
        }
        let revision = match watcher.resolve_revision() {
            Ok(revision) => revision,
            Err(error) => {
                log(&format!("watch-ref resolve failed: {error}"));
                return RefWatchStep::default();
            }
        };
        if !crate::jobrunner::exec::cfg::hex(&revision, 20) {
            log("watch-ref resolved revision is not a 40-hex commit sha");
            return RefWatchStep::default();
        }
        if self.triggered.contains(&revision) {
            return RefWatchStep::default();
        }
        match watcher.known_revisions() {
            Ok(known) if known.contains(&revision) => {
                self.in_flight.remove(&revision);
                self.record_triggered(revision);
                return RefWatchStep::default();
            }
            Ok(_) => {}
            Err(error) => {
                log(&format!("watch-ref known-runs check failed: {error}"));
                return RefWatchStep::default();
            }
        }
        // Only retry the current tip revision; drop stale in-flight entries.
        self.in_flight.retain(|key, _| key == &revision);
        let now = now_ms();
        if let Some(&(_, next_eligible_ms)) = self.in_flight.get(&revision)
            && next_eligible_ms > now
        {
            return RefWatchStep {
                soonest_retry_ms: Some(next_eligible_ms.saturating_sub(now)),
                ..RefWatchStep::default()
            };
        }
        let entry = self.in_flight.entry(revision.clone()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        let attempt_num = entry.0;
        match watcher.submit_run(&revision) {
            Ok(run_id) => {
                self.in_flight.remove(&revision);
                self.record_triggered(revision.clone());
                log(&format!(
                    "watch-ref triggered run {run_id} for revision {revision}"
                ));
                RefWatchStep {
                    did_work: true,
                    ..RefWatchStep::default()
                }
            }
            Err(_) if is_cancelled() => RefWatchStep {
                was_cancelled: true,
                ..RefWatchStep::default()
            },
            Err(error) => {
                if attempt_num >= MAX_SUBMIT_ATTEMPTS {
                    self.in_flight.remove(&revision);
                    self.record_triggered(revision.clone());
                    log(&format!(
                        "watch-ref submit for revision {revision} failed permanently after {attempt_num} attempt(s): {error}"
                    ));
                    RefWatchStep::default()
                } else {
                    let backoff = retry_backoff_ms(poll_ms, attempt_num);
                    entry.1 = now_ms().saturating_add(backoff);
                    log(&format!(
                        "watch-ref submit for revision {revision} failed (attempt {attempt_num}/{MAX_SUBMIT_ATTEMPTS}): {error}; retrying in {backoff}ms"
                    ));
                    RefWatchStep {
                        soonest_retry_ms: Some(backoff),
                        ..RefWatchStep::default()
                    }
                }
            }
        }
    }
}

/// Production ref watcher reading `repository_path` via `git2` and submitting
/// runs through the developer [`Client`].
pub(super) struct GitRefWatcher<'a> {
    pub(super) client: &'a Client,
    pub(super) project: &'a str,
    pub(super) repository_path: &'a std::path::Path,
    pub(super) reference: &'a str,
}

impl RefWatchPort for GitRefWatcher<'_> {
    fn resolve_revision(&self) -> Result<String, String> {
        let repo = git2::Repository::open(self.repository_path)
            .map_err(|_| "watch-ref repository open failed")?;
        let reference = repo
            .find_reference(self.reference)
            .map_err(|_| "watch-ref reference lookup failed")?;
        let commit = reference
            .peel_to_commit()
            .map_err(|_| "watch-ref commit peel failed")?;
        Ok(commit.id().to_string())
    }

    fn known_revisions(&self) -> Result<BTreeSet<String>, String> {
        let path = format!(
            "/api/runs?project_id={}",
            super::shadow_status::percent_encode(self.project)
        );
        let value = self.client.request(reqwest::Method::GET, &path, None)?;
        parse_known_revisions(&value)
    }

    fn submit_run(&self, revision: &str) -> Result<String, String> {
        let request_id = format!("watch-ref-{revision}");
        let body = serde_json::json!({
            "project_id": self.project,
            "request_id": request_id,
            "reference": self.reference,
            "source_revision": revision,
        });
        let response = self
            .client
            .request(reqwest::Method::POST, "/api/runs", Some(&body))?;
        let run_id = response
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        Ok(run_id.to_owned())
    }
}
