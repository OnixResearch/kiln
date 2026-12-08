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

pub const WORKER_DAEMON_USAGE: &str = "usage: kiln-web-service worker-daemon --profile <worker.json> --identity <original-profile BLAKE3>\n         [--poll-ms N (default 2000)] [--max-jobs N]\n         [--publish-shadow-repo OWNER/REPO --developer-profile <developer.json> --developer-identity <BLAKE3> [--token-file <absolute path>]]\n  Continuously executes the project's active runs with the reviewed worker profile.\n  --max-jobs N exits after N runs reach a final disposition. SIGINT/SIGTERM stop gracefully.\n  --publish-shadow-repo publishes kiln/ci-shadow (never kiln/ci) for each run once its CI\n  matrix is terminal; the matrix needs a developer credential because workers cannot read it.\n  Heartbeats stay a separate `heartbeat` process.";

const DEFAULT_POLL_MS: u64 = 2_000;
const MAX_POLL_MS: u64 = 3_600_000;
const SLEEP_STEP_MS: u64 = 25;
const MAX_DISCOVERED_RUNS: usize = 1_024;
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
        let slot = match flag.as_str() {
            "--profile" => &mut raw.profile,
            "--identity" => &mut raw.identity,
            "--poll-ms" => &mut raw.poll_ms,
            "--max-jobs" => &mut raw.max_jobs,
            "--publish-shadow-repo" => &mut raw.repository,
            "--developer-profile" => &mut raw.developer_profile,
            "--developer-identity" => &mut raw.developer_identity,
            "--token-file" => &mut raw.token_file,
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
    Ok(DaemonOptions {
        profile: profile.into(),
        identity,
        poll_ms,
        max_jobs,
        shadow,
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
    let service = crate::worker::ServiceClient::new(&profile)?;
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
    let jobs = ServiceJobs { profile, service };
    let config = LoopConfig {
        poll_ms: options.poll_ms,
        max_jobs: options.max_jobs,
    };
    let started = std::time::Instant::now();
    let summary = drive(
        &jobs,
        shadow.as_ref().map(|shadow| shadow as &dyn ShadowPort),
        &config,
        &cancellation,
        &|milliseconds| sleep_until_cancelled(&cancellation, milliseconds),
        &|| u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        &mut |message| eprintln!("kiln worker-daemon: {message}"),
    );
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
