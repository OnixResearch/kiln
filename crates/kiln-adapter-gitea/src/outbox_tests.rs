//! Explicit Gitea conformance for webhook HMAC ingress, SHA-to-candidate
//! binding, replay, force-push supersession, 429 backoff and the durable
//! status outbox. Gitea is excluded from default members: run with
//! `cargo test -p kiln-adapter-gitea`.
// r[verify kiln.ci.forge.outbox]
// r[verify kiln.ci.forge.outbox.scenario]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hmac::{Hmac, Mac};
use kiln_ci_core::forge_projection::{
    AdmittedCandidate, BindingRefusal, CommitState, DeliveryChannel, EnqueueOutcome, ForgeKind,
    LaneAdvance, OutboxLimits, ProjectedRevisionKind, RepositoryKey, RetryPolicy, RevisionSha,
    StatusContext, StatusOutbox, StatusUpdate,
};
use kiln_types::ContentId;
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use sha2::Sha256;

use crate::events::{DeliveryHeaders, EventPolicy, VerifiedEvent, admit_event};
use crate::outbox::{
    BindError, GiteaOutboxSink, SqliteOutboxStore, bind_event, classify_failure, drain,
    update_from_status_plan,
};
use crate::secret::ResolvedSecret;
use crate::status::{
    GiteaStatusClient, Publication, StatusConfig, StatusPlan, StatusPort, StatusState,
    request_identity,
};

const SECRET: &[u8] = b"gitea-outbox-secret";
const RUN: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const API_BASE: &str = "https://git.example.com/api/v1";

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
    // Gitea sends `X-Gitea-Signature` as bare lowercase hex.
    let headers = headers(signature(&body, SECRET), delivery);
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
        forge: ForgeKind::Gitea,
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

#[derive(Debug, Default)]
struct ScriptedPort {
    failures: Vec<PortFailure>,
    statuses: Vec<StatusPlan>,
}

impl StatusPort for ScriptedPort {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        if !self.failures.is_empty() {
            return Err(self.failures.remove(0));
        }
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

fn sink(port: ScriptedPort) -> GiteaOutboxSink<ScriptedPort> {
    GiteaOutboxSink::new(port, API_BASE, "octocat", "hello-world")
        .unwrap_or_else(|_| unreachable!())
}

#[test]
fn gitea_webhook_hmac_is_authenticated_on_its_own_terms() {
    let body = push_body('a', "refs/heads/main");
    // Bare hex (Gitea's native form) and the `sha256=` form both verify.
    assert!(matches!(
        admit_event(&policy(), &headers(signature(&body, SECRET), 1), &body, SECRET, 65_536),
        Ok(Some(_))
    ));
    assert!(matches!(
        admit_event(
            &policy(),
            &headers(format!("sha256={}", signature(&body, SECRET)), 2),
            &body,
            SECRET,
            65_536
        ),
        Ok(Some(_))
    ));
    // Foreign secrets, SHA-1 signatures and tampered bodies are refused.
    assert!(admit_event(&policy(), &headers(signature(&body, b"other"), 3), &body, SECRET, 65_536).is_err());
    assert!(admit_event(
        &policy(),
        &headers(format!("sha1={}", signature(&body, SECRET)), 4),
        &body,
        SECRET,
        65_536
    )
    .is_err());
    let tampered = push_body('b', "refs/heads/main");
    assert!(admit_event(&policy(), &headers(signature(&body, SECRET), 5), &tampered, SECRET, 65_536).is_err());
}

#[test]
fn gitea_hints_bind_only_admitted_candidates_without_branch_trust() {
    let event = verified('a', "refs/heads/main", 1);
    let candidates = [admitted('a', ProjectedRevisionKind::PullRequestHead { number: 4 }, 1)];
    let binding = bind_event(&event, &candidates).unwrap_or_else(|_| unreachable!());
    assert_eq!(binding.forge, ForgeKind::Gitea);
    assert_eq!(binding.kind, ProjectedRevisionKind::PullRequestHead { number: 4 });
    assert_eq!(
        bind_event(&verified('c', "refs/heads/main", 2), &candidates),
        Err(BindError::Refused(BindingRefusal::Unadmitted))
    );
    let mut github = admitted('a', ProjectedRevisionKind::DefaultBranch, 1);
    github.forge = ForgeKind::GitHub;
    assert_eq!(
        bind_event(&event, &[github]),
        Err(BindError::Refused(BindingRefusal::Unadmitted))
    );
    // Gitea has no check runs: attribute rows are commit statuses too.
    let attribute = status_update(&binding, "kiln/ci/checks.test", 1, CommitState::Pending);
    assert_eq!(attribute.channel(), DeliveryChannel::CommitStatus);
}

#[test]
fn gitea_replay_force_push_and_429_converge_to_exact_status() {
    let old = [admitted('a', ProjectedRevisionKind::PullRequestHead { number: 4 }, 1)];
    let new = [admitted('b', ProjectedRevisionKind::PullRequestHead { number: 4 }, 2)];
    let mut outbox = outbox();
    let mut port = ScriptedPort::default();
    port.failures.push(retryable("gitea_status_rate_limit"));
    let mut sink = sink(port);

    // Replayed deliveries of the old head enqueue once.
    for _replay in 0..2 {
        let binding = bind_event(&verified('a', "refs/heads/topic", 9), &old)
            .unwrap_or_else(|_| unreachable!());
        let outcome = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
        assert!(matches!(outcome, EnqueueOutcome::Accepted | EnqueueOutcome::Duplicate));
    }
    // 429 on the first attempt opens a forge-wide window.
    let first = drain(&mut outbox, &mut sink, 5_000, 8);
    assert_eq!((first.attempted, first.retrying), (1, 1));
    assert_eq!(outbox.rate_limited_until(ForgeKind::Gitea, 5_000), Some(6_000));

    // Force push while rate limited: the old pending entry is dropped.
    let new_binding = bind_event(&verified('b', "refs/heads/topic", 10), &new)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        outbox.advance_lane(
            ForgeKind::Gitea,
            &repository(),
            new_binding.lane,
            &new_binding.revision,
            new_binding.generation
        ),
        LaneAdvance::Advanced { dropped: 1 }
    );
    let old_binding = bind_event(&verified('a', "refs/heads/topic", 9), &old)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        outbox.enqueue(status_update(&old_binding, "kiln/ci", 7, CommitState::Success)),
        EnqueueOutcome::Superseded
    );
    let _pending = outbox.enqueue(status_update(&new_binding, "kiln/ci", 1, CommitState::Pending));
    assert!(matches!(
        outbox.enqueue(status_update(&new_binding, "kiln/ci", 2, CommitState::Success)),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert_eq!(drain(&mut outbox, &mut sink, 5_500, 8).attempted, 0);
    assert_eq!(drain(&mut outbox, &mut sink, 6_000, 8).delivered, 1);
    let published: Vec<(String, String, StatusState)> = sink
        .port()
        .statuses
        .iter()
        .map(|plan| (plan.revision.clone(), plan.api_base.clone(), plan.state))
        .collect();
    assert_eq!(
        published,
        vec![("b".repeat(40), API_BASE.to_owned(), StatusState::Success)]
    );
}

#[test]
fn gitea_server_errors_are_bounded_and_refusals_are_permanent() {
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let update = status_update(&binding, "kiln/ci", 1, CommitState::Failure);
    let _queued = outbox.enqueue(update.clone());
    let mut port = ScriptedPort::default();
    for _ in 0..3 {
        port.failures.push(retryable("gitea_status_server"));
    }
    let mut sink = sink(port);
    assert_eq!(drain(&mut outbox, &mut sink, 0, 8).retrying, 1);
    assert_eq!(drain(&mut outbox, &mut sink, 1_000, 8).retrying, 1);
    assert_eq!(drain(&mut outbox, &mut sink, 3_000, 8).abandoned, 1);
    assert!(sink.port().statuses.is_empty());
    assert_eq!(
        classify_failure(&crate::domain("gitea_status_denied", "status", "denied")),
        kiln_ci_core::forge_projection::DeliveryResult::Refused
    );
    let mut foreign = GiteaOutboxSink::new(ScriptedPort::default(), API_BASE, "octocat", "other")
        .unwrap_or_else(|_| unreachable!());
    let mut another = self::outbox();
    let _queued = another.enqueue(update);
    assert_eq!(drain(&mut another, &mut foreign, 0, 8).abandoned, 1);
    // Existing run status plans bridge for the bound SHA only.
    let plan = StatusPlan {
        api_base: API_BASE.into(),
        owner: "octocat".into(),
        repository: "hello-world".into(),
        context: "kiln/ci".into(),
        revision: "a".repeat(40),
        run_identity: ContentId::from_blake3_hex(RUN.to_owned()).unwrap_or_else(|_| unreachable!()),
        state: StatusState::Success,
    };
    assert!(update_from_status_plan(&binding, &plan, 2).is_ok());
    let wrong = StatusPlan {
        revision: "e".repeat(40),
        ..plan
    };
    assert!(update_from_status_plan(&binding, &wrong, 2).is_err());
}

#[test]
fn gitea_durable_outbox_store_survives_reopen() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let path = root.path().join("gitea-outbox.sqlite");
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _queued = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
    {
        let mut store = SqliteOutboxStore::open(&path, 1 << 20).unwrap_or_else(|_| unreachable!());
        assert!(store.save(&outbox).is_ok());
    }
    let reopened = SqliteOutboxStore::open(&path, 1 << 20).unwrap_or_else(|_| unreachable!());
    assert_eq!(reopened.load(limits()).ok(), Some(outbox));
    assert!(SqliteOutboxStore::open(std::path::Path::new("gitea.sqlite"), 1 << 20).is_err());
    assert!(SqliteOutboxStore::open(&path, usize::MAX).is_err());
}

fn read_request(stream: &mut TcpStream) -> String {
    let _timeout = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if body.len() >= length {
                return text;
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return text,
            Ok(read) => bytes.extend_from_slice(chunk.get(..read).unwrap_or_default()),
        }
    }
}

/// Real Gitea client against a loopback forge: 429 first, then created.
#[test]
fn real_gitea_client_429_is_retried_after_backoff_and_converges() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&requests);
    let description = format!("Kiln run {RUN} state success");
    let server = std::thread::spawn(move || {
        for index in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let request = read_request(&mut stream);
            if let Ok(mut guard) = seen.lock() {
                guard.push(request);
            }
            let response = if index == 0 {
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
            } else {
                let body = serde_json::json!({
                    "id": 77,
                    "status": "success",
                    "context": "kiln/ci",
                    "description": description,
                    "url": format!("{API_BASE}/repos/octocat/hello-world/statuses/{}", "a".repeat(40)),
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
    let client = GiteaStatusClient::new_fixture(
        StatusConfig {
            api_base: API_BASE.into(),
            owner: "octocat".into(),
            repository: "hello-world".into(),
            context: "kiln/ci".into(),
            maximum_response_bytes: 65_536,
            maximum_pages: 2,
            timeout_ms: 5_000,
        },
        ResolvedSecret::from_bytes(b"fixture-token".to_vec()).unwrap_or_else(|_| unreachable!()),
        &format!("http://{address}"),
    )
    .unwrap_or_else(|_| unreachable!());
    let mut sink = GiteaOutboxSink::new(client, API_BASE, "octocat", "hello-world")
        .unwrap_or_else(|_| unreachable!());
    let candidates = [admitted('a', ProjectedRevisionKind::DefaultBranch, 1)];
    let binding = bind_event(&verified('a', "refs/heads/main", 1), &candidates)
        .unwrap_or_else(|_| unreachable!());
    let mut outbox = outbox();
    let _queued = outbox.enqueue(status_update(&binding, "kiln/ci", 1, CommitState::Pending));
    assert_eq!(drain(&mut outbox, &mut sink, 0, 8).retrying, 1);
    assert!(matches!(
        outbox.enqueue(status_update(&binding, "kiln/ci", 2, CommitState::Success)),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert_eq!(drain(&mut outbox, &mut sink, 500, 8).attempted, 0);
    assert_eq!(drain(&mut outbox, &mut sink, 1_000, 8).delivered, 1);
    assert!(server.join().is_ok());
    let requests = requests.lock().map(|guard| guard.clone()).unwrap_or_default();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.starts_with(
        &format!("POST /repos/octocat/hello-world/statuses/{} ", "a".repeat(40))
    )));
    assert!(requests.last().is_some_and(|request| request.contains("\"state\":\"success\"")));
    assert!(requests.iter().all(|request| request.contains("Authorization: token fixture-token")));
}
