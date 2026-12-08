//! `worker-daemon`: loop semantics, argument admission, run discovery parsing,
//! and shadow publication driven from the real canonical-fact matrix projection.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_adapter_github::outbox::{CheckRunPort, CheckRunRequest};
use kiln_adapter_github::status::{Publication, StatusPlan, StatusPort, request_identity};
use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;
use kiln_provider_api::PortResult;

use super::super::shadow_status::{MatrixSource, execute_shadow_status, parse_request, read_matrix};
use super::super::worker_daemon::{
    DaemonSummary, JobPort, LoopConfig, MAX_RETRY_BACKOFF_MS, ReadyRun, ShadowDisposition,
    ShadowPort, drive, parse_options, parse_ready_runs, retry_backoff_ms,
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

fn check(name: &str, outcome: &str) -> kiln_review_core::change_review::CiCheck {
    kiln_review_core::change_review::CiCheck {
        name: name.to_owned(),
        kind: "test".to_owned(),
        outcome: outcome.to_owned(),
        artifact_digest: None,
    }
}

fn fact(
    run_id: &str,
    terminal: bool,
    checks: Vec<kiln_review_core::change_review::CiCheck>,
) -> kiln_review_core::change_review::CiFact {
    kiln_review_core::change_review::CiFact {
        project: "kiln".to_owned(),
        repository: "https://github.com/OnixResearch/kiln.git".to_owned(),
        revision: REVISION.to_owned(),
        run_id: run_id.to_owned(),
        ordinal: 1,
        success: true,
        full_run: true,
        clean: true,
        scope_identity: None,
        terminal,
        untrusted: None,
        checks,
    }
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
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1))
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
    let outcome = drive_with(&jobs, None, Some(2), &AtomicBool::new(false), &no_sleep_hook);
    assert_eq!(jobs.executed(), ["r1/a", "r2/a"]);
    assert_eq!(outcome.summary.completed, 2);
    assert_eq!(outcome.summary.failed, 0);
    assert!(!outcome.summary.was_cancelled);
    assert_eq!(outcome.sleeps, 0);
    assert_eq!(
        locked(&jobs.ready).iter().map(|run| run.run_id.as_str()).collect::<Vec<_>>(),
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
    let outcome = drive_polled(&jobs, None, 10, Some(1), &AtomicBool::new(false), &no_sleep_hook);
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
    let outcome = drive_polled(&jobs, None, 10, Some(2), &AtomicBool::new(false), &no_sleep_hook);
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
    assert_eq!(retry_backoff_ms(MAX_RETRY_BACKOFF_MS, 3), MAX_RETRY_BACKOFF_MS);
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
    let outcome = drive_with(&jobs, None, Some(1), &AtomicBool::new(false), &no_sleep_hook);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 1);
    assert!(!outcome.summary.was_cancelled);
}

#[test]
fn a_transient_execution_failure_is_retried_and_then_succeeds() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    locked(&jobs.results).push_back(Err("worker observed capacity exhausted".to_owned()));
    let outcome = drive_with(&jobs, None, Some(1), &AtomicBool::new(false), &no_sleep_hook);
    assert_eq!(jobs.executed(), ["r1/a", "r1/a"]);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 0);
}

#[test]
fn a_nonzero_exit_is_a_final_failed_run_and_never_retried() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], false);
    locked(&jobs.results).push_back(Ok(1));
    let outcome = drive_with(&jobs, None, Some(1), &AtomicBool::new(false), &no_sleep_hook);
    assert_eq!(jobs.executed(), ["r1/a"]);
    assert_eq!(outcome.summary.completed, 1);
    assert_eq!(outcome.summary.failed, 1);
}

#[test]
fn a_discovery_failure_is_logged_and_the_loop_keeps_polling() {
    let jobs = FakeJobs::new(vec![run("r1", "a")], true);
    jobs.discovery_failures.store(2, Ordering::SeqCst);
    let outcome = drive_with(&jobs, None, Some(1), &AtomicBool::new(false), &no_sleep_hook);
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
            BTreeMap::from([("GITHUB_TOKEN".to_owned(), "ghp_testtoken0123456789".to_owned())]),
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
    assert!(shadow.matrix.fetch_matrix(&format!(
        "{}?repo=onixresearch/kiln&revision={REVISION}",
        crate::ciproj::MATRIX_ROUTE
    ))
    .is_err());
    let outcome = drive_with(&jobs, Some(&shadow), Some(1), &AtomicBool::new(false), &no_sleep_hook);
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
    let minimal = parse_options(&args(&["--profile", "/etc/worker.json", "--identity", IDENTITY]))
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
        full.shadow.as_ref().map(|shadow| shadow.repository.as_str()),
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
        &["--developer-profile", "/etc/developer.json", "--developer-identity", IDENTITY],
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
    assert_eq!(
        parse_ready_runs(&rows),
        Ok(vec![run("run-3", "att-3")])
    );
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
