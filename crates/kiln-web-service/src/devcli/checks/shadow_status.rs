//! `ci shadow-status`: matrix projection through `aggregate_update_in_mode`,
//! shadow isolation and publication through `GithubOutboxSink::new_shadow`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use kiln_adapter_github::outbox::{CheckRunPort, CheckRunRequest};
use kiln_adapter_github::status::{
    Publication, StatusConfig, StatusPlan, StatusPort, request_identity,
};
use kiln_ci_core::forge_projection::{
    AggregateMode, AttributeRow, AttributeStatus, CandidateBinding, CommitState, ForgeKind, Lane,
    ProjectedRevisionKind, RepositoryKey, aggregate_update_in_mode,
};
use kiln_ci_core::parity_cutover::{ShadowCacheAccess, ShadowEffectsPolicy, ShadowIsolationPolicy};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};

use super::super::shadow_status::{
    MatrixSnapshot, MatrixSource, OUTPUT_SCHEMA, ShadowStatusRequest, execute_shadow_status,
    parse_request, plan_update, publish_update, read_matrix,
};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TOKEN: &str = "ghp_supersecrettokenvalue0123456789";

type Options = BTreeMap<&'static str, Vec<String>>;

fn options(extra: &[&'static str]) -> Options {
    let mut options: Options = BTreeMap::new();
    options.insert("--project", vec!["kiln".to_owned()]);
    options.insert("--repo", vec!["OnixResearch/Kiln".to_owned()]);
    options.insert("--revision", vec![SHA.to_owned()]);
    for flag in extra {
        options.insert(flag, vec!["true".to_owned()]);
    }
    options
}

fn borrowed(options: &Options) -> BTreeMap<&str, Vec<String>> {
    options
        .iter()
        .map(|(key, value)| (*key, value.clone()))
        .collect()
}

fn request() -> ShadowStatusRequest {
    parse_request(&borrowed(&options(&[]))).unwrap_or_else(|_| unreachable!())
}

fn env() -> crate::host::ProcessEnv {
    crate::host::ProcessEnv::from_map(
        BTreeMap::from([("GITHUB_TOKEN".to_owned(), TOKEN.to_owned())]),
        std::path::PathBuf::from("/"),
    )
}

fn policy() -> ShadowIsolationPolicy {
    ShadowIsolationPolicy::reviewed_default()
}

fn status_name(status: AttributeStatus) -> serde_json::Value {
    serde_json::to_value(status).unwrap_or_default()
}

fn rows(statuses: &[AttributeStatus]) -> Vec<AttributeRow> {
    statuses
        .iter()
        .enumerate()
        .map(|(index, status)| AttributeRow {
            attribute: format!("checks.x86_64-linux.t{index:03}"),
            status: *status,
        })
        .collect()
}

/// One matrix page over `all[from..to]`; `next` is the cursor to the next page.
fn page(
    run_id: &str,
    terminal: bool,
    gate_success: bool,
    all: &[AttributeRow],
    range: std::ops::Range<usize>,
    next: Option<&str>,
) -> serde_json::Value {
    let slice: Vec<serde_json::Value> = all
        .get(range)
        .unwrap_or_default()
        .iter()
        .map(|row| {
            serde_json::json!({"attribute": row.attribute, "status": status_name(row.status)})
        })
        .collect();
    serde_json::json!({
        "schema": "kiln.ci-matrix.v1",
        "repository": "onixresearch/kiln",
        "revision": SHA,
        "run_id": run_id,
        "project": "kiln",
        "terminal": terminal,
        "gate_success": gate_success,
        "rows": slice,
        "next_cursor": next,
        "limit": 500,
        "total_rows": all.len(),
        "matched_rows": all.len(),
        "summary": {},
        "aggregate": "pending",
    })
}

fn single_page(
    terminal: bool,
    gate_success: bool,
    statuses: &[AttributeStatus],
) -> serde_json::Value {
    let all = rows(statuses);
    let end = all.len();
    page("run-7", terminal, gate_success, &all, 0..end, None)
}

/// Serves fixed pages; each request is recorded.
struct Fixture {
    pages: Vec<(Option<String>, Result<serde_json::Value, String>)>,
    requests: Mutex<Vec<String>>,
}

impl Fixture {
    fn one(matrix: serde_json::Value) -> Self {
        Self {
            pages: vec![(None, Ok(matrix))],
            requests: Mutex::new(Vec::new()),
        }
    }
    fn failing(error: &str) -> Self {
        Self {
            pages: vec![(None, Err(error.to_owned()))],
            requests: Mutex::new(Vec::new()),
        }
    }
    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl MatrixSource for Fixture {
    fn fetch_matrix(&self, path: &str) -> Result<serde_json::Value, String> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.to_owned());
        let after = path
            .split_once("&after=")
            .map(|(_, cursor)| cursor.to_owned());
        self.pages
            .iter()
            .find(|(cursor, _)| *cursor == after)
            .map(|(_, page)| page.clone())
            .unwrap_or_else(|| Err("fixture has no such page".to_owned()))
    }
}

/// Records every write; fails like GitHub when `failure` is set.
#[derive(Clone, Default)]
struct Recorder {
    statuses: Arc<Mutex<Vec<StatusPlan>>>,
    check_runs: Arc<AtomicUsize>,
    failure: Option<PortFailure>,
}

impl Recorder {
    fn statuses(&self) -> Vec<StatusPlan> {
        self.statuses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl StatusPort for Recorder {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        let mut statuses = self
            .statuses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        statuses.push(plan.clone());
        Ok(Publication {
            status_id: statuses.len() as u64,
            request_identity: request_identity(plan)?,
        })
    }
    fn reconcile(&mut self, _: &StatusPlan) -> PortResult<Option<Publication>> {
        Ok(None)
    }
}

impl CheckRunPort for Recorder {
    fn publish_check_run(&mut self, _: &CheckRunRequest) -> PortResult<u64> {
        self.check_runs.fetch_add(1, Ordering::SeqCst);
        Ok(1)
    }
}

struct Run {
    result: Result<super::super::shadow_status::ShadowStatusOutcome, String>,
    recorder: Recorder,
    connected: usize,
    config: Option<StatusConfig>,
}

fn run(
    fixture: &Fixture,
    options: &Options,
    policy: &ShadowIsolationPolicy,
    recorder: Recorder,
) -> Run {
    run_with_env(fixture, options, policy, recorder, &env())
}

fn run_with_env(
    fixture: &Fixture,
    options: &Options,
    policy: &ShadowIsolationPolicy,
    recorder: Recorder,
    env: &crate::host::ProcessEnv,
) -> Run {
    let connected = AtomicUsize::new(0);
    let config = Mutex::new(None);
    let port = recorder.clone();
    let result = execute_shadow_status(
        fixture,
        &borrowed(options),
        env,
        policy,
        5_000,
        |status_config, _secret| {
            connected.fetch_add(1, Ordering::SeqCst);
            *config
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(status_config);
            Ok(port)
        },
    );
    Run {
        result,
        recorder,
        connected: connected.load(Ordering::SeqCst),
        config: config
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

/// Non-panicking JSON pointer lookup; missing paths read as `null`.
fn field(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value.pointer(pointer).cloned().unwrap_or_default()
}

fn payload_of(matrix: serde_json::Value) -> Result<serde_json::Value, String> {
    let outcome = run(
        &Fixture::one(matrix),
        &options(&[]),
        &policy(),
        Recorder::default(),
    )
    .result?;
    Ok(field(&outcome.output, "/payload"))
}

use AttributeStatus::{Failed, Queued, Running, Succeeded};

#[test]
fn matrix_outcomes_map_to_shadow_success_failure_pending_and_error() {
    let success = payload_of(single_page(true, true, &[Succeeded; 4])).unwrap_or_default();
    assert_eq!(field(&success, "/state"), "success");
    assert_eq!(field(&success, "/context"), "kiln/ci-shadow");
    assert!(
        field(&success, "/description")
            .as_str()
            .is_some_and(|text| text.starts_with("Kiln run ") && text.ends_with(" state success"))
    );
    assert_eq!(
        field(&success, "/summary"),
        "4 of 4 succeeded, 0 failed, 0 pending, 0 errored, 0 skipped"
    );

    let failure = payload_of(single_page(
        true,
        false,
        &[Succeeded, Succeeded, Succeeded, Failed],
    ))
    .unwrap_or_default();
    assert_eq!(field(&failure, "/state"), "failure");

    let pending = payload_of(single_page(
        false,
        true,
        &[Succeeded, Succeeded, Running, Queued],
    ))
    .unwrap_or_default();
    assert_eq!(field(&pending, "/state"), "pending");

    let error = payload_of(single_page(true, true, &[])).unwrap_or_default();
    assert_eq!(field(&error, "/state"), "error");
}

#[test]
fn success_is_never_projected_for_an_unfinished_run_or_failed_gate() {
    let unfinished = payload_of(single_page(false, true, &[Succeeded; 4])).unwrap_or_default();
    assert_eq!(field(&unfinished, "/state"), "pending");
    let gate = payload_of(single_page(true, false, &[Succeeded; 4])).unwrap_or_default();
    assert_eq!(field(&gate, "/state"), "failure");
}

#[test]
fn the_update_is_built_by_the_shadow_projection_mode() {
    let snapshot = MatrixSnapshot {
        run_id: "run-7".to_owned(),
        terminal: true,
        gate_success: true,
        rows: rows(&[Succeeded; 3]),
    };
    let update = plan_update(&request(), &snapshot, &policy()).unwrap_or_else(|_| unreachable!());
    assert_eq!(update.key.context.as_str(), "kiln/ci-shadow");
    assert!(update.key.context.is_shadow());
    assert_eq!(update.state, CommitState::Success);
    assert_eq!(update.external_id.len(), 64);
}

#[test]
fn matrix_pages_are_read_to_completion_and_stay_consistent() {
    let all = rows(&[Succeeded, Succeeded, Succeeded, Failed]);
    let cursor = "checks.x86_64-linux.t001";
    let first = page("run-7", true, true, &all, 0..2, Some(cursor));
    let second = page("run-7", true, true, &all, 2..4, None);
    let fixture = Fixture {
        pages: vec![
            (None, Ok(first.clone())),
            (Some(cursor.to_owned()), Ok(second)),
        ],
        requests: Mutex::new(Vec::new()),
    };
    let snapshot =
        read_matrix(&fixture, &request()).unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(snapshot.rows, all);
    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .first()
            .is_some_and(|url| url.contains("&limit=500"))
    );
    assert!(
        requests
            .get(1)
            .is_some_and(|url| url.ends_with(&format!("&after={cursor}")))
    );

    // A different run on a later page is refused.
    let switched = Fixture {
        pages: vec![
            (None, Ok(first.clone())),
            (
                Some(cursor.to_owned()),
                Ok(page("run-8", true, true, &all, 2..4, None)),
            ),
        ],
        requests: Mutex::new(Vec::new()),
    };
    assert!(
        read_matrix(&switched, &request())
            .err()
            .unwrap_or_default()
            .contains("changed")
    );

    // A flipped terminal flag is refused.
    let flipped = Fixture {
        pages: vec![
            (None, Ok(first.clone())),
            (
                Some(cursor.to_owned()),
                Ok(page("run-7", false, true, &all, 2..4, None)),
            ),
        ],
        requests: Mutex::new(Vec::new()),
    };
    assert!(read_matrix(&flipped, &request()).is_err());

    // The last page must complete the advertised total.
    let short = Fixture {
        pages: vec![(None, Ok(page("run-7", true, true, &all, 0..2, None)))],
        requests: Mutex::new(Vec::new()),
    };
    assert!(
        read_matrix(&short, &request())
            .err()
            .unwrap_or_default()
            .contains("incomplete")
    );
}

#[test]
fn plan_fails_closed_on_mismatched_or_malformed_matrices() {
    let good = single_page(true, true, &[Succeeded; 4]);
    let mut cases: Vec<(&str, serde_json::Value)> = Vec::new();
    for (name, key, value) in [
        ("revision", "revision", serde_json::json!(OTHER_SHA)),
        (
            "repository",
            "repository",
            serde_json::json!("onixresearch/other"),
        ),
        ("project", "project", serde_json::json!("other")),
        ("schema", "schema", serde_json::json!("kiln.ci-matrix.v0")),
        ("run id", "run_id", serde_json::json!("run/../7")),
        (
            "rows",
            "rows",
            serde_json::json!([{"attribute": "x", "status": "green"}]),
        ),
        ("total", "total_rows", serde_json::json!("many")),
        ("cursor", "next_cursor", serde_json::json!(7)),
    ] {
        let mut changed = good.clone();
        if let Some(map) = changed.as_object_mut() {
            map.insert(key.to_owned(), value);
        }
        cases.push((name, changed));
    }
    cases.push(("empty object", serde_json::json!({})));
    cases.push(("null", serde_json::Value::Null));
    let mut no_rows = good.clone();
    if let Some(object) = no_rows.as_object_mut() {
        object.remove("rows");
    }
    cases.push(("missing rows", no_rows));
    for (name, case) in cases {
        assert!(payload_of(case).is_err(), "{name} must fail closed");
    }
}

#[test]
fn unisolated_policies_never_yield_a_payload_or_a_connection() {
    let mut collides = policy();
    collides.shadow_context = "kiln/ci".to_owned();
    let mut empty = policy();
    empty.shadow_context = String::new();
    let mut writable = policy();
    writable.cache_access = ShadowCacheAccess::ReadWrite;
    let mut effects = policy();
    effects.production_effects = ShadowEffectsPolicy::Enabled;
    let mut gc = policy();
    gc.shadow_gc_root_prefix = gc.production_gc_root_prefix.clone();
    let fixture = Fixture::one(single_page(true, true, &[Succeeded; 4]));
    for unisolated in [collides, empty, writable, effects, gc] {
        for flags in [&[][..], &["--execute"][..]] {
            let outcome = run(&fixture, &options(flags), &unisolated, Recorder::default());
            assert!(outcome.result.is_err());
            assert_eq!(outcome.connected, 0);
            assert!(outcome.recorder.statuses().is_empty());
        }
    }
    // Isolation is refused before the matrix is even requested.
    assert!(fixture.requests().is_empty());
}

#[test]
fn dry_run_is_the_default_and_never_connects_to_github() {
    let fixture = Fixture::one(single_page(true, true, &[Succeeded; 4]));
    for explicit in [options(&[]), options(&["--dry-run"])] {
        let outcome = run(&fixture, &explicit, &policy(), Recorder::default());
        assert_eq!(outcome.connected, 0);
        assert!(outcome.recorder.statuses().is_empty());
        let outcome = outcome
            .result
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(field(&outcome.output, "/published"), false);
        assert_eq!(field(&outcome.output, "/schema"), OUTPUT_SCHEMA);
        assert_eq!(field(&outcome.output, "/mode"), "dry-run");
        assert_eq!(field(&outcome.output, "/payload/context"), "kiln/ci-shadow");
        assert_eq!(field(&outcome.output, "/payload/state"), "success");
        assert_eq!(field(&outcome.output, "/revision"), SHA);
    }
}

#[test]
fn execute_publishes_exactly_one_isolated_shadow_status_through_the_sink() {
    let fixture = Fixture::one(single_page(
        true,
        false,
        &[Succeeded, Succeeded, Succeeded, Failed],
    ));
    let outcome = run(
        &fixture,
        &options(&["--execute"]),
        &policy(),
        Recorder::default(),
    );
    assert_eq!(outcome.connected, 1);
    let config = outcome.config.unwrap_or_else(|| unreachable!());
    assert_eq!(config.context, "kiln/ci-shadow");
    assert_eq!(config.shadow_isolation, Some(policy()));
    let statuses = outcome.recorder.statuses();
    assert_eq!(outcome.recorder.check_runs.load(Ordering::SeqCst), 0);
    let [plan] = statuses.as_slice() else {
        unreachable!("exactly one status is written");
    };
    // Repository casing is preserved for the GitHub endpoint.
    assert_eq!(
        (plan.owner.as_str(), plan.repository.as_str()),
        ("OnixResearch", "Kiln")
    );
    assert_eq!(plan.context, "kiln/ci-shadow");
    assert_eq!(plan.revision, SHA);
    assert_eq!(
        plan.state,
        kiln_adapter_github::status::StatusState::Failure
    );
    let outcome = outcome
        .result
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(field(&outcome.output, "/published"), true);
    assert_eq!(field(&outcome.output, "/mode"), "execute");
    assert_eq!(
        field(&outcome.output, "/payload/description"),
        plan.description()
    );
    assert!(!outcome.output.to_string().contains(TOKEN));
}

#[test]
fn github_failure_is_an_error_that_never_leaks_the_token() {
    for failure in [
        PortFailure::Domain(kiln_types::Diagnostic::new(
            "github_status_denied",
            "status",
            "GitHub denied the status request",
        )),
        PortFailure::Unknown(InfrastructureFailure {
            code: "github_status_timeout_unknown".to_owned(),
            message: "Status write outcome is unknown".to_owned(),
        }),
    ] {
        let code = match &failure {
            PortFailure::Domain(diagnostic) => diagnostic.code.clone(),
            PortFailure::Unknown(detail) => detail.code.clone(),
            _ => unreachable!(),
        };
        let recorder = Recorder {
            failure: Some(failure),
            ..Recorder::default()
        };
        let outcome = run(
            &Fixture::one(single_page(true, true, &[Succeeded; 4])),
            &options(&["--execute"]),
            &policy(),
            recorder,
        );
        let error = outcome.result.err().unwrap_or_default();
        assert!(error.contains(&code), "{error}");
        assert!(!error.contains(TOKEN));
        assert!(outcome.recorder.statuses().is_empty());
    }
}

#[test]
fn missing_matrix_or_mismatch_fails_closed_before_any_connection() {
    let missing =
        Fixture::failing("developer service rejected request (HTTP 404, matrix_not_found)");
    let outcome = run(
        &missing,
        &options(&["--execute"]),
        &policy(),
        Recorder::default(),
    );
    assert!(
        outcome
            .result
            .err()
            .unwrap_or_default()
            .contains("CI matrix unavailable")
    );
    assert_eq!(outcome.connected, 0);

    let mut stale = single_page(true, true, &[Succeeded; 4]);
    if let Some(map) = stale.as_object_mut() {
        map.insert("revision".to_owned(), serde_json::json!(OTHER_SHA));
    }
    let outcome = run(
        &Fixture::one(stale),
        &options(&["--execute"]),
        &policy(),
        Recorder::default(),
    );
    assert!(
        outcome
            .result
            .err()
            .unwrap_or_default()
            .contains("revision mismatch")
    );
    assert_eq!(outcome.connected, 0);
}

#[test]
fn execute_requires_a_credential_and_excludes_dry_run() {
    let fixture = Fixture::one(single_page(true, true, &[Succeeded; 4]));
    let both = run(
        &fixture,
        &options(&["--execute", "--dry-run"]),
        &policy(),
        Recorder::default(),
    );
    assert!(both.result.is_err());
    assert_eq!(both.connected, 0);
    let no_token =
        crate::host::ProcessEnv::from_map(BTreeMap::new(), std::path::PathBuf::from("/"));
    let outcome = run_with_env(
        &fixture,
        &options(&["--execute"]),
        &policy(),
        Recorder::default(),
        &no_token,
    );
    assert!(
        outcome
            .result
            .err()
            .unwrap_or_default()
            .contains("GITHUB_TOKEN")
    );
    assert_eq!(outcome.connected, 0);
}

fn production_update() -> kiln_ci_core::forge_projection::StatusUpdate {
    let binding = CandidateBinding {
        forge: ForgeKind::GitHub,
        repository: RepositoryKey::parse("OnixResearch/Kiln").unwrap_or_else(|_| unreachable!()),
        revision: request().revision,
        candidate_id: "run-7".to_owned(),
        kind: ProjectedRevisionKind::DefaultBranch,
        lane: Lane::DefaultBranch,
        generation: 1,
    };
    aggregate_update_in_mode(
        &binding,
        &rows(&[Succeeded; 2]),
        true,
        1,
        &"c".repeat(64),
        AggregateMode::Production,
    )
    .unwrap_or_else(|_| unreachable!())
}

#[test]
fn the_shadow_sink_refuses_the_production_context_before_any_write() {
    let recorder = Recorder::default();
    let production = production_update();
    assert_eq!(production.key.context.as_str(), "kiln/ci");
    let error = publish_update(recorder.clone(), &request(), &policy(), &production)
        .err()
        .unwrap_or_default();
    assert!(error.contains("github_outbox_shadow_isolation"), "{error}");
    assert!(recorder.statuses().is_empty());
    assert_eq!(recorder.check_runs.load(Ordering::SeqCst), 0);

    let mut writable = policy();
    writable.cache_access = ShadowCacheAccess::ReadWrite;
    let snapshot = MatrixSnapshot {
        run_id: "run-7".to_owned(),
        terminal: true,
        gate_success: true,
        rows: rows(&[Succeeded; 2]),
    };
    let shadow = plan_update(&request(), &snapshot, &policy()).unwrap_or_else(|_| unreachable!());
    assert!(publish_update(recorder.clone(), &request(), &writable, &shadow).is_err());
    assert!(recorder.statuses().is_empty());
}

#[test]
fn request_admission_rejects_malformed_inputs() {
    for (key, value) in [
        ("--revision", "ABC"),
        ("--revision", "0000000000000000000000000000000000000000"),
        ("--repo", "no-slash"),
        ("--repo", "a/b/c"),
        ("--project", "has space"),
        ("--project", ""),
    ] {
        let mut changed = options(&[]);
        changed.insert(key, vec![value.to_owned()]);
        assert!(parse_request(&borrowed(&changed)).is_err(), "{key}={value}");
    }
    let mut missing = options(&[]);
    missing.remove("--project");
    assert!(parse_request(&borrowed(&missing)).is_err());
}
