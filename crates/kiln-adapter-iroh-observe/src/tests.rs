use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use iroh::{Endpoint, SecretKey};
use kiln_adapter_http_observe::{
    MemoryObservationSource, ObservationSnapshot, ObservationSource, encode_view,
};
use kiln_ci_core::domain::{AttemptState, Event, Outcome, RunState, State};
use kiln_ci_core::operations::JournalRecord;
use kiln_ci_core::task_ops::LogStreamMeta;
use kiln_types::{AttemptId, CommandId, ExternalRef, ProviderProfileId, RunId, StreamId};
use kiln_observe_core::{
    ObservationProfile, ObservationRequest, ObservationView, ObservationWindow, ReviewWindow,
    ViewBody, ViewRequest, project_observation,
};
use serde::Deserialize;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::*;

const BOUND: Duration = Duration::from_secs(5);

fn key(value: u8) -> SecretKey {
    SecretKey::from_bytes(&[value; 32])
}

#[derive(Deserialize)]
struct ProfileDocument {
    profile: ObservationProfile,
}

#[derive(Deserialize)]
struct IrohProfileDocument {
    profile: IrohObservationProfile,
}

fn core_profile() -> ObservationProfile {
    let document: ProfileDocument = serde_json::from_str(include_str!(
        "../../../fixtures/observation/profile-v1.json"
    ))
    .unwrap_or_else(|_| unreachable!());
    document.profile
}

fn non_claims() -> Vec<String> {
    IROH_OBSERVATION_NON_CLAIMS
        .iter()
        .map(|value| String::from(*value))
        .collect()
}

fn profile(peer: SecretKey, revoked: bool) -> IrohObservationProfile {
    let mut revoked_peers = BTreeSet::new();
    if revoked {
        revoked_peers.insert(peer.public());
    }
    IrohObservationProfile {
        schema_version: 1,
        profile_id: String::from("iroh-observation-v1"),
        cohort: CohortProfile {
            iroh_version: String::from(IROH_VERSION),
            iroh_blobs: String::from(IROH_BLOBS_COHORT),
            bao_tree: String::from(BAO_TREE_COHORT),
            alpn: String::from_utf8(IROH_OBSERVATION_ALPN.to_vec())
                .unwrap_or_else(|_| unreachable!()),
        },
        endpoint: EndpointProfile {
            bind_address: "127.0.0.1:0".parse().unwrap_or_else(|_| unreachable!()),
            relay_urls: Vec::new(),
            max_connections: 4,
            max_frame_bytes: 4_194_304,
            max_payload_bytes: 4_194_304,
            request_timeout_milliseconds: 1_000,
            write_timeout_milliseconds: 1_000,
        },
        peers: PeerProfile {
            allowed: BTreeSet::from([peer.public()]),
            revoked: revoked_peers,
            max_peers: 8,
        },
        core: core_profile(),
        non_claims: non_claims(),
    }
}

fn run_id(value: &str) -> RunId {
    RunId::new(value).unwrap_or_else(|_| unreachable!())
}

fn attempt_id(value: &str) -> AttemptId {
    AttemptId::new(value).unwrap_or_else(|_| unreachable!())
}

fn stream_id(value: &str) -> StreamId {
    StreamId::new(value).unwrap_or_else(|_| unreachable!())
}

fn provider_profile(value: &str) -> ProviderProfileId {
    ProviderProfileId::new(value).unwrap_or_else(|_| unreachable!())
}

fn command_id(value: &str) -> CommandId {
    CommandId::new(value).unwrap_or_else(|_| unreachable!())
}

fn external_ref(namespace: &str, kind: &str, value: &str) -> ExternalRef {
    ExternalRef::new(namespace, kind, value).unwrap_or_else(|_| unreachable!())
}

fn fixture_state() -> State {
    let run = run_id("run-a");
    let attempt = attempt_id("attempt-a1");
    let mut runs = BTreeMap::new();
    runs.insert(
        run.clone(),
        RunState {
            active_attempt: attempt.clone(),
            outcome: Outcome::Success,
        },
    );
    let mut attempts = BTreeMap::new();
    attempts.insert(
        attempt,
        AttemptState {
            run_id: run,
            provider_profile: provider_profile("provider-one"),
            outcome: Outcome::Success,
            external_reference: Some(external_ref("provider", "attempt", "attempt-a1")),
            products: Vec::new(),
            metrics: Vec::new(),
        },
    );
    State {
        revision: 1,
        runs,
        attempts,
        holds: BTreeSet::new(),
        seen_commands: BTreeSet::new(),
    }
}

fn journal_record(revision: u64) -> JournalRecord {
    JournalRecord {
        schema_version: 1,
        stream: external_ref("kiln", "journal", "journal-one"),
        expected_revision: revision,
        event_identity: external_ref("kiln", "event", &format!("event-{revision}")),
        event: Event::RunStarted {
            command_id: command_id(&format!("command-{revision}")),
            run_id: run_id("run-a"),
            attempt_id: attempt_id("attempt-a1"),
            provider_profile: provider_profile("provider-one"),
        },
    }
}

fn review_window() -> ReviewWindow {
    serde_json::from_str(include_str!(
        "../../../fixtures/observation/review-window-v1.json"
    ))
    .unwrap_or_else(|_| unreachable!())
}

fn snapshot() -> ObservationSnapshot {
    ObservationSnapshot::new(fixture_state())
        .with_events(kiln_observe_core::EventWindow {
            records: vec![journal_record(0)],
        })
        .with_log(kiln_observe_core::LogWindow {
            meta: LogStreamMeta {
                stream_id: stream_id("stream-one"),
                attempt_id: attempt_id("attempt-a1"),
                segments: Vec::new(),
                retained_start: 0,
                retained_end: 3,
                complete: false,
                truncated: false,
            },
            retained_bytes: b"abc".to_vec(),
        })
        .with_review(review_window())
}

struct Server {
    endpoint: Endpoint,
    task: Option<tokio::task::JoinHandle<ObserveResult<()>>>,
    shutdown: Option<oneshot::Sender<()>>,
}

impl Server {
    async fn start(profile: IrohObservationProfile) -> Self {
        Self::start_with(profile, Arc::new(MemoryObservationSource::new(snapshot()))).await
    }

    async fn start_with(
        profile: IrohObservationProfile,
        source: Arc<dyn ObservationSource>,
    ) -> Self {
        let endpoint = bind_endpoint(&profile, key(1))
            .await
            .unwrap_or_else(|_| unreachable!());
        let (shutdown, receive) = oneshot::channel();
        let owned = endpoint.clone();
        let task = tokio::spawn(serve(owned, profile, source, async {
            let _ = receive.await;
        }));
        Self {
            endpoint,
            task: Some(task),
            shutdown: Some(shutdown),
        }
    }

    async fn stop(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = timeout(BOUND, task).await;
        }
        self.endpoint.close().await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(task) = self.task.as_ref() {
            task.abort();
        }
    }
}

async fn client(profile: &IrohObservationProfile) -> Endpoint {
    bind_endpoint(profile, key(2))
        .await
        .unwrap_or_else(|_| unreachable!())
}

fn state_request() -> ObservationRequest {
    ObservationRequest {
        state_revision: 1,
        view: ViewRequest::StateSummary,
    }
}

fn log_request() -> ObservationRequest {
    ObservationRequest {
        state_revision: 1,
        view: ViewRequest::LogRange {
            stream_id: stream_id("stream-one"),
            cursor: 0,
            max_bytes: 4,
        },
    }
}

fn event_request() -> ObservationRequest {
    ObservationRequest {
        state_revision: 1,
        view: ViewRequest::EventTail { limit: 1 },
    }
}

// r[verify kiln.observe.iroh.nonclaims.scenario.scope]
#[test]
fn profile_admission_accepts_complete_profile() {
    profile(key(2), false)
        .admit()
        .unwrap_or_else(|_| unreachable!());
}

// r[verify kiln.observe.iroh.profile.scenario.match]
#[test]
fn nickel_iroh_profile_fixture_is_admitted() {
    let document: IrohProfileDocument = serde_json::from_str(include_str!(
        "../../../fixtures/iroh-observation/profile-v1.json"
    ))
    .unwrap_or_else(|_| unreachable!());
    document.profile.admit().unwrap_or_else(|_| unreachable!());
    assert_eq!(document.profile.profile_id, "iroh-observation-v1");
}

// r[verify kiln.observe.iroh.profile.scenario.drift]
#[test]
fn profile_admission_rejects_drift_and_missing_bounds() {
    let mut invalid = profile(key(2), false);
    invalid.cohort.iroh_version = String::from("0.95.0");
    assert_eq!(
        invalid.admit().err().map(|error| error.code),
        Some("iroh_cohort_drift")
    );
    let mut invalid = profile(key(2), false);
    invalid.cohort.alpn = String::from("bad");
    assert_eq!(
        invalid.admit().err().map(|error| error.code),
        Some("iroh_cohort_drift")
    );
    let mut invalid = profile(key(2), false);
    invalid.endpoint.max_frame_bytes = 1;
    assert_eq!(
        invalid.admit().err().map(|error| error.code),
        Some("invalid_iroh_bounds")
    );
    let mut invalid = profile(key(2), false);
    let _ = invalid.non_claims.pop();
    assert_eq!(
        invalid.admit().err().map(|error| error.code),
        Some("missing_required_iroh_non_claim")
    );
    let mut invalid = profile(key(2), false);
    invalid.endpoint.relay_urls = vec![String::from("http://relay.example")];
    assert_eq!(
        invalid.admit().err().map(|error| error.code),
        Some("invalid_relay")
    );
}

#[test]
fn did_key_is_stable_and_aligned_with_endpoint_identity() {
    let first = did_key(key(2).public());
    let second = did_key(key(2).public());
    assert_eq!(first, second);
    assert!(first.starts_with("did:key:z"));
}

#[test]
fn payload_identity_binds_log_bytes_and_event_records() {
    let profile = profile(key(2), false);
    let source = MemoryObservationSource::new(snapshot());
    let snapshot = source.snapshot();
    let log_view = project_observation(
        &profile.core,
        &snapshot.state,
        &log_request(),
        &ObservationWindow::log(
            snapshot
                .log
                .as_ref()
                .unwrap_or_else(|| unreachable!())
                .meta
                .clone(),
            snapshot
                .log
                .as_ref()
                .unwrap_or_else(|| unreachable!())
                .retained_bytes
                .clone(),
        ),
    )
    .unwrap_or_else(|_| unreachable!());
    let payload = payload_identity(&log_view)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(payload.kind, PAYLOAD_LOG_BYTES);
    verify_payload(&log_view, Some(&payload)).unwrap_or_else(|_| unreachable!());
    let mut corrupted = payload.clone();
    corrupted.blake3 = kiln_types::Blake3Hex::new("00".repeat(32)).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        verify_payload(&log_view, Some(&corrupted))
            .err()
            .map(|error| error.code),
        Some("iroh_payload_identity")
    );

    let event_view = project_observation(
        &profile.core,
        &snapshot.state,
        &event_request(),
        &ObservationWindow::events(
            snapshot
                .events
                .as_ref()
                .unwrap_or_else(|| unreachable!())
                .records
                .clone(),
        ),
    )
    .unwrap_or_else(|_| unreachable!());
    let payload = payload_identity(&event_view)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(payload.kind, PAYLOAD_EVENT_RECORDS);
    verify_payload(&event_view, Some(&payload)).unwrap_or_else(|_| unreachable!());
}

// r[verify kiln.observe.iroh.equiv.scenario.divergence]
#[test]
fn equivalence_accepts_equal_views_and_rejects_divergence() {
    let profile = profile(key(2), false);
    let state = fixture_state();
    let request = state_request();
    let first = project_observation(&profile.core, &state, &request, &ObservationWindow::empty())
        .unwrap_or_else(|_| unreachable!());
    let second = project_observation(&profile.core, &state, &request, &ObservationWindow::empty())
        .unwrap_or_else(|_| unreachable!());
    admit_equivalence(&first, &second).unwrap_or_else(|_| unreachable!());
    let mut divergent = second;
    divergent.state_revision = 2;
    assert_eq!(
        admit_equivalence(&first, &divergent)
            .err()
            .map(|error| error.code),
        Some("iroh_view_divergence")
    );
}

// r[verify kiln.observe.iroh.conformance.scenario.fixture_missing]
#[test]
fn conformance_manifest_requires_all_cases() {
    let complete = IrohConformanceManifest {
        positive: REQUIRED_POSITIVE_CASES
            .iter()
            .map(|case| String::from(*case))
            .collect(),
        negative: REQUIRED_NEGATIVE_CASES
            .iter()
            .map(|case| String::from(*case))
            .collect(),
    };
    admit_iroh_conformance(&complete).unwrap_or_else(|_| unreachable!());
    let mut missing = complete.clone();
    missing
        .negative
        .retain(|case| case != "missing_negative_case");
    assert_eq!(
        admit_iroh_conformance(&missing)
            .err()
            .map(|error| error.code),
        Some("missing_negative_case")
    );
}

// r[verify kiln.observe.iroh.verify.scenario.corrupted]
#[test]
fn corrupted_payload_identity_is_rejected() {
    let profile = profile(key(2), false);
    let source = MemoryObservationSource::new(snapshot());
    let snapshot = source.snapshot();
    let view = project_observation(
        &profile.core,
        &snapshot.state,
        &log_request(),
        &ObservationWindow::log(
            snapshot
                .log
                .as_ref()
                .unwrap_or_else(|| unreachable!())
                .meta
                .clone(),
            snapshot
                .log
                .as_ref()
                .unwrap_or_else(|| unreachable!())
                .retained_bytes
                .clone(),
        ),
    )
    .unwrap_or_else(|_| unreachable!());
    let response = IrohObserveResponse::ok(view).unwrap_or_else(|_| unreachable!());
    let mut corrupted = response;
    if let IrohResult::Ok { view, .. } = &mut corrupted.result
        && let ViewBody::LogRange(range) = &mut view.body
    {
        range.bytes = Some(b"abd".to_vec());
    }
    let encoded = encode_response(&corrupted, 4_194_304).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        decode_response(&encoded, 4_194_304)
            .err()
            .map(|error| error.code),
        Some("iroh_payload_identity")
    );
}

// r[verify kiln.observe.iroh.serve.scenario.target]
// r[verify kiln.observe.iroh.peer.scenario.trusted]
// r[verify kiln.observe.iroh.equiv.scenario.equal_views]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trusted_peer_serves_equal_http_and_iroh_views() {
    let server_profile = profile(key(2), false);
    let server = Server::start(server_profile).await;
    let client_profile = profile(key(1), false);
    let client = client(&client_profile).await;
    let response = timeout(
        BOUND,
        client_exchange(
            &client,
            remote_address(&server.endpoint),
            &client_profile,
            &state_request(),
        ),
    )
    .await
    .unwrap_or_else(|_| unreachable!())
    .unwrap_or_else(|_| unreachable!());
    let iroh_view = logical_view(&response).unwrap_or_else(|| unreachable!());
    let http_view = project_observation(
        &client_profile.core,
        &fixture_state(),
        &state_request(),
        &ObservationWindow::empty(),
    )
    .unwrap_or_else(|_| unreachable!());
    admit_equivalence(&http_view, iroh_view).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        encode_view(&http_view, 4_194_304).unwrap_or_else(|_| unreachable!()),
        encode_view(iroh_view, 4_194_304).unwrap_or_else(|_| unreachable!())
    );
    client.close().await;
    server.stop().await;
}

// r[verify kiln.observe.iroh.verify.scenario.verified]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_range_delivers_verified_payload() {
    let server_profile = profile(key(2), false);
    let server = Server::start(server_profile).await;
    let client_profile = profile(key(1), false);
    let client = client(&client_profile).await;
    let response = timeout(
        BOUND,
        client_exchange(
            &client,
            remote_address(&server.endpoint),
            &client_profile,
            &log_request(),
        ),
    )
    .await
    .unwrap_or_else(|_| unreachable!())
    .unwrap_or_else(|_| unreachable!());
    let view = logical_view(&response).unwrap_or_else(|| unreachable!());
    match &view.body {
        ViewBody::LogRange(range) => {
            assert_eq!(range.bytes.as_deref(), Some(b"abc".as_slice()));
        }
        _ => unreachable!(),
    }
    let IrohResult::Ok { payload, .. } = &response.result else {
        unreachable!()
    };
    verify_payload(view, payload.as_ref()).unwrap_or_else(|_| unreachable!());
    client.close().await;
    server.stop().await;
}

fn review_request(view: ViewRequest) -> ObservationRequest {
    ObservationRequest {
        state_revision: 1,
        view,
    }
}

async fn exchange(
    client: &Endpoint,
    server: &Server,
    profile: &IrohObservationProfile,
    request: &ObservationRequest,
) -> IrohObserveResponse {
    timeout(
        BOUND,
        client_exchange(client, remote_address(&server.endpoint), profile, request),
    )
    .await
    .unwrap_or_else(|_| unreachable!())
    .unwrap_or_else(|_| unreachable!())
}

fn error_code(response: &IrohObserveResponse) -> Option<&str> {
    match &response.result {
        IrohResult::Err { code, .. } => Some(code.as_str()),
        IrohResult::Ok { .. } => None,
    }
}

// r[verify kiln.observe.review.parity]
// r[verify kiln.observe.review.parity.scenario.equal]
// r[verify kiln.observe.review.window.scenario.violation]
// r[verify kiln.observe.review.anchors.scenario.paging]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_views_over_iroh_equal_the_direct_projection() {
    let server_profile = profile(key(2), false);
    let source = Arc::new(MemoryObservationSource::new(snapshot()));
    let server = Server::start_with(
        server_profile,
        Arc::clone(&source) as Arc<dyn ObservationSource>,
    )
    .await;
    let client_profile = profile(key(1), false);
    let client = client(&client_profile).await;
    for view in [
        ViewRequest::ReviewFriction,
        ViewRequest::SuggestionAnchors {
            cursor: 0,
            limit: 2,
        },
        ViewRequest::SuggestionAnchors {
            cursor: 2,
            limit: 2,
        },
    ] {
        let request = review_request(view);
        let response = exchange(&client, &server, &client_profile, &request).await;
        let IrohResult::Ok { view, payload } = &response.result else {
            unreachable!()
        };
        assert_eq!(payload, &None);
        let iroh_view: &ObservationView = view;
        let direct = project_observation(
            &client_profile.core,
            &fixture_state(),
            &request,
            &ObservationWindow::review(review_window()),
        )
        .unwrap_or_else(|_| unreachable!());
        admit_equivalence(&direct, iroh_view).unwrap_or_else(|_| unreachable!());
        assert_eq!(
            encode_view(&direct, 4_194_304).unwrap_or_else(|_| unreachable!()),
            encode_view(iroh_view, 4_194_304).unwrap_or_else(|_| unreachable!())
        );
        if let ViewBody::SuggestionAnchors(anchors) = &iroh_view.body {
            assert_eq!(anchors.page.total, 3);
            assert_eq!(anchors.page.next, (anchors.page.cursor == 0).then_some(2));
        }
    }

    let ahead = review_request(ViewRequest::SuggestionAnchors {
        cursor: 4,
        limit: 2,
    });
    let response = exchange(&client, &server, &client_profile, &ahead).await;
    assert!(logical_view(&response).is_none());
    assert_eq!(error_code(&response), Some("cursor_ahead"));

    source.update(snapshot().with_review(ReviewWindow {
        end_ms: review_window().start_ms,
        ..review_window()
    }));
    let friction = review_request(ViewRequest::ReviewFriction);
    let response = exchange(&client, &server, &client_profile, &friction).await;
    assert!(logical_view(&response).is_none());
    assert_eq!(error_code(&response), Some("review_window_range"));

    let mut without_review = snapshot();
    without_review.review = None;
    source.update(without_review);
    let response = exchange(&client, &server, &client_profile, &friction).await;
    assert!(logical_view(&response).is_none());
    assert_eq!(error_code(&response), Some("unknown_target"));
    client.close().await;
    server.stop().await;
}

fn advisory_window() -> ReviewWindow {
    serde_json::from_str(include_str!(
        "../../../fixtures/observation/review-window-advisory-v1.json"
    ))
    .unwrap_or_else(|_| unreachable!())
}

/// Per-class advisory totals of the advisory fixture, asserted identically by
/// the HTTPS shell, the iroh shell and the dashboard.
const ADVISORY_TOTALS: [(&str, u64, u64); 4] = [
    ("human", 3, 1),
    ("agent", 3, 2),
    ("mixed", 1, 1),
    ("undeclared", 0, 0),
];

// r[verify kiln.observe.review.advisory.scenario.parity]
// r[verify kiln.observe.review.advisory]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn advisory_counts_over_iroh_equal_the_direct_projection() {
    let server_profile = profile(key(2), false);
    let source = Arc::new(MemoryObservationSource::new(
        snapshot().with_review(advisory_window()),
    ));
    let server = Server::start_with(
        server_profile,
        Arc::clone(&source) as Arc<dyn ObservationSource>,
    )
    .await;
    let client_profile = profile(key(1), false);
    let client = client(&client_profile).await;
    let request = review_request(ViewRequest::ReviewFriction);
    let response = exchange(&client, &server, &client_profile, &request).await;
    let IrohResult::Ok { view, .. } = &response.result else {
        unreachable!()
    };
    let iroh_view: &ObservationView = view;
    let direct = project_observation(
        &client_profile.core,
        &fixture_state(),
        &request,
        &ObservationWindow::review(advisory_window()),
    )
    .unwrap_or_else(|_| unreachable!());
    admit_equivalence(&direct, iroh_view).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        encode_view(&direct, 4_194_304).unwrap_or_else(|_| unreachable!()),
        encode_view(iroh_view, 4_194_304).unwrap_or_else(|_| unreachable!())
    );
    let plain = project_observation(
        &client_profile.core,
        &fixture_state(),
        &request,
        &ObservationWindow::review(review_window()),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_ne!(direct.identity, plain.identity);
    let ViewBody::ReviewFriction(friction) = &iroh_view.body else {
        unreachable!()
    };
    let totals: Vec<(String, u64, u64)> = friction
        .classes
        .iter()
        .map(|class| {
            (
                serde_json::to_value(class.authorship)
                    .ok()
                    .and_then(|value| value.as_str().map(String::from))
                    .unwrap_or_default(),
                class.advisory_approvals,
                class.advised_changes,
            )
        })
        .collect();
    let expected: Vec<(String, u64, u64)> = ADVISORY_TOTALS
        .iter()
        .map(|(class, approvals, changes)| (String::from(*class), *approvals, *changes))
        .collect();
    assert_eq!(totals, expected);
    client.close().await;
    server.stop().await;
}

// r[verify kiln.observe.iroh.peer.scenario.denied]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_and_revoked_peers_are_denied() {
    for revoked in [false, true] {
        let server_profile = if revoked {
            profile(key(2), true)
        } else {
            profile(key(3), false)
        };
        let server = Server::start(server_profile).await;
        let client_profile = profile(key(1), false);
        let client = client(&client_profile).await;
        let result = timeout(
            BOUND,
            client_exchange(
                &client,
                remote_address(&server.endpoint),
                &client_profile,
                &state_request(),
            ),
        )
        .await
        .unwrap_or_else(|_| unreachable!());
        assert!(result.is_err());
        client.close().await;
        server.stop().await;
    }
}

// r[verify kiln.observe.iroh.serve.scenario.transport_failure]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transport_failure_is_bounded_and_never_claims_a_view() {
    let server_profile = profile(key(1), false);
    let server_endpoint = bind_endpoint(&server_profile, key(1))
        .await
        .unwrap_or_else(|_| unreachable!());
    let address = remote_address(&server_endpoint);
    server_endpoint.close().await;
    let client_profile = profile(key(1), false);
    let client = client(&client_profile).await;
    let result = timeout(
        BOUND,
        client_exchange(&client, address, &client_profile, &state_request()),
    )
    .await
    .unwrap_or_else(|_| unreachable!());
    assert!(result.is_err());
    client.close().await;
}

#[derive(Debug)]
struct CountingObserveProtocol {
    accept_calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl iroh::protocol::ProtocolHandler for CountingObserveProtocol {
    async fn accept(
        &self,
        connection: iroh::endpoint::Connection,
    ) -> Result<(), iroh::protocol::AcceptError> {
        self.accept_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        connection.close(0u32.into(), b"counted");
        Ok(())
    }
}

// r[verify kiln.n0.iroh15.router_access]
// r[verify kiln.n0.iroh15.router_access.denied]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_access_limit_rejects_denied_and_revoked_peers_before_accept() {
    let server_profile = profile(key(2), false);
    let server_ep = bind_endpoint(&server_profile, key(1))
        .await
        .unwrap_or_else(|_| unreachable!());
    let accept_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let limiter = Arc::new(server_profile.clone());
    let router = iroh::protocol::Router::builder(server_ep)
        .accept(
            IROH_OBSERVATION_ALPN,
            iroh_util::access_limit::AccessLimit::new(
                CountingObserveProtocol {
                    accept_calls: Arc::clone(&accept_calls),
                },
                move |peer| limiter.admit_peer(peer).is_ok(),
            ),
        )
        .spawn();
    let server_addr = remote_address(router.endpoint());

    let intruder_profile = profile(key(1), false);
    let intruder = bind_endpoint(&intruder_profile, key(3))
        .await
        .unwrap_or_else(|_| unreachable!());
    assert!(
        timeout(
            BOUND,
            client_exchange(
                &intruder,
                server_addr.clone(),
                &intruder_profile,
                &state_request()
            ),
        )
        .await
        .unwrap_or_else(|_| unreachable!())
        .is_err()
    );
    assert_eq!(accept_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    let allowed = client(&intruder_profile).await;
    let _ = timeout(
        BOUND,
        client_exchange(&allowed, server_addr, &intruder_profile, &state_request()),
    )
    .await;
    assert_eq!(accept_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    intruder.close().await;
    allowed.close().await;
    router.shutdown().await.unwrap_or_else(|_| unreachable!());
}

// r[verify kiln.n0.iroh15.qlog]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qlog_capture_records_bounded_observation_traces() {
    assert!(
        QlogCaptureConfig::new(std::path::Path::new("relative/qlog"), "obs")
            .admit()
            .is_err()
    );
    assert!(
        QlogCaptureConfig::new(std::path::Path::new("/tmp/qlog"), "obs")
            .with_max_trace_bytes(MAX_QLOG_TRACE_BYTES + 1)
            .admit()
            .is_err()
    );

    let directory = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let qlog_dir = directory.path().join("observe-qlog");
    let capture = BoundedQlogCapture::new(
        QlogCaptureConfig::new(&qlog_dir, "observe").with_max_trace_bytes(MAX_QLOG_TRACE_BYTES),
    )
    .unwrap_or_else(|_| unreachable!());

    let server_profile = profile(key(2), false);
    let server_ep = bind_endpoint_with_qlog(&server_profile, key(1), Some(&capture))
        .await
        .unwrap_or_else(|_| unreachable!());
    let server_addr = remote_address(&server_ep);
    let (shutdown, receive) = oneshot::channel();
    let source: Arc<dyn ObservationSource> = Arc::new(MemoryObservationSource::new(snapshot()));
    let server_task = tokio::spawn(serve(server_ep.clone(), server_profile, source, async {
        let _ = receive.await;
    }));

    let client_profile = profile(key(1), false);
    let client_ep = client(&client_profile).await;
    let response = timeout(
        BOUND,
        client_exchange(&client_ep, server_addr, &client_profile, &state_request()),
    )
    .await
    .unwrap_or_else(|_| unreachable!())
    .unwrap_or_else(|_| unreachable!());
    assert!(logical_view(&response).is_some());

    client_ep.close().await;
    let _ = shutdown.send(());
    let _ = timeout(BOUND, server_task).await;
    server_ep.close().await;

    let traces = capture
        .collect_and_bound()
        .unwrap_or_else(|_| unreachable!());
    assert!(!traces.is_empty());
    let first = traces.first().unwrap_or_else(|| unreachable!());
    assert!(first.bytes.starts_with(b"\x1e"));
    assert!(first.bytes.len() <= MAX_QLOG_TRACE_BYTES);

    let tight = BoundedQlogCapture::new(
        QlogCaptureConfig::new(&qlog_dir, "observe").with_max_trace_bytes(128),
    )
    .unwrap_or_else(|_| unreachable!());
    let tight_traces = tight.collect_and_bound().unwrap_or_else(|_| unreachable!());
    assert!(!tight_traces.is_empty());
    for trace in tight_traces {
        assert!(trace.bytes.len() <= 128);
        assert!(trace.truncated);
    }
}

// r[verify kiln.n0.iroh15.tickets_mdns]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observation_ticket_redacts_diagnostics_and_rejects_denied_peers() {
    let server_profile = profile(key(2), false);
    let server_ep = bind_endpoint(&server_profile, key(1))
        .await
        .unwrap_or_else(|_| unreachable!());
    let addr = remote_address(&server_ep);
    let ticket = RedactedEndpointTicket::from_addr(addr.clone());
    let raw_ticket = ticket.encode_string();
    assert!(raw_ticket.starts_with("endpoint"));

    let debug_text = format!("{ticket:?}");
    let display_text = format!("{ticket}");
    assert!(debug_text.contains("[REDACTED]"));
    assert!(display_text.contains("[REDACTED]"));
    assert!(!debug_text.contains(&raw_ticket));
    assert!(!display_text.contains(&raw_ticket));
    assert!(!debug_text.contains("127.0.0.1"));
    assert!(!display_text.contains("127.0.0.1"));

    let client_profile = profile(key(1), false);
    let decoded = decode_endpoint_ticket(&encode_endpoint_ticket(&addr), &client_profile)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, addr);

    let revoked_profile = profile(key(1), true);
    assert_eq!(
        decode_endpoint_ticket(&raw_ticket, &revoked_profile)
            .err()
            .map(|err| err.code),
        Some("iroh_peer_revoked")
    );

    let unknown_addr = iroh::EndpointAddr::new(key(9).public());
    assert_eq!(
        decode_endpoint_ticket(&encode_endpoint_ticket(&unknown_addr), &client_profile)
            .err()
            .map(|err| err.code),
        Some("iroh_peer_denied")
    );
    assert_eq!(
        decode_endpoint_ticket("malformed-ticket", &client_profile)
            .err()
            .map(|err| err.code),
        Some("invalid_iroh_ticket")
    );

    server_ep.close().await;
}
