//! Conformance for GitHub ingress, SHA-to-candidate binding and the durable
//! rate-limited status outbox.
// r[verify kiln.ci.forge.outbox]
// r[verify kiln.ci.forge.outbox.scenario]

use std::io::Write;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use hmac::{Hmac, Mac};
use kiln_ci_core::forge_projection::{
    AdmittedCandidate, BindingRefusal, CommitState, ContextKind, DeliveryChannel, EnqueueOutcome,
    ForgeKind, Lane, LaneAdvance, OutboxLimits, ProjectedRevisionKind, RepositoryKey, RetryPolicy,
    RevisionSha, StatusContext, StatusOutbox, StatusUpdate,
};
use kiln_types::ContentId;
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use sha2::Sha256;

use crate::events::{DeliveryHeaders, EventPolicy, VerifiedEvent, admit_event};
use crate::outbox::{
    BindError, CheckRunConclusion, CheckRunPort, CheckRunRequest, CheckRunStatus,
    GithubOutboxSink, SqliteOutboxStore, bind_event, check_run_request, classify_failure, drain,
    update_from_status_plan,
};
use crate::secret::ResolvedSecret;
use crate::status::{
    GithubStatusClient, Publication, StatusConfig, StatusPlan, StatusPort, StatusState,
    request_identity,
};

const SECRET: &[u8] = b"outbox-webhook-secret";
const RUN: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn policy() -> EventPolicy {
    EventPolicy {
        owner: "octocat".into(),
        repository: "hello-world".into(),
        repository_id: 1296269,
        allow_fork_pull_requests: false,
        untrusted_pull_requests: Default::default(),
    }
}

fn push_body(revision: char, reference: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "repository": {"id": 1296269, "name": "Hello-World", "full_name": "octocat/Hello-World", "owner": {"login": "octocat"}},
        "ref": reference,
        "after": revision.to_string().repeat(40),
        "deleted": false
    }))
    .unwrap_or_default()
}

fn signature(body: &[u8], secret: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap_or_else(|_| unreachable!());
    mac.update(body);
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn headers(signature: String, delivery: u64) -> DeliveryHeaders {
    DeliveryHeaders {
        delivery: format!("00000000-0000-4000-8000-{delivery:012x}"),
        event: "push".into(),
        signature,
    }
}

fn verified(revision: char, reference: &str, delivery: u64) -> VerifiedEvent {
    let body = push_body(revision, reference);
    let headers = headers(format!("sha256={}", signature(&body, SECRET)), delivery);
    match admit_event(&policy(), &headers, &body, SECRET, 65_536) {
        Ok(Some(event)) => event,
        Ok(None) | Err(_) => unreachable!(),
    }
}

fn repository() -> RepositoryKey {
    RepositoryKey::parse("octocat/hello-world").unwrap_or_else(|_| unreachable!())
}

fn revision(character: char) -> RevisionSha {
    RevisionSha::parse(&character.to_string().repeat(40)).unwrap_or_else(|_| unreachable!())
}

fn admitted(character: char, kind: ProjectedRevisionKind, generation: u64) -> AdmittedCandidate {
    AdmittedCandidate {
        forge: ForgeKind::GitHub,
        repository: repository(),
        revision: revision(character),
        candidate_id: format!("candidate-{character}"),
        kind,
        generation,
    }
}

fn limits() -> OutboxLimits {
    OutboxLimits {
        max_entries: 16,
        retry: RetryPolicy {
            base_delay_ms: 1_000,
            max_delay_ms: 8_000,
            max_attempts: 3,
        },
    }
}

fn outbox() -> StatusOutbox {
    StatusOutbox::new(limits()).unwrap_or_else(|_| unreachable!())
}

fn status_update(
    binding: &kiln_ci_core::forge_projection::CandidateBinding,
    context: &str,
    sequence: u64,
    state: CommitState,
) -> StatusUpdate {
    StatusUpdate::for_binding(
        binding,
        StatusContext::parse(context).unwrap_or_else(|_| unreachable!()),
        sequence,
        state,
        "Kiln exact revision",
        RUN,
    )
    .unwrap_or_else(|_| unreachable!())
}

fn retryable(code: &str) -> PortFailure {
    PortFailure::Retryable(InfrastructureFailure {
        code: code.into(),
        message: "scripted".into(),
    })
}

/// Records every publication; scripted failures are consumed first.
#[derive(Debug, Default)]
struct ScriptedPort {
    failures: Vec<PortFailure>,
    statuses: Vec<StatusPlan>,
    check_runs: Vec<CheckRunRequest>,
}

impl ScriptedPort {
    fn next_failure(&mut self) -> PortResult<()> {
        if self.failures.is_empty() {
            Ok(())
        } else {
            Err(self.failures.remove(0))
        }
    }
}

impl StatusPort for ScriptedPort {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        self.next_failure()?;
        self.statuses.push(plan.clone());
        Ok(Publication {
            status_id: u64::try_from(self.statuses.len()).unwrap_or(u64::MAX),
            request_identity: request_identity(plan)?,
        })
    }
    fn reconcile(&mut self, _plan: &StatusPlan) -> PortResult<Option<Publication>> {
        Ok(None)
    }
}

impl CheckRunPort for ScriptedPort {
    fn publish_check_run(&mut self, request: &CheckRunRequest) -> PortResult<u64> {
        self.next_failure()?;
        self.check_runs.push(request.clone());
        Ok(u64::try_from(self.check_runs.len()).unwrap_or(u64::MAX))
    }
}

fn sink(port: ScriptedPort) -> GithubOutboxSink<ScriptedPort> {
    GithubOutboxSink::new(port, "octocat", "hello-world").unwrap_or_else(|_| unreachable!())
}

#[test]
fn github_ingress_authenticates_separately_and_binds_only_admitted_shas() {
    let body = push_body('a', "refs/heads/main");
    // GitHub ingress requires the `sha256=` prefix; Gitea-style bare hex fails.
    assert!(admit_event(&policy(), &headers(signature(&body, SECRET), 1), &body, SECRET, 65_536).is_err());
    // A signature under another secret fails before any decoding.
    let foreign = format!("sha256={}", signature(&body, b"other-secret"));
    assert!(admit_event(&policy(), &headers(foreign, 2), &body, SECRET, 65_536).is_err());

    // The hinted ref claims main, but the admitted candidate is a PR head:
    // the binding keeps the admitted kind; the hint grants no branch trust.
    let event = verified('a', "refs/heads/main", 3);
    let candidates = [admitted('a', ProjectedRevisionKind::PullRequestHead { number: 9 }, 1)];
    let binding = bind_event(&event, &candidates).unwrap_or_else(|_| unreachable!());
    assert_eq!(binding.kind, ProjectedRevisionKind::PullRequestHead { number: 9 });
    assert_eq!(binding.lane, Lane::PullRequest(9));
    assert_eq!(binding.revision, revision('a'));

    // Unadmitted revisions and Gitea-admitted candidates never bind.
    assert_eq!(
        bind_event(&verified('b', "refs/heads/main", 4), &candidates),
        Err(BindError::Refused(BindingRefusal::Unadmitted))
    );
    let mut gitea = admitted('a', ProjectedRevisionKind::DefaultBranch, 1);
    gitea.forge = ForgeKind::Gitea;
    assert_eq!(
        bind_event(&event, &[gitea]),
        Err(BindError::Refused(BindingRefusal::Unadmitted))
    );
}

#[test]
fn webhook_replay_never_republishes_an_identical_status() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let mut outbox = outbox();
    let mut sink = sink(ScriptedPort::default());
    for _replay in 0..3 {
        // Identical redelivery: same delivery id, body and canonical state.
        let binding = bind_event(&verified('a', "refs/heads/main", 7), &candidates)
            .unwrap_or_else(|_| unreachable!());
        let outcome = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Success));
        assert!(matches!(outcome, EnqueueOutcome::Accepted | EnqueueOutcome::Duplicate));
        let _report = drain(&mut outbox, &mut sink, 0, 8);
    }
    assert_eq!(sink.port().statuses.len(), 1);
    let plan = sink.port().statuses.first().cloned().unwrap_or_else(|| unreachable!());
    assert_eq!(plan.context, "kiln/ci");
    assert_eq!(plan.state, StatusState::Success);
    assert_eq!(plan.revision, "a".repeat(40));
}

#[test]
fn force_push_supersedes_the_old_head_and_only_the_new_head_converges() {
    let old = [admitted('a', ProjectedRevisionKind::PullRequestHead { number: 5 }, 1)];
    let new = [admitted('b', ProjectedRevisionKind::PullRequestHead { number: 5 }, 2)];
    let old_binding = bind_event(&verified('a', "refs/heads/feature", 1), &old)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    assert_eq!(
        outbox.enqueue(status_update(&old_binding, "kiln/ci", 1, CommitState::Pending)),
        EnqueueOutcome::Accepted
    );
    // The force-pushed head arrives before the old pending status drains.
    let new_binding = bind_event(&verified('b', "refs/heads/feature", 2), &new)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        outbox.advance_lane(
            ForgeKind::GitHub,
            &repository(),
            new_binding.lane,
            &new_binding.revision,
            new_binding.generation
        ),
        LaneAdvance::Advanced { dropped: 1 }
    );
    // The old run's late success is refused; the new head converges exactly.
    assert_eq!(
        outbox.enqueue(status_update(&old_binding, "kiln/ci", 9, CommitState::Success)),
        EnqueueOutcome::Superseded
    );
    assert_eq!(
        outbox.enqueue(status_update(&new_binding, "kiln/ci", 1, CommitState::Failure)),
        EnqueueOutcome::Accepted
    );
    let mut sink = sink(ScriptedPort::default());
    let report = drain(&mut outbox, &mut sink, 0, 8);
    assert_eq!(report.delivered, 1);
    let published: Vec<(String, StatusState)> = sink
        .port()
        .statuses
        .iter()
        .map(|plan| (plan.revision.clone(), plan.state))
        .collect();
    assert_eq!(published, vec![("b".repeat(40), StatusState::Failure)]);
}

#[test]
fn rate_limit_429_backs_off_forge_wide_and_coalesces_to_the_newest_status() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _accepted = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
    let _attribute = outbox.enqueue(status_update(
        &binding,
        "kiln/ci/checks.x86_64-linux.test",
        1,
        CommitState::Pending,
    ));
    let mut port = ScriptedPort::default();
    port.failures.push(retryable("github_status_rate_limit"));
    let mut sink = sink(port);
    // The first delivery is rate limited; the rest of the forge batch pauses.
    let first = drain(&mut outbox, &mut sink, 10_000, 8);
    assert_eq!((first.attempted, first.retrying), (1, 1));
    assert_eq!(outbox.rate_limited_until(ForgeKind::GitHub, 10_000), Some(11_000));
    // Newer canonical states coalesce while the window is open.
    assert!(matches!(
        outbox.enqueue(status_update(&binding, "kiln/ci", 2, CommitState::Pending)),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert!(matches!(
        outbox.enqueue(status_update(&binding, "kiln/ci", 3, CommitState::Success)),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert_eq!(drain(&mut outbox, &mut sink, 10_500, 8).attempted, 0);
    let after = drain(&mut outbox, &mut sink, 11_000, 8);
    assert_eq!(after.delivered, 2);
    // Exactly one aggregate commit status with the newest state, and the
    // attribute row as a check run.
    let statuses: Vec<StatusState> = sink.port().statuses.iter().map(|plan| plan.state).collect();
    assert_eq!(statuses, vec![StatusState::Success]);
    assert_eq!(sink.port().check_runs.len(), 1);
}

#[test]
fn server_errors_retry_with_bounded_backoff_then_abandon() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let update = status_update(&binding, "kiln/ci", 1, CommitState::Success);
    let _accepted = outbox.enqueue(update.clone());
    let mut port = ScriptedPort::default();
    for _ in 0..3 {
        port.failures.push(retryable("github_status_server"));
    }
    let mut sink = sink(port);
    assert_eq!(drain(&mut outbox, &mut sink, 0, 8).retrying, 1);
    assert_eq!(drain(&mut outbox, &mut sink, 999, 8).attempted, 0);
    assert_eq!(drain(&mut outbox, &mut sink, 1_000, 8).retrying, 1);
    assert_eq!(drain(&mut outbox, &mut sink, 3_000, 8).abandoned, 1);
    assert!(sink.port().statuses.is_empty());
    // Domain refusals are permanent; unknown write outcomes retry.
    assert_eq!(
        classify_failure(&crate::domain("x", "y", "z")),
        kiln_ci_core::forge_projection::DeliveryResult::Refused
    );
    assert_eq!(
        classify_failure(&PortFailure::Unknown(InfrastructureFailure {
            code: "github_status_response_unknown".into(),
            message: "ambiguous".into(),
        })),
        kiln_ci_core::forge_projection::DeliveryResult::Transient
    );
    // A foreign repository binding is refused before any HTTP effect.
    let mut foreign = GithubOutboxSink::new(ScriptedPort::default(), "octocat", "other")
        .unwrap_or_else(|_| unreachable!());
    let mut another = self::outbox();
    let _queued = another.enqueue(update);
    assert_eq!(drain(&mut another, &mut foreign, 0, 8).abandoned, 1);
    assert!(foreign.port().statuses.is_empty());
}

#[test]
fn attributes_publish_check_runs_and_the_aggregate_a_commit_status() {
    let candidates = [admitted('a', ProjectedRevisionKind::PullRequestHead { number: 2 }, 1)];
    let binding = bind_event(&verified('a', "refs/heads/topic", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let attribute = status_update(&binding, "kiln/ci/checks.lint", 1, CommitState::Error);
    assert_eq!(attribute.key.context.kind(), ContextKind::Attribute);
    assert_eq!(attribute.channel(), DeliveryChannel::CheckRun);
    let mut outbox = outbox();
    let _attr = outbox.enqueue(attribute.clone());
    let _agg = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Failure));
    let due = outbox.due(0, 8);
    let check = due
        .iter()
        .find(|request| request.channel == DeliveryChannel::CheckRun)
        .map(check_run_request)
        .and_then(Result::ok)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(check.name, "kiln/ci/checks.lint");
    assert_eq!(check.head_sha, "a".repeat(40));
    assert_eq!(check.external_id, attribute.key.identity());
    assert_eq!(check.status, CheckRunStatus::Completed);
    assert_eq!(check.conclusion, Some(CheckRunConclusion::Cancelled));
    let encoded = serde_json::to_value(&check).unwrap_or_default();
    assert!(encoded.get("conclusion").is_some());
    let aggregate = due
        .iter()
        .find(|request| request.channel == DeliveryChannel::CommitStatus)
        .unwrap_or_else(|| unreachable!());
    assert!(check_run_request(aggregate).is_err());
    let mut sink = sink(ScriptedPort::default());
    assert_eq!(drain(&mut outbox, &mut sink, 0, 8).delivered, 2);
    assert_eq!(sink.port().check_runs.len(), 1);
    assert_eq!(
        sink.port().statuses.first().map(|plan| plan.context.as_str()),
        Some("kiln/ci")
    );
    // Existing run status plans bridge into the outbox for the same SHA only.
    let plan = StatusPlan {
        owner: "octocat".into(),
        repository: "hello-world".into(),
        context: "kiln/ci".into(),
        revision: "a".repeat(40),
        run_identity: ContentId::from_blake3_hex(RUN.to_owned()).unwrap_or_else(|_| unreachable!()),
        state: StatusState::Pending,
    };
    assert!(update_from_status_plan(&binding, &plan, 4).is_ok());
    let wrong = StatusPlan {
        revision: "b".repeat(40),
        ..plan
    };
    assert!(update_from_status_plan(&binding, &wrong, 4).is_err());
}

#[test]
fn durable_outbox_store_survives_reopen_and_rejects_foreign_state() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let path = root.path().join("outbox").join("github-outbox.sqlite");
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _queued = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
    {
        let mut store = SqliteOutboxStore::open(&path, 1 << 20).unwrap_or_else(|_| unreachable!());
        assert!(store.load(limits()).map(|loaded| loaded.is_empty()).unwrap_or(false));
        assert!(store.save(&outbox).is_ok());
    }
    let reopened = SqliteOutboxStore::open(&path, 1 << 20).unwrap_or_else(|_| unreachable!());
    assert_eq!(reopened.load(limits()).ok(), Some(outbox.clone()));
    // Bounds and paths are admitted before any storage effect.
    assert!(SqliteOutboxStore::open(std::path::Path::new("relative.sqlite"), 1 << 20).is_err());
    assert!(SqliteOutboxStore::open(&path, 0).is_err());
    let tiny = SqliteOutboxStore::open(&path, 8).unwrap_or_else(|_| unreachable!());
    assert!(tiny.load(limits()).is_err());
    // A foreign unversioned database is never adopted.
    let foreign = root.path().join("foreign.sqlite");
    let connection = rusqlite::Connection::open(&foreign).unwrap_or_else(|_| unreachable!());
    assert!(connection.execute_batch("CREATE TABLE other (x INTEGER);").is_ok());
    drop(connection);
    assert!(SqliteOutboxStore::open(&foreign, 1 << 20).is_err());
}

/// Real client against a loopback forge: 429 first, then a created status.
#[test]
fn real_status_client_429_is_retried_after_backoff_and_converges() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&requests);
    let description = format!("Kiln run {RUN} state success");
    let served_description = description.clone();
    let server = std::thread::spawn(move || {
        for index in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let request = crate::tests::read_http_request(&mut stream);
            if let Ok(mut guard) = seen.lock() {
                guard.push(request);
            }
            let response = if index == 0 {
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else {
                let body = serde_json::json!({
                    "id": 42,
                    "state": "success",
                    "context": "kiln/ci",
                    "description": served_description,
                    "url": format!("https://api.github.com/repos/octocat/hello-world/statuses/{}", "a".repeat(40)),
                })
                .to_string();
                format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            let _written = stream.write_all(response.as_bytes());
        }
    });
    let client = GithubStatusClient::new_fixture(
        StatusConfig {
            owner: "octocat".into(),
            repository: "hello-world".into(),
            context: "kiln/ci".into(),
            shadow_isolation: None,
            maximum_response_bytes: 65_536,
            maximum_pages: 2,
            timeout_ms: 5_000,
        },
        ResolvedSecret::from_bytes(b"fixture-token".to_vec()).unwrap_or_else(|_| unreachable!()),
        &format!("http://{address}"),
    )
    .unwrap_or_else(|_| unreachable!());
    let mut sink = GithubOutboxSink::new(client, "octocat", "hello-world")
        .unwrap_or_else(|_| unreachable!());
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _queued = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
    assert_eq!(drain(&mut outbox, &mut sink, 0, 8).retrying, 1);
    assert!(outbox.rate_limited_until(ForgeKind::GitHub, 0).is_some());
    let mut success = status_update(&binding, "kiln/ci", 2, CommitState::Success);
    success.description = description.clone();
    assert!(matches!(outbox.enqueue(success), EnqueueOutcome::Coalesced { .. }));
    assert_eq!(drain(&mut outbox, &mut sink, 1_000, 8).delivered, 1);
    assert!(server.join().is_ok());
    let requests = requests.lock().map(|guard| guard.clone()).unwrap_or_default();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.starts_with(
        &format!("POST /repos/octocat/hello-world/statuses/{} ", "a".repeat(40))
    )));
    assert!(requests.last().is_some_and(|request| request.contains("\"state\":\"success\"")));
}

fn shadow_policy() -> kiln_ci_core::parity_cutover::ShadowIsolationPolicy {
    kiln_ci_core::parity_cutover::ShadowIsolationPolicy::reviewed_default()
}

fn shadow_sink(port: ScriptedPort) -> GithubOutboxSink<ScriptedPort> {
    GithubOutboxSink::new_shadow(port, "octocat", "hello-world", &shadow_policy())
        .unwrap_or_else(|_| unreachable!())
}

#[test]
fn shadow_sink_publishes_only_the_isolated_commit_status() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    assert_eq!(
        outbox.enqueue(status_update(&binding, "kiln/ci-shadow", 1, CommitState::Success)),
        EnqueueOutcome::Accepted
    );
    let mut sink = shadow_sink(ScriptedPort::default());
    let report = drain(&mut outbox, &mut sink, 0, 8);
    assert_eq!((report.attempted, report.delivered), (1, 1));
    assert!(sink.port().check_runs.is_empty());
    let plan = sink.port().statuses.first().cloned().unwrap_or_else(|| unreachable!());
    assert_eq!(plan.context, "kiln/ci-shadow");
    assert_eq!(plan.state, StatusState::Success);
    assert_eq!(plan.revision, "a".repeat(40));
}

#[test]
fn shadow_sink_refuses_production_and_attribute_contexts() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _production = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Success));
    let _attribute = outbox.enqueue(status_update(
        &binding,
        "kiln/ci/checks.x86_64-linux.test",
        1,
        CommitState::Success,
    ));
    let mut sink = shadow_sink(ScriptedPort::default());
    let report = drain(&mut outbox, &mut sink, 0, 8);
    // Permanent refusals: nothing reaches the port and nothing is retried.
    assert_eq!(report.attempted, 2);
    assert_eq!(report.delivered, 0);
    assert_eq!(report.retrying, 0);
    assert!(sink.port().statuses.is_empty());
    assert!(sink.port().check_runs.is_empty());
}

#[test]
fn production_sink_refuses_the_shadow_context_without_isolation_proof() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _queued = outbox.enqueue(status_update(&binding, "kiln/ci-shadow", 1, CommitState::Success));
    let mut sink = sink(ScriptedPort::default());
    let report = drain(&mut outbox, &mut sink, 0, 8);
    assert_eq!((report.attempted, report.delivered, report.abandoned), (1, 0, 1));
    assert!(sink.port().statuses.is_empty());
}

#[test]
fn shadow_sink_construction_fails_closed_on_unisolated_policies() {
    let mut collides = shadow_policy();
    collides.shadow_context = "kiln/ci".into();
    let mut empty = shadow_policy();
    empty.shadow_context = String::new();
    let mut writable = shadow_policy();
    writable.cache_access = kiln_ci_core::parity_cutover::ShadowCacheAccess::ReadWrite;
    let mut effects = shadow_policy();
    effects.production_effects = kiln_ci_core::parity_cutover::ShadowEffectsPolicy::Enabled;
    for policy in [collides, empty, writable, effects] {
        assert!(
            GithubOutboxSink::new_shadow(ScriptedPort::default(), "octocat", "hello-world", &policy)
                .is_err()
        );
    }
    assert!(
        GithubOutboxSink::new_shadow(ScriptedPort::default(), "octocat", "", &shadow_policy())
            .is_err()
    );
}
