//! `worker-daemon`: loop semantics, argument admission, run discovery parsing,
//! and shadow publication driven from the real canonical-fact matrix projection.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_adapter_github::outbox::{CheckRunPort, CheckRunRequest};
use kiln_adapter_github::status::{Publication, StatusPlan, StatusPort, request_identity};
use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;
use kiln_provider_api::PortResult;

use super::super::ref_watch::{RefWatchPort, parse_known_revisions, validate_watch_ref};
use super::super::shadow_status::{
    MatrixSource, execute_shadow_status, parse_request, read_matrix,
};
use super::super::worker_daemon::{
    DaemonSummary, JobPort, LoopConfig, MAX_DISCOVERED_RUNS, MAX_RETRY_BACKOFF_MS, ReadyRun,
    ShadowDisposition, ShadowOnlyPorts, ShadowPort, TerminalRun, TerminalRunPort,
    WORKER_DAEMON_USAGE, drive, drive_shadow_only, drive_shadow_only_with_watch, parse_options,
    parse_ready_runs, parse_terminal_runs, retry_backoff_ms,
};

const REVISION: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(id: &str, attempt: &str) -> ReadyRun {
    ReadyRun {
        run_id: id.to_owned(),
        attempt_id: attempt.to_owned(),
        revision: REVISION.to_owned(),
    }
}

use crate::engine::api::test_ci_check as check;

fn fact(
    run_id: &str,
    terminal: bool,
    checks: Vec<kiln_review_core::change_review::CiCheck>,
) -> kiln_review_core::change_review::CiFact {
    fact_for_revision(run_id, REVISION, 1, terminal, checks)
}

/// Scripted server + worker. `ready` is the newest-first active list; running a
/// job records it, optionally removes it (a run leaves the active list when it
/// finishes) and publishes the canonical fact the real server would derive.
struct FakeJobs {
    ready: Mutex<Vec<ReadyRun>>,
    executed: Mutex<Vec<String>>,
    /// Virtual milliseconds at which each execution started.
    executed_at: Mutex<Vec<u64>>,
    results: Mutex<VecDeque<Result<i32, String>>>,
    discovery_failures: AtomicU32,
    run_leaves_list: bool,
    facts: Arc<Mutex<Vec<kiln_review_core::change_review::CiFact>>>,
    cancel_on_run: Option<Arc<AtomicBool>>,
    /// Virtual monotonic clock; only the injected `sleep` advances it.
    clock: AtomicU64,
}

impl FakeJobs {
    fn new(ready: Vec<ReadyRun>, run_leaves_list: bool) -> Self {
        Self {
            ready: Mutex::new(ready),
            executed: Mutex::new(Vec::new()),
            executed_at: Mutex::new(Vec::new()),
            results: Mutex::new(VecDeque::new()),
            discovery_failures: AtomicU32::new(0),
            run_leaves_list,
            facts: Arc::new(Mutex::new(Vec::new())),
            cancel_on_run: None,
            clock: AtomicU64::new(0),
        }
    }

    fn executed(&self) -> Vec<String> {
        locked(&self.executed).clone()
    }
}

impl JobPort for FakeJobs {
    fn ready_runs(&self) -> Result<Vec<ReadyRun>, String> {
        if self
            .discovery_failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err("worker run discovery request failed".to_owned());
        }
        Ok(locked(&self.ready).clone())
    }

    fn run_job(&self, run: &ReadyRun, _: &AtomicBool) -> Result<i32, String> {
        locked(&self.executed).push(format!("{}/{}", run.run_id, run.attempt_id));
        locked(&self.executed_at).push(self.clock.load(Ordering::SeqCst));
        if let Some(cancel) = &self.cancel_on_run {
            cancel.store(true, Ordering::SeqCst);
        }
        let result = locked(&self.results).pop_front().unwrap_or(Ok(0));
        if result.is_ok() {
            if self.run_leaves_list {
                locked(&self.ready).retain(|ready| {
                    !(ready.run_id == run.run_id && ready.attempt_id == run.attempt_id)
                });
            }
            locked(&self.facts).push(fact(
                &run.run_id,
                true,
                vec![check("checks.x86_64-linux.build", "pass")],
            ));
        }
        result
    }
}

struct Drive {
    summary: DaemonSummary,
    sleeps: u32,
    /// Requested duration of every sleep, in order.
    slept_ms: Vec<u64>,
    log: Vec<String>,
}

fn drive_polled(
    jobs: &FakeJobs,
    shadow: Option<&dyn ShadowPort>,
    poll_ms: u64,
    max_jobs: Option<u64>,
    cancellation: &AtomicBool,
    on_sleep: &dyn Fn(u32),
) -> Drive {
    let slept_ms = Mutex::new(Vec::new());
    let mut log = Vec::new();
    let summary = drive(
        jobs,
        shadow,
        &LoopConfig { poll_ms, max_jobs },
        cancellation,
        &|milliseconds| {
            let count = {
                let mut slept = locked(&slept_ms);
                slept.push(milliseconds);
                u32::try_from(slept.len()).unwrap_or(u32::MAX)
            };
            jobs.clock.fetch_add(milliseconds, Ordering::SeqCst);
            on_sleep(count);
        },
        &|| jobs.clock.load(Ordering::SeqCst),
        &mut |message| log.push(message.to_owned()),
    );
    let slept_ms = locked(&slept_ms).clone();
    Drive {
        summary,
        sleeps: u32::try_from(slept_ms.len()).unwrap_or(u32::MAX),
        slept_ms,
        log,
    }
}

fn drive_with(
    jobs: &FakeJobs,
    shadow: Option<&dyn ShadowPort>,
    max_jobs: Option<u64>,
    cancellation: &AtomicBool,
    on_sleep: &dyn Fn(u32),
) -> Drive {
    drive_polled(jobs, shadow, 1, max_jobs, cancellation, on_sleep)
}

fn no_sleep_hook(_: u32) {}

#[test]
fn max_jobs_stops_after_n_final_runs_oldest_first_without_sleeping() {
    let jobs = FakeJobs::new(vec![run("r3", "a"), run("r2", "a"), run("r1", "a")], true);
    let outcome = drive_with(
        &jobs,
        None,
        Some(2),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(jobs.executed(), ["r1/a", "r2/a"]);
    assert_eq!(outcome.summary.completed, 2);
    assert_eq!(outcome.summary.failed, 0);
    assert!(!outcome.summary.was_cancelled);
    assert_eq!(outcome.sleeps, 0);
    assert_eq!(
        locked(&jobs.ready)
            .iter()
            .map(|run| run.run_id.as_str())
            .collect::<Vec<_>>(),
        ["r3"]
    );
}

#[test]
fn an_attempt_runs_once_even_while_it_stays_listed_and_shutdown_stops_the_idle_loop() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], false);
    let cancellation = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancellation);
    let outcome = drive_with(&jobs, None, None, &cancellation, &move |count| {
        if count >= 3 {
            signal.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.summary.completed, 1);
    assert!(outcome.summary.was_cancelled);
    assert_eq!(outcome.sleeps, 3);
}

#[test]
fn a_new_attempt_of_the_same_run_is_executed_again() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], false);
    let cancellation = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancellation);
    let outcome = drive_with(&jobs, None, None, &cancellation, &|count| {
        if count == 1 {
            *locked(&jobs.ready) = vec![run("r1", "b")];
        }
        if count >= 3 {
            signal.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(jobs.executed(), ["r1/a", "r1/b"]);
    assert_eq!(outcome.summary.completed, 2);
}

#[test]
fn shutdown_during_a_job_stops_before_the_next_run_and_is_not_a_failure() {
    let cancellation = Arc::new(AtomicBool::new(false));
    let mut jobs = FakeJobs::new(vec![run("r2", "a"), run("r1", "a")], true);
    jobs.cancel_on_run = Some(Arc::clone(&cancellation));
    locked(&jobs.results).push_back(Err("worker cancelled before run binding".to_owned()));
    let outcome = drive_with(&jobs, None, None, &cancellation, &no_sleep_hook);
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.summary.completed, 0);
    assert_eq!(outcome.summary.failed, 0);
    assert!(outcome.summary.was_cancelled);
}

#[test]
fn shutdown_requested_before_start_runs_nothing() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    let outcome = drive_with(&jobs, None, Some(1), &AtomicBool::new(true), &no_sleep_hook);
    assert!(jobs.executed().is_empty());
    assert!(outcome.summary.was_cancelled);
}

#[test]
fn failed_executions_retry_with_exponential_backoff_then_count_as_one_failed_run() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    for _ in 0..3 {
        locked(&jobs.results).push_back(Err("worker observed capacity exhausted".to_owned()));
    }
    let outcome = drive_polled(
        &jobs,
        None,
        10,
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(jobs.executed(), ["r1/a", "r1/a", "r1/a"]);
    // Retry 1 waits `poll_ms` (10 ms), retry 2 doubles it (20 ms): executions
    // start at 0, 10 and 30 ms, with the waits sliced into `poll_ms` sleeps.
    assert_eq!(*locked(&jobs.executed_at), [0, 10, 30]);
    assert_eq!(outcome.slept_ms, [10, 10, 10]);
    assert_eq!(outcome.sleeps, 3);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 1);
    assert!(!outcome.summary.was_cancelled);
}

#[test]
fn a_backed_off_attempt_does_not_block_other_runs() {
    let jobs = FakeJobs::new(vec![run("r2", "a"), run("r1", "a")], true);
    locked(&jobs.results).push_back(Err("worker observed capacity exhausted".to_owned()));
    let outcome = drive_polled(
        &jobs,
        None,
        10,
        Some(2),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    // r1 fails at 0 ms; r2 runs immediately; r1 is retried once its 10 ms elapsed.
    assert_eq!(jobs.executed(), ["r1/a", "r2/a", "r1/a"]);
    assert_eq!(*locked(&jobs.executed_at), [0, 0, 10]);
    assert_eq!(outcome.slept_ms, [10]);
    assert_eq!(outcome.summary.completed, 2);
    assert_eq!(outcome.summary.failed, 0);
}

#[test]
fn retry_backoff_doubles_from_the_poll_interval_and_is_capped() {
    assert_eq!(retry_backoff_ms(10, 1), 10);
    assert_eq!(retry_backoff_ms(10, 2), 20);
    assert_eq!(retry_backoff_ms(10, 3), 40);
    assert_eq!(
        retry_backoff_ms(MAX_RETRY_BACKOFF_MS, 3),
        MAX_RETRY_BACKOFF_MS
    );
    assert_eq!(retry_backoff_ms(u64::MAX, 64), MAX_RETRY_BACKOFF_MS);
}

#[test]
fn a_job_interrupted_by_shutdown_is_cancelled_not_a_failed_run() {
    let cancellation = Arc::new(AtomicBool::new(false));
    let mut jobs = FakeJobs::new(vec![run("r1", "a")], true);
    jobs.cancel_on_run = Some(Arc::clone(&cancellation));
    locked(&jobs.results).push_back(Ok(130));
    let outcome = drive_with(&jobs, None, None, &cancellation, &no_sleep_hook);
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.summary.completed, 0);
    assert_eq!(outcome.summary.failed, 0);
    assert!(outcome.summary.was_cancelled);
}

#[test]
fn exit_130_without_a_shutdown_request_is_an_ordinary_failed_run() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], false);
    locked(&jobs.results).push_back(Ok(130));
    let outcome = drive_with(
        &jobs,
        None,
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 1);
    assert!(!outcome.summary.was_cancelled);
}

#[test]
fn a_transient_execution_failure_is_retried_and_then_succeeds() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    locked(&jobs.results).push_back(Err("worker observed capacity exhausted".to_owned()));
    let outcome = drive_with(
        &jobs,
        None,
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(jobs.executed(), ["r1/a", "r1/a"]);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 0);
}

#[test]
fn a_nonzero_exit_is_a_final_failed_run_and_never_retried() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], false);
    locked(&jobs.results).push_back(Ok(1));
    let outcome = drive_with(
        &jobs,
        None,
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 1);
}

#[test]
fn a_discovery_failure_is_logged_and_the_loop_keeps_polling() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    jobs.discovery_failures.store(2, Ordering::SeqCst);
    let outcome = drive_with(
        &jobs,
        None,
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.sleeps, 2);
    assert_eq!(
        outcome
            .log
            .iter()
            .filter(|line| line.contains("run discovery failed"))
            .count(),
        2
    );
}

/// The real matrix projection over the facts the fake server derived.
struct FactMatrix {
    facts: Arc<Mutex<Vec<kiln_review_core::change_review::CiFact>>>,
}

impl MatrixSource for FactMatrix {
    fn fetch_matrix(&self, path: &str) -> Result<serde_json::Value, String> {
        let query = crate::ciproj::parse_matrix_query(path).map_err(str::to_owned)?;
        let response = crate::ciproj::matrix_response(&query, &locked(&self.facts));
        if response.status != 200 {
            return Err(format!("matrix status {}", response.status));
        }
        serde_json::from_slice(&response.body).map_err(|error| error.to_string())
    }
}

#[derive(Clone, Default)]
struct Recorder {
    statuses: Arc<Mutex<Vec<StatusPlan>>>,
}

impl StatusPort for Recorder {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        let mut statuses = locked(&self.statuses);
        statuses.push(plan.clone());
        Ok(Publication {
            status_id: 1,
            request_identity: request_identity(plan)?,
        })
    }

    fn reconcile(&mut self, _: &StatusPlan) -> PortResult<Option<Publication>> {
        Ok(None)
    }
}

impl CheckRunPort for Recorder {
    fn publish_check_run(&mut self, _: &CheckRunRequest) -> PortResult<u64> {
        Ok(1)
    }
}

/// The production `GithubShadow` pipeline with its transports replaced: the
/// real matrix projection in, a recording GitHub status port out.
struct LocalShadow {
    matrix: FactMatrix,
    recorder: Recorder,
}

impl ShadowPort for LocalShadow {
    fn publish(&self, run: &ReadyRun) -> Result<ShadowDisposition, String> {
        let mut options: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        options.insert("--project", vec!["kiln".to_owned()]);
        options.insert("--repo", vec!["OnixResearch/kiln".to_owned()]);
        options.insert("--revision", vec![run.revision.clone()]);
        let request = parse_request(&options)?;
        let snapshot = read_matrix(&self.matrix, &request)?;
        if !snapshot.terminal || snapshot.run_id != run.run_id {
            return Ok(ShadowDisposition::NotTerminal);
        }
        options.insert("--execute", vec!["true".to_owned()]);
        let env = crate::host::ProcessEnv::from_map(
            BTreeMap::from([(
                "GITHUB_TOKEN".to_owned(),
                "ghp_testtoken0123456789".to_owned(),
            )]),
            std::path::PathBuf::from("/"),
        );
        let port = self.recorder.clone();
        execute_shadow_status(
            &self.matrix,
            &options,
            &env,
            &ShadowIsolationPolicy::reviewed_default(),
            5_000,
            |_, _| Ok(port),
        )?;
        Ok(ShadowDisposition::Published)
    }
}

#[test]
fn terminal_runs_populate_the_matrix_and_publish_the_isolated_shadow_status() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    let shadow = LocalShadow {
        matrix: FactMatrix {
            facts: Arc::clone(&jobs.facts),
        },
        recorder: Recorder::default(),
    };
    // Before the job runs there is no canonical fact, so the matrix is absent.
    assert!(
        shadow
            .matrix
            .fetch_matrix(&format!(
                "{}?repo=onixresearch/kiln&revision={REVISION}",
                crate::ciproj::MATRIX_ROUTE
            ))
            .is_err()
    );
    let outcome = drive_with(
        &jobs,
        Some(&shadow),
        Some(1),
        &AtomicBool::new(false),
        &no_sleep_hook,
    );
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.shadow_published, 1);
    let statuses = locked(&shadow.recorder.statuses).clone();
    assert_eq!(statuses.len(), 1);
    let rendered = format!("{statuses:?}");
    assert!(rendered.contains("kiln/ci-shadow"), "{rendered}");
    // The matrix now carries the run's canonical rows.
    let matrix = shadow
        .matrix
        .fetch_matrix(&format!(
            "{}?repo=onixresearch/kiln&revision={REVISION}",
            crate::ciproj::MATRIX_ROUTE
        ))
        .unwrap_or_default();
    assert_eq!(matrix.pointer("/run_id"), Some(&serde_json::json!("r1")));
    assert_eq!(matrix.pointer("/terminal"), Some(&serde_json::json!(true)));
    assert_eq!(matrix.pointer("/total_rows"), Some(&serde_json::json!(1)));
}

struct LaggingServer {
    facts: Arc<Mutex<Vec<kiln_review_core::change_review::CiFact>>>,
}

impl JobPort for LaggingServer {
    fn ready_runs(&self) -> Result<Vec<ReadyRun>, String> {
        Ok(vec![run("r1", "a")])
    }

    fn run_job(&self, run: &ReadyRun, _: &AtomicBool) -> Result<i32, String> {
        // The job exits while the server's fact is still unfinished.
        *locked(&self.facts) = vec![fact(
            &run.run_id,
            false,
            vec![check("checks.x86_64-linux.build", "running")],
        )];
        Ok(0)
    }
}

#[test]
fn an_unfinished_fact_is_not_published_until_it_turns_terminal() {
    let facts = Arc::new(Mutex::new(Vec::new()));
    let jobs = LaggingServer {
        facts: Arc::clone(&facts),
    };
    let shadow = LocalShadow {
        matrix: FactMatrix {
            facts: Arc::clone(&facts),
        },
        recorder: Recorder::default(),
    };
    let sleeps = AtomicU32::new(0);
    let mut log = Vec::new();
    let summary = drive(
        &jobs,
        Some(&shadow),
        &LoopConfig {
            poll_ms: 1,
            max_jobs: Some(1),
        },
        &AtomicBool::new(false),
        &|_| {
            if sleeps.fetch_add(1, Ordering::SeqCst) == 1 {
                *locked(&facts) = vec![fact(
                    "r1",
                    true,
                    vec![check("checks.x86_64-linux.build", "pass")],
                )];
            }
        },
        &|| 0,
        &mut |message| log.push(message.to_owned()),
    );
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.shadow_published, 1);
    assert_eq!(sleeps.load(Ordering::SeqCst), 2);
    assert_eq!(locked(&shadow.recorder.statuses).len(), 1);
}

#[test]
fn a_permanently_unfinished_fact_is_never_published() {
    let facts = Arc::new(Mutex::new(Vec::new()));
    let jobs = LaggingServer {
        facts: Arc::clone(&facts),
    };
    let shadow = LocalShadow {
        matrix: FactMatrix { facts },
        recorder: Recorder::default(),
    };
    let summary = drive(
        &jobs,
        Some(&shadow),
        &LoopConfig {
            poll_ms: 1,
            max_jobs: Some(1),
        },
        &AtomicBool::new(false),
        &|_| {},
        &|| 0,
        &mut |_| {},
    );
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.shadow_published, 0);
    assert!(locked(&shadow.recorder.statuses).is_empty());
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

const IDENTITY: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

#[test]
fn options_admit_defaults_bounds_and_the_shadow_group() {
    let minimal = parse_options(&args(&[
        "--profile",
        "/etc/worker.json",
        "--identity",
        IDENTITY,
    ]))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(minimal.poll_ms, 2_000);
    assert_eq!(minimal.max_jobs, None);
    assert!(minimal.shadow.is_none());

    let full = parse_options(&args(&[
        "--profile",
        "/etc/worker.json",
        "--identity",
        IDENTITY,
        "--poll-ms",
        "50",
        "--max-jobs",
        "3",
        "--publish-shadow-repo",
        "OnixResearch/kiln",
        "--developer-profile",
        "/etc/developer.json",
        "--developer-identity",
        IDENTITY,
        "--token-file",
        "/run/github.token",
    ]))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(full.poll_ms, 50);
    assert_eq!(full.max_jobs, Some(3));
    assert_eq!(
        full.shadow
            .as_ref()
            .map(|shadow| shadow.repository.as_str()),
        Some("OnixResearch/kiln")
    );
}

#[test]
fn options_fail_closed_on_malformed_or_inconsistent_arguments() {
    let base = ["--profile", "/etc/worker.json", "--identity", IDENTITY];
    let with = |extra: &[&str]| {
        let mut all = args(&base);
        all.extend(args(extra));
        parse_options(&all)
    };
    for bad in [
        &["--max-jobs", "0"][..],
        &["--max-jobs", "-1"],
        &["--max-jobs", "many"],
        &["--poll-ms", "0"],
        &["--poll-ms", "3600001"],
        &["--poll-ms"],
        &["--poll-ms", "--max-jobs"],
        &["--nope", "1"],
        &["--max-jobs", "1", "--max-jobs", "2"],
        // Shadow flags only make sense together.
        &["--publish-shadow-repo", "OnixResearch/kiln"],
        &["--token-file", "/run/github.token"],
        &[
            "--developer-profile",
            "/etc/developer.json",
            "--developer-identity",
            IDENTITY,
        ],
        &[
            "--publish-shadow-repo",
            "not-a-repository",
            "--developer-profile",
            "/etc/developer.json",
            "--developer-identity",
            IDENTITY,
        ],
    ] {
        assert!(with(bad).is_err(), "{bad:?} must be refused");
    }
    assert!(parse_options(&args(&["--profile", "/etc/worker.json"])).is_err());
    assert!(parse_options(&args(&["--identity", IDENTITY])).is_err());
}

#[test]
fn discovery_keeps_only_dispatched_rows_with_exact_revisions() {
    let rows = serde_json::json!({
        "runs": [
            {"id": "run-3", "attempt_id": "att-3", "source_revision": REVISION, "execution": {"native_id": "x"}},
            {"id": "run-2", "attempt_id": null, "source_revision": REVISION, "execution": {"native_id": "x"}},
            {"id": "run-1", "attempt_id": "att-1", "source_revision": REVISION, "execution": null},
            {"id": "run-0", "attempt_id": "att-0", "source_revision": "abc", "execution": {"native_id": "x"}},
            {"id": "bad/id", "attempt_id": "att-9", "source_revision": REVISION, "execution": {"native_id": "x"}},
            {"attempt_id": "att-8", "source_revision": REVISION, "execution": {"native_id": "x"}}
        ],
        "next_cursor": null
    });
    assert_eq!(parse_ready_runs(&rows), Ok(vec![run("run-3", "att-3")]));
    assert!(parse_ready_runs(&serde_json::json!({"rows": []})).is_err());
    assert!(parse_ready_runs(&serde_json::json!({"runs": "none"})).is_err());
}

/// The daemon discovers runs with `project_id` alone. The worker capability must
/// admit exactly that (and the exact-revision lookup) under the project scope.
#[test]
fn worker_capability_admits_project_discovery_and_nothing_wider() {
    let resource = |target: &str| {
        crate::auth::capability::WorkerRouteScope::from_http("GET", target)
            .map(|scope| scope.resource)
    };
    assert_eq!(
        resource("/api/runs?project_id=fixture"),
        Some("project:fixture".to_owned())
    );
    assert_eq!(
        resource("/api/runs?project_id=fixture&source_revision=abc"),
        Some("project:fixture".to_owned())
    );
    for denied in [
        "/api/runs",
        "/api/runs?project_id=",
        "/api/runs?source_revision=abc",
        "/api/runs?project_id=fixture&limit=5",
        "/api/runs?project_id=fixture&q=x",
        "/api/runs?project_id=fixture&project_id=other",
        "/api/runs?project_id=fixture&source_revision=abc&limit=5",
        "/api/runs?project_id=bad/id",
    ] {
        assert_eq!(resource(denied), None, "{denied}");
    }
}

const REVISION_2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const REVISION_3: &str = "cccccccccccccccccccccccccccccccccccccccc";
const REVISION_4: &str = "dddddddddddddddddddddddddddddddddddddddd";

fn fact_for_revision(
    run_id: &str,
    revision: &str,
    ordinal: u64,
    terminal: bool,
    checks: Vec<kiln_review_core::change_review::CiCheck>,
) -> kiln_review_core::change_review::CiFact {
    kiln_review_core::change_review::CiFact {
        project: "kiln".to_owned(),
        repository: "https://github.com/OnixResearch/kiln.git".to_owned(),
        revision: revision.to_owned(),
        run_id: run_id.to_owned(),
        ordinal,
        success: true,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal,
        untrusted: None,
        checks,
    }
}

fn run_row(
    id: &str,
    attempt_id: &str,
    revision: &str,
    ordinal: u64,
    phase: &str,
    outcome: &str,
) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "attempt_id": attempt_id,
        "source_revision": revision,
        "ordinal": ordinal,
        "phase": phase,
        "outcome": outcome,
        "execution": null,
    })
}

/// Scripted developer `/api/runs` endpoint that parses real JSON rows via
/// `parse_terminal_runs` on every poll.
struct FakeTerminalRuns {
    rows: Mutex<Vec<serde_json::Value>>,
    polls: AtomicU32,
    failures: AtomicU32,
    clock: AtomicU64,
}

impl FakeTerminalRuns {
    fn new(rows: Vec<serde_json::Value>) -> Self {
        Self {
            rows: Mutex::new(rows),
            polls: AtomicU32::new(0),
            failures: AtomicU32::new(0),
            clock: AtomicU64::new(0),
        }
    }
}

impl TerminalRunPort for FakeTerminalRuns {
    fn terminal_runs(&self) -> Result<Vec<TerminalRun>, String> {
        self.polls.fetch_add(1, Ordering::SeqCst);
        if self
            .failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err("developer HTTPS request failed".to_owned());
        }
        let payload = serde_json::json!({
            "runs": locked(&self.rows).clone(),
            "next_cursor": null,
        });
        parse_terminal_runs(&payload)
    }
}

#[test]
fn shadow_only_cli_admission_accepts_full_shadow_flags_and_rejects_invalid_combinations() {
    assert!(WORKER_DAEMON_USAGE.contains("--shadow-only"));

    let base_shadow = [
        "--profile",
        "/etc/worker.json",
        "--identity",
        IDENTITY,
        "--publish-shadow-repo",
        "OnixResearch/kiln",
        "--developer-profile",
        "/etc/developer.json",
        "--developer-identity",
        IDENTITY,
    ];
    let without_flag =
        parse_options(&args(&base_shadow)).unwrap_or_else(|error| unreachable!("{error}"));
    assert!(!without_flag.shadow_only);

    let mut with_flag = args(&base_shadow);
    with_flag.push("--shadow-only".to_owned());
    let parsed = parse_options(&with_flag).unwrap_or_else(|error| unreachable!("{error}"));
    assert!(parsed.shadow_only);
    assert_eq!(
        parsed
            .shadow
            .as_ref()
            .map(|shadow| shadow.repository.as_str()),
        Some("OnixResearch/kiln")
    );

    // Flag order independence with --token-file.
    let reordered = parse_options(&args(&[
        "--shadow-only",
        "--profile",
        "/etc/worker.json",
        "--identity",
        IDENTITY,
        "--developer-profile",
        "/etc/developer.json",
        "--developer-identity",
        IDENTITY,
        "--publish-shadow-repo",
        "OnixResearch/kiln",
        "--token-file",
        "/run/github.token",
    ]))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(reordered.shadow_only);
    assert_eq!(
        reordered
            .shadow
            .as_ref()
            .and_then(|shadow| shadow.token_file.as_deref()),
        Some("/run/github.token")
    );

    // Rejected without --publish-shadow-repo / shadow flags.
    for bad in [
        &[
            "--profile",
            "/etc/worker.json",
            "--identity",
            IDENTITY,
            "--shadow-only",
        ][..],
        &[
            "--profile",
            "/etc/worker.json",
            "--identity",
            IDENTITY,
            "--developer-profile",
            "/etc/developer.json",
            "--developer-identity",
            IDENTITY,
            "--shadow-only",
        ],
        &[
            "--profile",
            "/etc/worker.json",
            "--identity",
            IDENTITY,
            "--publish-shadow-repo",
            "OnixResearch/kiln",
            "--shadow-only",
        ],
        // Duplicated --shadow-only.
        &[
            "--profile",
            "/etc/worker.json",
            "--identity",
            IDENTITY,
            "--publish-shadow-repo",
            "OnixResearch/kiln",
            "--developer-profile",
            "/etc/developer.json",
            "--developer-identity",
            IDENTITY,
            "--shadow-only",
            "--shadow-only",
        ],
        // Unexpected value after boolean flag.
        &[
            "--profile",
            "/etc/worker.json",
            "--identity",
            IDENTITY,
            "--publish-shadow-repo",
            "OnixResearch/kiln",
            "--developer-profile",
            "/etc/developer.json",
            "--developer-identity",
            IDENTITY,
            "--shadow-only",
            "true",
        ],
    ] {
        assert!(
            parse_options(&args(bad)).is_err(),
            "{bad:?} must be refused"
        );
    }
}

#[test]
fn parse_terminal_runs_keeps_only_valid_terminal_rows_and_bounds_envelope() {
    let rows = serde_json::json!({
        "runs": [
            run_row("run-5", "att-5", REVISION, 5, "terminal", "Success"),
            run_row("run-4", "att-4", REVISION_2, 4, "active", "Pending"),
            run_row("run-3", "att-3", REVISION_2, 3, "unknown", "Unknown"),
            run_row("run-2", "att-2", "short", 2, "terminal", "Success"),
            run_row("bad/id", "att-1", REVISION, 1, "terminal", "Success"),
            {"id": "run-0", "attempt_id": "att-0", "source_revision": REVISION, "phase": "terminal", "outcome": "Success"}
        ],
        "next_cursor": null
    });
    assert_eq!(
        parse_terminal_runs(&rows),
        Ok(vec![TerminalRun {
            run_id: "run-5".to_owned(),
            attempt_id: "att-5".to_owned(),
            revision: REVISION.to_owned(),
            ordinal: 5,
            outcome: "Success".to_owned(),
        }])
    );
    assert!(parse_terminal_runs(&serde_json::json!({"rows": []})).is_err());
    assert!(parse_terminal_runs(&serde_json::json!({"runs": "none"})).is_err());
    let oversized = serde_json::json!({
        "runs": vec![run_row("run-1", "att-1", REVISION, 1, "terminal", "Success"); MAX_DISCOVERED_RUNS + 1]
    });
    assert!(parse_terminal_runs(&oversized).is_err());
}

#[test]
fn shadow_only_ignores_long_active_run_across_many_polls_and_publishes_once_when_terminal() {
    let discovery = FakeTerminalRuns::new(vec![run_row(
        "run-long", "att-1", REVISION, 10, "active", "Pending",
    )]);
    let facts = Arc::new(Mutex::new(Vec::new()));
    let shadow = LocalShadow {
        matrix: FactMatrix {
            facts: Arc::clone(&facts),
        },
        recorder: Recorder::default(),
    };
    let cancellation = Arc::new(AtomicBool::new(false));
    let sleeps = AtomicU32::new(0);
    let mut log = Vec::new();
    let summary = drive_shadow_only(
        &discovery,
        &shadow,
        &LoopConfig {
            poll_ms: 2_000,
            max_jobs: None,
        },
        &cancellation,
        &|ms| {
            discovery.clock.fetch_add(ms, Ordering::SeqCst);
            let n = sleeps.fetch_add(1, Ordering::SeqCst) + 1;
            // Stay active for 60 polls (well past MAX_SHADOW_POLLS = 30), then turn terminal.
            if n == 60 {
                *locked(&discovery.rows) = vec![run_row(
                    "run-long", "att-1", REVISION, 10, "terminal", "Success",
                )];
                *locked(&facts) = vec![fact_for_revision(
                    "run-long",
                    REVISION,
                    10,
                    true,
                    vec![check("checks.x86_64-linux.build", "pass")],
                )];
            }
            // Keep polling 5 more times after publication to prove it never double-publishes.
            if n >= 65 {
                cancellation.store(true, Ordering::SeqCst);
            }
        },
        &|| discovery.clock.load(Ordering::SeqCst),
        &mut |message| log.push(message.to_owned()),
    );
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.shadow_published, 1);
    assert!(summary.was_cancelled);
    assert_eq!(sleeps.load(Ordering::SeqCst), 65);
    let statuses = locked(&shadow.recorder.statuses).clone();
    assert_eq!(statuses.len(), 1);
    let rendered = format!("{statuses:?}");
    assert!(rendered.contains("kiln/ci-shadow"), "{rendered}");
    assert!(
        log.iter()
            .any(|line| line == &format!("published kiln/ci-shadow for run run-long ({REVISION})")),
        "{log:?}"
    );
}

#[test]
fn shadow_only_startup_catchup_publishes_only_newest_terminal_then_subsequent_completions() {
    let discovery = FakeTerminalRuns::new(vec![
        run_row("r4", "att-4", REVISION_4, 4, "active", "Pending"),
        run_row("r3", "att-3", REVISION_3, 3, "terminal", "Success"),
        run_row("r2", "att-2", REVISION_2, 2, "terminal", "Success"),
        run_row("r1", "att-1", REVISION, 1, "terminal", "Success"),
    ]);
    // Every pre-existing terminal run has a valid terminal canonical fact;
    // startup catch-up must still publish ONLY the newest one (r3).
    let facts = Arc::new(Mutex::new(vec![
        fact_for_revision("r1", REVISION, 1, true, vec![check("checks.build", "pass")]),
        fact_for_revision(
            "r2",
            REVISION_2,
            2,
            true,
            vec![check("checks.build", "pass")],
        ),
        fact_for_revision(
            "r3",
            REVISION_3,
            3,
            true,
            vec![check("checks.build", "pass")],
        ),
    ]));
    let shadow = LocalShadow {
        matrix: FactMatrix {
            facts: Arc::clone(&facts),
        },
        recorder: Recorder::default(),
    };
    let sleeps = AtomicU32::new(0);
    let mut log = Vec::new();
    let summary = drive_shadow_only(
        &discovery,
        &shadow,
        &LoopConfig {
            poll_ms: 10,
            max_jobs: Some(2),
        },
        &AtomicBool::new(false),
        &|ms| {
            discovery.clock.fetch_add(ms, Ordering::SeqCst);
            let n = sleeps.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 2 {
                *locked(&discovery.rows) = vec![
                    run_row("r4", "att-4", REVISION_4, 4, "terminal", "Success"),
                    run_row("r3", "att-3", REVISION_3, 3, "terminal", "Success"),
                    run_row("r2", "att-2", REVISION_2, 2, "terminal", "Success"),
                    run_row("r1", "att-1", REVISION, 1, "terminal", "Success"),
                ];
                locked(&facts).push(fact_for_revision(
                    "r4",
                    REVISION_4,
                    4,
                    true,
                    vec![check("checks.build", "pass")],
                ));
            }
        },
        &|| discovery.clock.load(Ordering::SeqCst),
        &mut |message| log.push(message.to_owned()),
    );
    assert_eq!(summary.completed, 2);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.shadow_published, 2);
    assert!(!summary.was_cancelled);
    let statuses = locked(&shadow.recorder.statuses).clone();
    assert_eq!(statuses.len(), 2);
    let rendered_first = format!("{:?}", statuses.first());
    let rendered_second = format!("{:?}", statuses.get(1));
    assert!(rendered_first.contains(REVISION_3), "{rendered_first}");
    assert!(rendered_second.contains(REVISION_4), "{rendered_second}");
    assert!(
        !log.iter()
            .any(|line| line.contains("run r1") || line.contains("run r2")),
        "historical runs must not be published: {log:?}"
    );
}

struct FlakyShadow {
    outcomes: Mutex<VecDeque<Result<ShadowDisposition, String>>>,
    attempts_at: Mutex<Vec<u64>>,
    clock: Arc<AtomicU64>,
    fallback: Option<LocalShadow>,
    cancel_on_attempt: Option<Arc<AtomicBool>>,
}

impl ShadowPort for FlakyShadow {
    fn publish(&self, run: &ReadyRun) -> Result<ShadowDisposition, String> {
        locked(&self.attempts_at).push(self.clock.load(Ordering::SeqCst));
        if let Some(cancel) = &self.cancel_on_attempt {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(outcome) = locked(&self.outcomes).pop_front() {
            return outcome;
        }
        match &self.fallback {
            Some(local) => local.publish(run),
            None => Err("shadow status GitHub publication refused (permanent)".to_owned()),
        }
    }
}

#[test]
fn shadow_only_retries_transient_failure_with_backoff_and_caps_permanent_failure() {
    // Part 1: transient failure recovers after backoff and publishes via real LocalShadow.
    let discovery = FakeTerminalRuns::new(vec![run_row(
        "r1", "att-1", REVISION, 1, "terminal", "Success",
    )]);
    let facts = Arc::new(Mutex::new(vec![fact_for_revision(
        "r1",
        REVISION,
        1,
        true,
        vec![check("checks.build", "pass")],
    )]));
    let clock = Arc::new(AtomicU64::new(0));
    let recorder = Recorder::default();
    let flaky = FlakyShadow {
        outcomes: Mutex::new(VecDeque::from([Err(
            "shadow status GitHub publication refused (transient)".to_owned(),
        )])),
        attempts_at: Mutex::new(Vec::new()),
        clock: Arc::clone(&clock),
        fallback: Some(LocalShadow {
            matrix: FactMatrix { facts },
            recorder: recorder.clone(),
        }),
        cancel_on_attempt: None,
    };
    let mut log = Vec::new();
    let summary = drive_shadow_only(
        &discovery,
        &flaky,
        &LoopConfig {
            poll_ms: 10,
            max_jobs: Some(1),
        },
        &AtomicBool::new(false),
        &|ms| {
            clock.fetch_add(ms, Ordering::SeqCst);
        },
        &|| clock.load(Ordering::SeqCst),
        &mut |message| log.push(message.to_owned()),
    );
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.shadow_published, 1);
    assert_eq!(*locked(&flaky.attempts_at), [0, 10]);
    assert_eq!(locked(&recorder.statuses).len(), 1);

    // Part 2: permanently failing run is retried MAX_JOB_ATTEMPTS (3) times at [0, 10, 30]
    // then marked seen and never retried on subsequent polls.
    let discovery2 = FakeTerminalRuns::new(vec![run_row(
        "r2", "att-2", REVISION_2, 2, "terminal", "Success",
    )]);
    let clock2 = Arc::new(AtomicU64::new(0));
    let permanent = FlakyShadow {
        outcomes: Mutex::new(VecDeque::new()),
        attempts_at: Mutex::new(Vec::new()),
        clock: Arc::clone(&clock2),
        fallback: None,
        cancel_on_attempt: None,
    };
    let cancellation = Arc::new(AtomicBool::new(false));
    let sleeps = AtomicU32::new(0);
    let mut log2 = Vec::new();
    let summary2 = drive_shadow_only(
        &discovery2,
        &permanent,
        &LoopConfig {
            poll_ms: 10,
            max_jobs: None,
        },
        &cancellation,
        &|ms| {
            clock2.fetch_add(ms, Ordering::SeqCst);
            if sleeps.fetch_add(1, Ordering::SeqCst) + 1 >= 6 {
                cancellation.store(true, Ordering::SeqCst);
            }
        },
        &|| clock2.load(Ordering::SeqCst),
        &mut |message| log2.push(message.to_owned()),
    );
    assert_eq!(*locked(&permanent.attempts_at), [0, 10, 30]);
    assert_eq!(summary2.completed, 1);
    assert_eq!(summary2.failed, 1);
    assert_eq!(summary2.shadow_published, 0);
    assert!(summary2.was_cancelled);
    assert!(
        log2.iter()
            .any(|line| line.contains("failed permanently after 3 attempt(s)")),
        "{log2:?}"
    );
}

#[test]
fn shadow_only_graceful_cancellation_stops_cleanly_before_start_and_during_publish() {
    let discovery = FakeTerminalRuns::new(vec![run_row(
        "r1", "att-1", REVISION, 1, "terminal", "Success",
    )]);
    let clock = Arc::new(AtomicU64::new(0));
    let shadow = FlakyShadow {
        outcomes: Mutex::new(VecDeque::new()),
        attempts_at: Mutex::new(Vec::new()),
        clock: Arc::clone(&clock),
        fallback: None,
        cancel_on_attempt: None,
    };
    let pre_cancelled = drive_shadow_only(
        &discovery,
        &shadow,
        &LoopConfig {
            poll_ms: 10,
            max_jobs: Some(1),
        },
        &AtomicBool::new(true),
        &|_| {},
        &|| 0,
        &mut |_| {},
    );
    assert!(pre_cancelled.was_cancelled);
    assert_eq!(pre_cancelled.completed, 0);
    assert_eq!(discovery.polls.load(Ordering::SeqCst), 0);

    // Cancelled during a failing publish does not record a failure.
    let cancellation = Arc::new(AtomicBool::new(false));
    let interrupting_shadow = FlakyShadow {
        outcomes: Mutex::new(VecDeque::from([Err("interrupted".to_owned())])),
        attempts_at: Mutex::new(Vec::new()),
        clock: Arc::clone(&clock),
        fallback: None,
        cancel_on_attempt: Some(Arc::clone(&cancellation)),
    };
    let during = drive_shadow_only(
        &discovery,
        &interrupting_shadow,
        &LoopConfig {
            poll_ms: 10,
            max_jobs: None,
        },
        &cancellation,
        &|_| {},
        &|| 0,
        &mut |_| {},
    );
    assert!(during.was_cancelled);
    assert_eq!(during.completed, 0);
    assert_eq!(during.failed, 0);
}

struct FakeRefWatch {
    tip: Mutex<String>,
    known: Mutex<BTreeSet<String>>,
    submitted: Mutex<Vec<String>>,
    outcomes: Mutex<VecDeque<Result<String, String>>>,
}

impl RefWatchPort for FakeRefWatch {
    fn resolve_revision(&self) -> Result<String, String> {
        Ok(locked(&self.tip).clone())
    }

    fn known_revisions(&self) -> Result<BTreeSet<String>, String> {
        Ok(locked(&self.known).clone())
    }

    fn submit_run(&self, revision: &str) -> Result<String, String> {
        locked(&self.submitted).push(revision.to_owned());
        let outcome = locked(&self.outcomes)
            .pop_front()
            .unwrap_or_else(|| Ok(format!("run-for-{revision}")));
        if outcome.is_ok() {
            locked(&self.known).insert(revision.to_owned());
        }
        outcome
    }
}

#[test]
fn watch_ref_option_admission_and_validation() -> Result<(), String> {
    let base = vec![
        "--profile".into(),
        "/tmp/worker.json".into(),
        "--identity".into(),
        "0".repeat(64),
        "--publish-shadow-repo".into(),
        "OnixResearch/kiln".into(),
        "--developer-profile".into(),
        "/tmp/dev.json".into(),
        "--developer-identity".into(),
        "1".repeat(64),
    ];
    // --watch-ref without --shadow-only must fail closed.
    let mut without_shadow_only = base.clone();
    without_shadow_only.extend(["--watch-ref".into(), "refs/heads/main".into()]);
    assert!(parse_options(&without_shadow_only).is_err());

    // Valid --shadow-only + --watch-ref succeeds.
    let mut valid = base.clone();
    valid.extend([
        "--shadow-only".into(),
        "--watch-ref".into(),
        "refs/heads/main".into(),
    ]);
    let parsed = parse_options(&valid)?;
    assert_eq!(parsed.watch_ref.as_deref(), Some("refs/heads/main"));

    // Malformed refs fail closed.
    for bad in [
        "main",
        "refs/",
        "refs/heads/../main",
        "refs/heads/main.lock",
        "refs/heads/a b",
        "refs/heads/main/",
    ] {
        assert!(validate_watch_ref(bad).is_err(), "{bad} must be rejected");
    }

    let envelope = serde_json::json!({
        "runs": [
            { "source_revision": REVISION, "phase": "active" },
            { "source_revision": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "phase": "terminal" },
            { "source_revision": "not-hex", "phase": "terminal" }
        ]
    });
    let known = parse_known_revisions(&envelope)?;
    assert_eq!(known.len(), 2);
    assert!(known.contains(REVISION));
    Ok(())
}

#[test]
fn shadow_only_with_watch_ref_triggers_new_revision_once_and_skips_known() {
    let rev_old = REVISION;
    let rev_new = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let watcher = FakeRefWatch {
        tip: Mutex::new(rev_old.to_owned()),
        known: Mutex::new(BTreeSet::from([rev_old.to_owned()])),
        submitted: Mutex::new(Vec::new()),
        outcomes: Mutex::new(VecDeque::from([
            Err("transient 503".to_owned()),
            Ok("web-run-new".to_owned()),
        ])),
    };
    let discovery = FakeTerminalRuns::new(Vec::new());
    let clock = Arc::new(AtomicU64::new(0));
    let shadow = FlakyShadow {
        outcomes: Mutex::new(VecDeque::from([Ok(ShadowDisposition::Published)])),
        attempts_at: Mutex::new(Vec::new()),
        clock: Arc::clone(&clock),
        fallback: None,
        cancel_on_attempt: None,
    };
    let cancellation = AtomicBool::new(false);
    let sleeps = AtomicU32::new(0);
    let mut log = Vec::new();
    let summary = drive_shadow_only_with_watch(
        ShadowOnlyPorts {
            discovery: &discovery,
            shadow: &shadow,
            ref_watch: Some(&watcher),
        },
        &LoopConfig {
            poll_ms: 10,
            max_jobs: Some(1),
        },
        &cancellation,
        &|ms| {
            clock.fetch_add(ms, Ordering::SeqCst);
            let step = sleeps.fetch_add(1, Ordering::SeqCst) + 1;
            if step == 1 {
                // Move tip to a new revision with no existing run.
                *locked(&watcher.tip) = rev_new.to_owned();
            } else if step == 3 {
                // Simulate the newly triggered run finishing terminal.
                locked(&discovery.rows).push(run_row(
                    "web-run-new",
                    "att-new",
                    rev_new,
                    2,
                    "terminal",
                    "Success",
                ));
            } else if step >= 8 {
                cancellation.store(true, Ordering::SeqCst);
            }
        },
        &|| clock.load(Ordering::SeqCst),
        &mut |message| log.push(message.to_owned()),
    );
    // Old revision was never submitted; new revision retried once then succeeded and was not re-submitted.
    assert_eq!(*locked(&watcher.submitted), vec![rev_new, rev_new]);
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.shadow_published, 1);
    assert!(!summary.was_cancelled);
    assert!(
        log.iter()
            .any(|line| line.contains("watch-ref triggered run web-run-new")),
        "{log:?}"
    );
}
