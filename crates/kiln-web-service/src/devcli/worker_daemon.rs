//! `worker-daemon`: a continuous worker that discovers the project's active
//! runs, executes each through the existing fixed-profile job path, and
//! optionally publishes the isolated `kiln/ci-shadow` status once the run's
//! canonical CI fact is terminal.
//!
//! There is no second HTTP client or job executor here. Discovery reuses the
//! worker's own [`crate::worker::ServiceClient`] (pinned CA, worker credential,
//! bounded responses), execution is [`crate::worker::run_job_with_launch`] (log
//! upload, artifacts, reports and cache all happen inside it) and shadow
//! publication is the `ci shadow-status` implementation over the developer
//! [`Client`]. The matrix and badges populate from the server's own canonical
//! CI facts as runs reach a terminal outcome; the daemon only has to drive them.
//!
//! The loop itself ([`drive`]) is port-driven and takes time only through an
//! injected monotonic `now_ms` and `sleep`, so it is tested deterministically:
//! `--max-jobs` bounds the work, a shutdown flag stops it between and during
//! jobs, and a failed execution is retried a bounded number of times, with
//! exponential backoff starting at `--poll-ms`, without ever re-running a
//! completed attempt.
// r[impl kiln.web.worker]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::transport::Client;

pub const WORKER_DAEMON_USAGE: &str = "usage: kiln-web-service worker-daemon --profile <worker.json> --identity <original-profile BLAKE3>\n         [--poll-ms N (default 2000)] [--max-jobs N]\n         [--publish-shadow-repo OWNER/REPO --developer-profile <developer.json> --developer-identity <BLAKE3> [--token-file <absolute path>] [--shadow-only] [--watch-ref refs/heads/main]]\n  Continuously executes the project's active runs with the reviewed worker profile.\n  --max-jobs N exits after N runs reach a final disposition. SIGINT/SIGTERM stop gracefully.\n  --publish-shadow-repo publishes kiln/ci-shadow (never kiln/ci) for each run once its CI\n  matrix is terminal; the matrix needs a developer credential because workers cannot read it.\n  --shadow-only skips worker job execution and instead polls terminal runs via the developer\n  runs endpoint, publishing kiln/ci-shadow as each run becomes terminal (requires shadow flags).\n  --watch-ref REF (requires --shadow-only) watches REF in the worker profile's repository and\n  submits an idempotent CI run whenever REF moves to a commit with no existing project run.\n  Heartbeats stay a separate `heartbeat` process.";

const DEFAULT_POLL_MS: u64 = 2_000;
const MAX_POLL_MS: u64 = 3_600_000;
const SLEEP_STEP_MS: u64 = 25;
pub(super) const MAX_DISCOVERED_RUNS: usize = 1_024;
/// Executions of one attempt that may fail before it is given up on.
const MAX_JOB_ATTEMPTS: u32 = 3;
/// Upper bound of the delay before an attempt is executed again.
pub(super) const MAX_RETRY_BACKOFF_MS: u64 = MAX_POLL_MS;
/// Exit code of a job that was interrupted by the shutdown flag.
const INTERRUPTED_EXIT_CODE: i32 = 130;
/// Matrix reads for one run before shadow publication is abandoned.
const MAX_SHADOW_POLLS: u32 = 30;
/// Extra rounds spent publishing outstanding shadow statuses when stopping.
const SHADOW_DRAIN_ROUNDS: u32 = 10;
const GIT_PROVIDER: &str = "git";

/// Admitted `worker-daemon` arguments.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DaemonOptions {
    pub(super) profile: std::path::PathBuf,
    pub(super) identity: String,
    pub(super) poll_ms: u64,
    pub(super) max_jobs: Option<u64>,
    pub(super) shadow: Option<ShadowOptions>,
    pub(super) shadow_only: bool,
    pub(super) watch_ref: Option<String>,
}

/// Everything shadow publication needs beyond the worker profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ShadowOptions {
    pub(super) repository: String,
    pub(super) developer_profile: std::path::PathBuf,
    pub(super) developer_identity: String,
    pub(super) token_file: Option<String>,
}

#[derive(Default)]
struct RawOptions {
    profile: Option<String>,
    identity: Option<String>,
    poll_ms: Option<String>,
    max_jobs: Option<String>,
    repository: Option<String>,
    developer_profile: Option<String>,
    developer_identity: Option<String>,
    token_file: Option<String>,
    shadow_only: bool,
    watch_ref: Option<String>,
}

fn parse_bounded(value: &str, maximum: u64, what: &str) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|value| (1..=maximum).contains(value))
        .ok_or_else(|| format!("worker-daemon {what} must be an integer in 1..={maximum}"))
}

/// Parse and admit `worker-daemon` arguments.
///
/// # Errors
/// Fails closed on an unknown, duplicate or valueless flag, an out-of-bound
/// number, a malformed repository or identity, or shadow flags used
/// inconsistently.
pub(super) fn parse_options(arguments: &[String]) -> Result<DaemonOptions, String> {
    let mut raw = RawOptions::default();
    let mut iter = arguments.iter();
    while let Some(flag) = iter.next() {
        if flag == "--shadow-only" {
            if raw.shadow_only {
                return Err("worker-daemon option --shadow-only duplicated".into());
            }
            raw.shadow_only = true;
            continue;
        }
        let slot = match flag.as_str() {
            "--profile" => &mut raw.profile,
            "--identity" => &mut raw.identity,
            "--poll-ms" => &mut raw.poll_ms,
            "--max-jobs" => &mut raw.max_jobs,
            "--publish-shadow-repo" => &mut raw.repository,
            "--developer-profile" => &mut raw.developer_profile,
            "--developer-identity" => &mut raw.developer_identity,
            "--token-file" => &mut raw.token_file,
            "--watch-ref" => &mut raw.watch_ref,
            _ => return Err(format!("worker-daemon option {flag} unknown")),
        };
        if slot.is_some() {
            return Err(format!("worker-daemon option {flag} duplicated"));
        }
        let value = iter
            .next()
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| format!("worker-daemon option {flag} needs a value"))?;
        *slot = Some(value.clone());
    }
    let profile = raw.profile.ok_or("worker-daemon option --profile required")?;
    let identity = raw
        .identity
        .ok_or("worker-daemon option --identity required")?;
    let poll_ms = raw
        .poll_ms
        .as_deref()
        .map(|value| parse_bounded(value, MAX_POLL_MS, "--poll-ms"))
        .transpose()?
        .unwrap_or(DEFAULT_POLL_MS);
    let max_jobs = raw
        .max_jobs
        .as_deref()
        .map(|value| parse_bounded(value, u64::MAX, "--max-jobs"))
        .transpose()?;
    let shadow = match (
        raw.repository,
        raw.developer_profile,
        raw.developer_identity,
        raw.token_file,
    ) {
        (None, None, None, None) => None,
        (Some(repository), Some(developer_profile), Some(developer_identity), token_file) => {
            kiln_ci_core::forge_projection::RepositoryKey::parse(&repository)
                .map_err(|_| "worker-daemon --publish-shadow-repo must be OWNER/REPO")?;
            Some(ShadowOptions {
                repository,
                developer_profile: developer_profile.into(),
                developer_identity,
                token_file,
            })
        }
        _ => {
            return Err("worker-daemon shadow publication needs --publish-shadow-repo, --developer-profile and --developer-identity together (--token-file only with them)".into());
        }
    };
    if raw.shadow_only && shadow.is_none() {
        return Err("worker-daemon --shadow-only requires --publish-shadow-repo, --developer-profile and --developer-identity".into());
    }
    if let Some(watch_ref) = &raw.watch_ref {
        if !raw.shadow_only {
            return Err("worker-daemon --watch-ref requires --shadow-only".into());
        }
        super::ref_watch::validate_watch_ref(watch_ref)?;
    }
    Ok(DaemonOptions {
        profile: profile.into(),
        identity,
        poll_ms,
        max_jobs,
        shadow,
        shadow_only: raw.shadow_only,
        watch_ref: raw.watch_ref,
    })
}

/// One discovered run the worker may execute.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReadyRun {
    pub(super) run_id: String,
    pub(super) attempt_id: String,
    pub(super) revision: String,
}

impl ReadyRun {
    fn key(&self) -> (String, String) {
        (self.run_id.clone(), self.attempt_id.clone())
    }
}

/// Parse `GET /api/runs?project_id=…` as seen by a worker (active runs only).
/// Rows that are not yet dispatched (no execution or attempt) are skipped.
///
/// # Errors
/// Fails closed when the envelope is not a bounded run list.
pub(super) fn parse_ready_runs(value: &serde_json::Value) -> Result<Vec<ReadyRun>, String> {
    let rows = value
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .filter(|rows| rows.len() <= MAX_DISCOVERED_RUNS)
        .ok_or("worker run discovery response invalid")?;
    let mut ready = Vec::new();
    for row in rows {
        let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str);
        let is_dispatched = row
            .get("execution")
            .is_some_and(|execution| !execution.is_null());
        let (Some(run_id), Some(attempt_id), Some(revision)) =
            (text("id"), text("attempt_id"), text("source_revision"))
        else {
            continue;
        };
        if !is_dispatched
            || !crate::jobrunner::exec::cfg::component(run_id)
            || !crate::jobrunner::exec::cfg::hex(revision, 20)
        {
            continue;
        }
        ready.push(ReadyRun {
            run_id: run_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            revision: revision.to_owned(),
        });
    }
    Ok(ready)
}

/// One discovered terminal run eligible for shadow status publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct TerminalRun {
    pub(super) run_id: String,
    pub(super) attempt_id: String,
    pub(super) revision: String,
    pub(super) ordinal: u64,
    pub(super) outcome: String,
}

impl TerminalRun {
    pub(super) fn shadow_key(&self) -> (String, String) {
        (self.run_id.clone(), self.revision.clone())
    }

    pub(super) fn as_ready_run(&self) -> ReadyRun {
        ReadyRun {
            run_id: self.run_id.clone(),
            attempt_id: self.attempt_id.clone(),
            revision: self.revision.clone(),
        }
    }
}

/// Parse `GET /api/runs?project_id=…` as seen by a developer, keeping only
/// terminal runs (`phase == "terminal"`) with exact source revisions.
///
/// # Errors
/// Fails closed when the envelope is not a bounded run list.
pub(super) fn parse_terminal_runs(value: &serde_json::Value) -> Result<Vec<TerminalRun>, String> {
    let rows = value
        .get("runs")
        .and_then(serde_json::Value::as_array)
        .filter(|rows| rows.len() <= MAX_DISCOVERED_RUNS)
        .ok_or("shadow run discovery response invalid")?;
    let mut terminal = Vec::new();
    for row in rows {
        let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str);
        if text("phase") != Some("terminal") {
            continue;
        }
        let (Some(run_id), Some(attempt_id), Some(revision), Some(ordinal), Some(outcome)) = (
            text("id"),
            text("attempt_id"),
            text("source_revision"),
            row.get("ordinal").and_then(serde_json::Value::as_u64),
            text("outcome"),
        ) else {
            continue;
        };
        if !crate::jobrunner::exec::cfg::component(run_id)
            || !crate::jobrunner::exec::cfg::hex(revision, 20)
        {
            continue;
        }
        terminal.push(TerminalRun {
            run_id: run_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            revision: revision.to_owned(),
            ordinal,
            outcome: outcome.to_owned(),
        });
    }
    Ok(terminal)
}

/// Discovery of terminal runs via the developer runs endpoint.
pub(super) trait TerminalRunPort {
    /// Recent terminal runs of the project, newest first.
    fn terminal_runs(&self) -> Result<Vec<TerminalRun>, String>;
}

/// Discovery and execution of worker jobs.
pub(super) trait JobPort {
    /// Active, dispatched runs of the worker's project, newest first.
    fn ready_runs(&self) -> Result<Vec<ReadyRun>, String>;
    /// Execute one run; `Ok` carries the job's exit code.
    fn run_job(&self, run: &ReadyRun, cancellation: &AtomicBool) -> Result<i32, String>;
}

/// Result of one shadow publication attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShadowDisposition {
    Published,
    /// The canonical CI fact is not terminal (yet) for this run.
    NotTerminal,
}

pub(super) trait ShadowPort {
    fn publish(&self, run: &ReadyRun) -> Result<ShadowDisposition, String>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LoopConfig {
    pub(super) poll_ms: u64,
    pub(super) max_jobs: Option<u64>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct DaemonSummary {
    /// Runs that reached a final disposition (executed, or given up on).
    pub(super) completed: u64,
    /// Of those, runs whose job exited non-zero or whose executions all failed.
    pub(super) failed: u64,
    pub(super) shadow_published: u64,
    pub(super) was_cancelled: bool,
}

#[derive(Default)]
struct Attempts {
    started: u32,
    is_final: bool,
    /// Monotonic millisecond before which a failed attempt is not retried.
    next_eligible_ms: u64,
}

/// Delay before execution `failures + 1`: `poll_ms` doubled per earlier
/// failure beyond the first, capped at [`MAX_RETRY_BACKOFF_MS`].
pub(super) fn retry_backoff_ms(poll_ms: u64, failures: u32) -> u64 {
    let factor = 1u64
        .checked_shl(failures.saturating_sub(1))
        .unwrap_or(u64::MAX);
    poll_ms.saturating_mul(factor).min(MAX_RETRY_BACKOFF_MS)
}

struct PendingShadow {
    run: ReadyRun,
    polls: u32,
}

fn publish_pending(
    shadow: &dyn ShadowPort,
    pending: &mut Vec<PendingShadow>,
    summary: &mut DaemonSummary,
    log: &mut dyn FnMut(&str),
) {
    pending.retain_mut(|item| {
        match shadow.publish(&item.run) {
            Ok(ShadowDisposition::Published) => {
                summary.shadow_published = summary.shadow_published.saturating_add(1);
                log("shadow status published");
                return false;
            }
            Ok(ShadowDisposition::NotTerminal) => {}
            Err(error) => log(&format!("shadow status not published: {error}")),
        }
        item.polls = item.polls.saturating_add(1);
        if item.polls >= MAX_SHADOW_POLLS {
            log("shadow status abandoned after repeated attempts");
            return false;
        }
        true
    });
}

/// The daemon loop. Runs until `--max-jobs` runs are final or `cancellation`
/// is set; `sleep` waits at most `poll_ms` (tests pass a counter) and `now_ms`
/// is a monotonic millisecond clock that retry backoff is measured against.
pub(super) fn drive(
    jobs: &dyn JobPort,
    shadow: Option<&dyn ShadowPort>,
    config: &LoopConfig,
    cancellation: &AtomicBool,
    sleep: &dyn Fn(u64),
    now_ms: &dyn Fn() -> u64,
    log: &mut dyn FnMut(&str),
) -> DaemonSummary {
    let is_cancelled = || cancellation.load(Ordering::SeqCst);
    let mut summary = DaemonSummary::default();
    let mut ledger: BTreeMap<(String, String), Attempts> = BTreeMap::new();
    let mut pending: Vec<PendingShadow> = Vec::new();
    let reached = |summary: &DaemonSummary| {
        config
            .max_jobs
            .is_some_and(|maximum| summary.completed >= maximum)
    };
    while !reached(&summary) {
        if is_cancelled() {
            summary.was_cancelled = true;
            return summary;
        }
        let mut did_work = false;
        let mut soonest_retry_ms: Option<u64> = None;
        match jobs.ready_runs() {
            Ok(ready) => {
                // Only active runs are listed, so a run that left the list can
                // never return with the same attempt: forget it.
                let live: std::collections::BTreeSet<(String, String)> =
                    ready.iter().map(ReadyRun::key).collect();
                ledger.retain(|key, _| live.contains(key));
                // The server lists newest first; run the oldest first.
                for run in ready.into_iter().rev() {
                    if reached(&summary) {
                        break;
                    }
                    if is_cancelled() {
                        summary.was_cancelled = true;
                        return summary;
                    }
                    let attempts = ledger.entry(run.key()).or_default();
                    if attempts.is_final {
                        continue;
                    }
                    let now = now_ms();
                    if attempts.next_eligible_ms > now {
                        let remaining = attempts.next_eligible_ms.saturating_sub(now);
                        soonest_retry_ms =
                            Some(soonest_retry_ms.map_or(remaining, |soonest| soonest.min(remaining)));
                        continue;
                    }
                    attempts.started = attempts.started.saturating_add(1);
                    did_work = true;
                    let outcome = jobs.run_job(&run, cancellation);
                    let is_failed = match outcome {
                        Ok(INTERRUPTED_EXIT_CODE) if is_cancelled() => {
                            summary.was_cancelled = true;
                            return summary;
                        }
                        Ok(code) => {
                            attempts.is_final = true;
                            log(&format!("run {} finished with exit code {code}", run.run_id));
                            code != 0
                        }
                        Err(_) if is_cancelled() => {
                            summary.was_cancelled = true;
                            return summary;
                        }
                        Err(error) => {
                            log(&format!("run {} execution failed: {error}", run.run_id));
                            attempts.is_final = attempts.started >= MAX_JOB_ATTEMPTS;
                            if !attempts.is_final {
                                attempts.next_eligible_ms = now_ms().saturating_add(
                                    retry_backoff_ms(config.poll_ms, attempts.started),
                                );
                                continue;
                            }
                            true
                        }
                    };
                    summary.completed = summary.completed.saturating_add(1);
                    if is_failed {
                        summary.failed = summary.failed.saturating_add(1);
                    }
                    if shadow.is_some() {
                        pending.push(PendingShadow { run, polls: 0 });
                    }
                }
            }
            Err(error) => log(&format!("run discovery failed: {error}")),
        }
        if let Some(shadow) = shadow {
            publish_pending(shadow, &mut pending, &mut summary, log);
        }
        if !did_work && !reached(&summary) {
            sleep(soonest_retry_ms.map_or(config.poll_ms, |remaining| remaining.min(config.poll_ms)));
        }
    }
    if let Some(shadow) = shadow {
        for _ in 0..SHADOW_DRAIN_ROUNDS {
            if pending.is_empty() || is_cancelled() {
                break;
            }
            publish_pending(shadow, &mut pending, &mut summary, log);
            if !pending.is_empty() {
                sleep(config.poll_ms);
            }
        }
    }
    summary.was_cancelled = is_cancelled();
    summary
}

fn record_seen(seen: &mut BTreeMap<(String, String), u64>, key: (String, String), ordinal: u64) {
    seen.insert(key, ordinal);
    while seen.len() > MAX_DISCOVERED_RUNS {
        let Some(oldest_key) = seen
            .iter()
            .min_by(|(ka, oa), (kb, ob)| oa.cmp(ob).then_with(|| ka.cmp(kb)))
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        seen.remove(&oldest_key);
    }
}

/// Shadow-only daemon loop. Never executes worker jobs; instead polls
/// terminal runs via the developer runs endpoint and publishes
/// `kiln/ci-shadow` once per `(run_id, revision)`.
///
/// On the first successful poll, all older terminal runs except the single
/// newest terminal run are seeded as already seen so startup catch-up
/// publishes only the latest terminal run without replaying historical runs.
/// Subsequent runs are published as soon as they transition to
/// `phase == "terminal"`.
pub(super) struct ShadowOnlyPorts<'a> {
    pub(super) discovery: &'a dyn TerminalRunPort,
    pub(super) shadow: &'a dyn ShadowPort,
    pub(super) ref_watch: Option<&'a dyn super::ref_watch::RefWatchPort>,
}

#[cfg(test)]
pub(super) fn drive_shadow_only(
    discovery: &dyn TerminalRunPort,
    shadow: &dyn ShadowPort,
    config: &LoopConfig,
    cancellation: &AtomicBool,
    sleep: &dyn Fn(u64),
    now_ms: &dyn Fn() -> u64,
    log: &mut dyn FnMut(&str),
) -> DaemonSummary {
    drive_shadow_only_with_watch(
        ShadowOnlyPorts {
            discovery,
            shadow,
            ref_watch: None,
        },
        config,
        cancellation,
        sleep,
        now_ms,
        log,
    )
}

pub(super) fn drive_shadow_only_with_watch(
    ports: ShadowOnlyPorts<'_>,
    config: &LoopConfig,
    cancellation: &AtomicBool,
    sleep: &dyn Fn(u64),
    now_ms: &dyn Fn() -> u64,
    log: &mut dyn FnMut(&str),
) -> DaemonSummary {
    let ShadowOnlyPorts {
        discovery,
        shadow,
        ref_watch,
    } = ports;
    let is_cancelled = || cancellation.load(Ordering::SeqCst);
    let mut summary = DaemonSummary::default();
    let mut seen: BTreeMap<(String, String), u64> = BTreeMap::new();
    let mut in_flight: BTreeMap<(String, String), Attempts> = BTreeMap::new();
    let mut watch_tracker = super::ref_watch::RefWatchTracker::default();
    let mut seeded = false;
    let reached = |summary: &DaemonSummary| {
        config
            .max_jobs
            .is_some_and(|maximum| summary.completed >= maximum)
    };
    while !reached(&summary) {
        if is_cancelled() {
            summary.was_cancelled = true;
            return summary;
        }
        let mut did_work = false;
        let mut soonest_retry_ms: Option<u64> = None;
        if let Some(watcher) = ref_watch {
            let step = watch_tracker.step(watcher, config.poll_ms, cancellation, now_ms, log);
            if step.was_cancelled {
                summary.was_cancelled = true;
                return summary;
            }
            did_work |= step.did_work;
            if let Some(delay) = step.soonest_retry_ms {
                soonest_retry_ms = Some(soonest_retry_ms.map_or(delay, |cur| cur.min(delay)));
            }
        }
        match discovery.terminal_runs() {
            Ok(mut runs) => {
                if !seeded {
                    seeded = true;
                    let newest_key = runs
                        .iter()
                        .max_by(|a, b| {
                            a.ordinal
                                .cmp(&b.ordinal)
                                .then_with(|| a.run_id.cmp(&b.run_id))
                        })
                        .map(TerminalRun::shadow_key);
                    if let Some(newest_key) = newest_key {
                        for run in &runs {
                            let key = run.shadow_key();
                            if key != newest_key {
                                record_seen(&mut seen, key, run.ordinal);
                            }
                        }
                    }
                }
                let live: std::collections::BTreeSet<(String, String)> =
                    runs.iter().map(TerminalRun::shadow_key).collect();
                in_flight.retain(|key, _| live.contains(key));
                // Process oldest-first so chronological runs publish in order.
                runs.sort_by(|a, b| {
                    a.ordinal
                        .cmp(&b.ordinal)
                        .then_with(|| a.run_id.cmp(&b.run_id))
                });
                for run in runs {
                    if reached(&summary) {
                        break;
                    }
                    if is_cancelled() {
                        summary.was_cancelled = true;
                        return summary;
                    }
                    let key = run.shadow_key();
                    if seen.contains_key(&key) {
                        continue;
                    }
                    let now = now_ms();
                    if let Some(attempts) = in_flight.get(&key)
                        && attempts.next_eligible_ms > now
                    {
                        let remaining = attempts.next_eligible_ms.saturating_sub(now);
                        soonest_retry_ms = Some(
                            soonest_retry_ms.map_or(remaining, |soonest| soonest.min(remaining)),
                        );
                        continue;
                    }
                    let attempts = in_flight.entry(key.clone()).or_default();
                    attempts.started = attempts.started.saturating_add(1);
                    let attempt_num = attempts.started;
                    match shadow.publish(&run.as_ready_run()) {
                        Ok(ShadowDisposition::Published) => {
                            in_flight.remove(&key);
                            record_seen(&mut seen, key, run.ordinal);
                            summary.completed = summary.completed.saturating_add(1);
                            summary.shadow_published = summary.shadow_published.saturating_add(1);
                            did_work = true;
                            log(&format!(
                                "published kiln/ci-shadow for run {} ({})",
                                run.run_id, run.revision
                            ));
                        }
                        Ok(ShadowDisposition::NotTerminal) => {
                            if attempt_num >= MAX_JOB_ATTEMPTS {
                                in_flight.remove(&key);
                                record_seen(&mut seen, key, run.ordinal);
                                summary.completed = summary.completed.saturating_add(1);
                                summary.failed = summary.failed.saturating_add(1);
                                did_work = true;
                                log(&format!(
                                    "shadow status for run {} ({}) abandoned: matrix not terminal after {} attempt(s)",
                                    run.run_id, run.revision, attempt_num
                                ));
                            } else {
                                let backoff = retry_backoff_ms(config.poll_ms, attempt_num);
                                attempts.next_eligible_ms = now_ms().saturating_add(backoff);
                                soonest_retry_ms = Some(
                                    soonest_retry_ms
                                        .map_or(backoff, |soonest| soonest.min(backoff)),
                                );
                                log(&format!(
                                    "shadow status for run {} ({}) not terminal yet (attempt {attempt_num}/{MAX_JOB_ATTEMPTS}); retrying in {backoff}ms",
                                    run.run_id, run.revision
                                ));
                            }
                        }
                        Err(_) if is_cancelled() => {
                            summary.was_cancelled = true;
                            return summary;
                        }
                        Err(error) => {
                            if attempt_num >= MAX_JOB_ATTEMPTS {
                                in_flight.remove(&key);
                                record_seen(&mut seen, key, run.ordinal);
                                summary.completed = summary.completed.saturating_add(1);
                                summary.failed = summary.failed.saturating_add(1);
                                did_work = true;
                                log(&format!(
                                    "shadow status for run {} ({}) failed permanently after {} attempt(s): {error}",
                                    run.run_id, run.revision, attempt_num
                                ));
                            } else {
                                let backoff = retry_backoff_ms(config.poll_ms, attempt_num);
                                attempts.next_eligible_ms = now_ms().saturating_add(backoff);
                                soonest_retry_ms = Some(
                                    soonest_retry_ms
                                        .map_or(backoff, |soonest| soonest.min(backoff)),
                                );
                                log(&format!(
                                    "shadow status for run {} ({}) failed (attempt {attempt_num}/{MAX_JOB_ATTEMPTS}): {error}; retrying in {backoff}ms",
                                    run.run_id, run.revision
                                ));
                            }
                        }
                    }
                }
            }
            Err(error) => log(&format!("shadow run discovery failed: {error}")),
        }
        if !did_work && !reached(&summary) {
            sleep(soonest_retry_ms.map_or(config.poll_ms, |remaining| remaining.min(config.poll_ms)));
        }
    }
    summary.was_cancelled = is_cancelled();
    summary
}

/// Production job port over the worker's pinned service client and profile.
struct ServiceJobs {
    profile: crate::worker::WorkerProfile,
    service: crate::worker::ServiceClient,
}

impl JobPort for ServiceJobs {
    fn ready_runs(&self) -> Result<Vec<ReadyRun>, String> {
        let authorization = self.service.authorization_for(
            &format!("project:{}", self.profile.project_id),
            crate::auth::capability::WorkerAbility::RunLookup,
        )?;
        let response = self
            .service
            .client
            .get(format!("{}/api/runs", self.service.origin))
            .query(&[("project_id", self.profile.project_id.as_str())])
            .header(reqwest::header::AUTHORIZATION, authorization)
            .timeout(std::time::Duration::from_millis(
                self.profile.http_timeout_ms,
            ))
            .send()
            .map_err(|_| "worker run discovery request failed")?;
        parse_ready_runs(&self.service.response(response)?)
    }

    fn run_job(&self, run: &ReadyRun, cancellation: &AtomicBool) -> Result<i32, String> {
        let context = crate::worker::SourceContext {
            provider: GIT_PROVIDER.to_owned(),
            repository: self.profile.source_repository.clone(),
            revision: run.revision.clone(),
        };
        crate::worker::run_job_with_launch(&self.profile, &context, cancellation, &[], None)
    }
}

/// Production shadow port: the `ci shadow-status` pipeline, `--execute`.
struct GithubShadow {
    client: Client,
    project: String,
    options: ShadowOptions,
}

impl ShadowPort for GithubShadow {
    fn publish(&self, run: &ReadyRun) -> Result<ShadowDisposition, String> {
        let mut options: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        options.insert("--project", vec![self.project.clone()]);
        options.insert("--repo", vec![self.options.repository.clone()]);
        options.insert("--revision", vec![run.revision.clone()]);
        let request = super::shadow_status::parse_request(&options)?;
        let snapshot = super::shadow_status::read_matrix(&self.client, &request)?;
        if !snapshot.terminal || snapshot.run_id != run.run_id {
            return Ok(ShadowDisposition::NotTerminal);
        }
        options.insert("--execute", vec!["true".to_owned()]);
        if let Some(token_file) = &self.options.token_file {
            options.insert("--token-file", vec![token_file.clone()]);
        }
        super::shadow_status::execute_shadow_status(
            &self.client,
            &options,
            &self.client.env,
            &kiln_ci_core::parity_cutover::ShadowIsolationPolicy::reviewed_default(),
            self.client.profile.http_timeout_ms,
            kiln_adapter_github::status::GithubStatusClient::new,
        )?;
        Ok(ShadowDisposition::Published)
    }
}

impl TerminalRunPort for GithubShadow {
    fn terminal_runs(&self) -> Result<Vec<TerminalRun>, String> {
        let path = format!(
            "/api/runs?project_id={}",
            super::shadow_status::percent_encode(&self.project)
        );
        let value = self.client.request(reqwest::Method::GET, &path, None)?;
        parse_terminal_runs(&value)
    }
}

enum DaemonMode {
    Execute(Box<ServiceJobs>, Option<GithubShadow>),
    ShadowOnly {
        shadow: GithubShadow,
        repository_path: std::path::PathBuf,
        watch_ref: Option<String>,
    },
}

fn sleep_until_cancelled(cancellation: &AtomicBool, milliseconds: u64) {
    for _ in 0..milliseconds.div_ceil(SLEEP_STEP_MS) {
        if cancellation.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(SLEEP_STEP_MS));
    }
}

/// `kiln-web-service worker-daemon`: returns the process exit code. A graceful
/// stop (signal or `--max-jobs`) is success; admission failures are errors.
///
/// # Errors
/// Fails closed on invalid arguments, an unverifiable worker or developer
/// profile, or signal handlers that cannot be installed.
pub fn worker_daemon_cli_args(arguments: &[String]) -> Result<i32, String> {
    if arguments.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{WORKER_DAEMON_USAGE}");
        return Ok(0);
    }
    let options = parse_options(arguments)?;
    let profile = crate::worker::load_profile(&options.profile, &options.identity)?;
    let shadow = options
        .shadow
        .as_ref()
        .map(|shadow| -> Result<GithubShadow, String> {
            let developer = super::config::load_profile(
                &shadow.developer_profile,
                &shadow.developer_identity,
            )?;
            Ok(GithubShadow {
                client: Client::new(developer, crate::host::clock(), crate::host::env())?,
                project: profile.project_id.clone(),
                options: shadow.clone(),
            })
        })
        .transpose()?;
    let mode = if options.shadow_only {
        let Some(shadow) = shadow else {
            return Err("worker-daemon --shadow-only requires shadow configuration".into());
        };
        DaemonMode::ShadowOnly {
            shadow,
            repository_path: profile.repository_path,
            watch_ref: options.watch_ref,
        }
    } else {
        let service = crate::worker::ServiceClient::new(&profile)?;
        DaemonMode::Execute(Box::new(ServiceJobs { profile, service }), shadow)
    };
    let cancellation = Arc::new(AtomicBool::new(false));
    let mut registrations = Vec::with_capacity(2);
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        match signal_hook::flag::register(signal, Arc::clone(&cancellation)) {
            Ok(id) => registrations.push(id),
            Err(_) => {
                for id in registrations {
                    signal_hook::low_level::unregister(id);
                }
                return Err("worker-daemon signal registration failed".into());
            }
        }
    }
    let config = LoopConfig {
        poll_ms: options.poll_ms,
        max_jobs: options.max_jobs,
    };
    let started = std::time::Instant::now();
    let summary = match mode {
        DaemonMode::ShadowOnly {
            shadow,
            repository_path,
            watch_ref,
        } => {
            let watcher = watch_ref.as_deref().map(|reference| {
                super::ref_watch::GitRefWatcher {
                    client: &shadow.client,
                    project: &shadow.project,
                    repository_path: &repository_path,
                    reference,
                }
            });
            drive_shadow_only_with_watch(
                ShadowOnlyPorts {
                    discovery: &shadow,
                    shadow: &shadow,
                    ref_watch: watcher
                        .as_ref()
                        .map(|watcher| watcher as &dyn super::ref_watch::RefWatchPort),
                },
                &config,
                &cancellation,
                &|milliseconds| sleep_until_cancelled(&cancellation, milliseconds),
                &|| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                &mut |message| eprintln!("kiln worker-daemon: {message}"),
            )
        }
        DaemonMode::Execute(jobs, shadow) => drive(
            jobs.as_ref(),
            shadow.as_ref().map(|shadow| shadow as &dyn ShadowPort),
            &config,
            &cancellation,
            &|milliseconds| sleep_until_cancelled(&cancellation, milliseconds),
            &|| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            &mut |message| eprintln!("kiln worker-daemon: {message}"),
        ),
    };
    for id in registrations {
        signal_hook::low_level::unregister(id);
    }
    eprintln!(
        "kiln worker-daemon: stopped after {} run(s), {} failed, {} shadow status(es) published{}",
        summary.completed,
        summary.failed,
        summary.shadow_published,
        if summary.was_cancelled {
            " (signalled)"
        } else {
            ""
        }
    );
    Ok(0)
}
