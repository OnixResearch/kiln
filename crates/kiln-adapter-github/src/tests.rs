mod export;
mod shadow_profile;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hmac::{Hmac, Mac};
use kiln_ci_core::domain::Outcome;
use kiln_impl_core::{AcceptanceObligation, Enrollment, TerminalPolicy, WorkBudget};
use kiln_ci_core::provider::CapabilityProfile;
use kiln_types::{ContentId, EffectId, ExternalRef};
use kiln_ci_core::workflow::*;
use kiln_implementer::{DeliveryQueue, Implementer};
use kiln_provider_api::{PortResult, WorkflowPort};
use sha2::Sha256;
use tempfile::TempDir;

use crate::events::{DeliveryHeaders, EventPolicy, VerifiedEvent, admit_event};
use crate::implementation::ImplementationIssuePolicy;
use crate::profile::*;
use crate::secret::{ResolvedSecret, SecretReference};
use crate::server::open_store;
use crate::service::{GithubService, RunPhase, plan_event};
use crate::status::*;

const SECRET: &[u8] = b"webhook-secret";

pub(crate) fn read_http_request(stream: &mut TcpStream) -> String {
    const MAX_HEADER_BYTES: usize = 65_536;
    const MAX_BODY_BYTES: usize = 1_048_576;
    const READ_TIMEOUT: Duration = Duration::from_secs(5);

    let deadline = Instant::now() + READ_TIMEOUT;
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];

    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            unreachable!("mock HTTP request headers exceeded bound");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            unreachable!("mock HTTP request header read timed out");
        }
        stream
            .set_read_timeout(Some(remaining))
            .unwrap_or_else(|_| unreachable!());
        let max_read = chunk.len().min(MAX_HEADER_BYTES.saturating_sub(buf.len()));
        let slice = chunk.get_mut(..max_read).unwrap_or_else(|| unreachable!());
        let read = match stream.read(slice) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => unreachable!("mock HTTP request header read failed: {err}"),
        };
        if read == 0 {
            unreachable!("mock HTTP request closed before header terminator");
        }
        buf.extend_from_slice(chunk.get(..read).unwrap_or_else(|| unreachable!()));
    };

    let headers_str = std::str::from_utf8(buf.get(..header_end).unwrap_or_else(|| unreachable!()))
        .unwrap_or_else(|_| unreachable!("mock HTTP request headers are not UTF-8"));

    let mut content_length: Option<usize> = None;
    for line in headers_str.split("\r\n").skip(1) {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            unreachable!("mock HTTP request does not support Transfer-Encoding: {value}");
        }
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .trim()
                .parse::<usize>()
                .unwrap_or_else(|_| unreachable!("invalid Content-Length: {value}"));
            if parsed > MAX_BODY_BYTES {
                unreachable!("mock HTTP request body exceeded bound: {parsed}");
            }
            if let Some(prev) = content_length
                && prev != parsed
            {
                unreachable!("conflicting Content-Length headers: {prev} vs {parsed}");
            }
            content_length = Some(parsed);
        }
    }

    let body_len = content_length.unwrap_or(0);
    let total_len = header_end
        .checked_add(body_len)
        .unwrap_or_else(|| unreachable!());

    while buf.len() < total_len {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            unreachable!("mock HTTP request body read timed out");
        }
        stream
            .set_read_timeout(Some(remaining))
            .unwrap_or_else(|_| unreachable!());
        let want = chunk.len().min(total_len.saturating_sub(buf.len()));
        let slice = chunk.get_mut(..want).unwrap_or_else(|| unreachable!());
        let read = match stream.read(slice) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => unreachable!("mock HTTP request body read failed: {err}"),
        };
        if read == 0 {
            unreachable!("mock HTTP request closed before Content-Length body arrived");
        }
        buf.extend_from_slice(chunk.get(..read).unwrap_or_else(|| unreachable!()));
    }

    String::from_utf8_lossy(buf.get(..total_len).unwrap_or_default()).into_owned()
}

fn hash(character: char) -> ContentId {
    ContentId::from_blake3_hex(character.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
}

fn config(root: &TempDir) -> GithubConfig {
    let secret = SecretReference {
        program_path: "/bin/sh".into(),
        program_blake3: "a".repeat(64),
        project_root: root.path().to_path_buf(),
        profile: "tests".to_string(),
        provider: None,
        secret_key: "WEBHOOK_SECRET".to_string(),
    };
    GithubConfig {
        schema: GITHUB_PROFILE_SCHEMA.to_string(),
        event_policy: EventPolicy {
            owner: "octocat".into(),
            repository: "hello-world".into(),
            repository_id: 1296269,
            allow_fork_pull_requests: false,
            untrusted_pull_requests: Default::default(),
        },
        listen_address: "127.0.0.1:19091".parse().unwrap_or_else(|_| unreachable!()),
        webhook_path: "/github/webhook".into(),
        replay_database_path: root.path().join("github.sqlite"),
        implementation_queue: None,
        runbook_routing_queue: None,
        maximum_run_records: 4,
        maximum_delivery_records: 8,
        maximum_record_bytes: 65536,
        maximum_body_bytes: 65536,
        maximum_header_bytes: 8192,
        read_timeout_ms: 500,
        write_timeout_ms: 500,
        maximum_connections: 2,
        worker_poll_interval_ms: 10,
        maximum_workflow_polls: 2,
        maximum_active_runs: 1,
        webhook_secret: secret.clone(),
        status_secret: secret,
        status: StatusConfig {
            owner: "octocat".into(),
            repository: "hello-world".into(),
            context: "kiln/ci".into(),
            shadow_isolation: None,
            maximum_response_bytes: 65536,
            maximum_pages: 2,
            timeout_ms: 500,
        },
        workflow: WorkflowConfig {
            socket_path: root.path().join("lattice.sock"),
            allowed_user_ids: vec![1000],
            transport_limits: lattice_workflow_transport::TransportLimits {
                maximum_frame_bytes: 65536,
                maximum_log_bytes: 4096,
                maximum_connections: 64,
                read_deadline_milliseconds: 500,
                write_deadline_milliseconds: 500,
            },
            adapter_limits: AdapterLimits {
                maximum_request_bytes: 65536,
                maximum_response_bytes: 65536,
            },
            policy_id: "github-ci-v1".into(),
            provider_profile_id: "lattice-v1".into(),
            platform: "linux-x86_64".into(),
            nodes: vec![ConfigNode {
                id: "test".into(),
                kind: "test".into(),
                effect_class: ConfigEffectClass::Test,
                adapter_kind: "local".into(),
                operation_identity: hash('b').as_str().into(),
            }],
            edges: Vec::new(),
            controls: WorkflowControls {
                cancel: true,
                pause: false,
                resume: false,
            },
            bounds: WorkflowBounds {
                max_nodes: 4,
                max_edges: 4,
                max_log_references: 4,
                max_log_read_bytes: 1024,
                max_total_log_bytes: 4096,
            },
        },
        non_claims: REQUIRED_NON_CLAIMS.map(str::to_string).to_vec(),
    }
}

fn body(revision: char) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"repository":{"id":1296269,"name":"Hello-World","full_name":"octocat/Hello-World","owner":{"login":"octocat"}},"ref":"refs/heads/main","after":revision.to_string().repeat(40),"deleted":false})).unwrap_or_else(|_| unreachable!())
}

fn headers(bytes: &[u8], delivery: u64) -> DeliveryHeaders {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET).unwrap_or_else(|_| unreachable!());
    mac.update(bytes);
    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    DeliveryHeaders {
        delivery: format!("00000000-0000-4000-8000-{delivery:012x}"),
        event: "push".into(),
        signature: format!("sha256={signature}"),
    }
}

fn event(admitted: &AdmittedGithubConfig, revision: char, delivery: u64) -> VerifiedEvent {
    let bytes = body(revision);
    match admit_event(
        &admitted.config.event_policy,
        &headers(&bytes, delivery),
        &bytes,
        SECRET,
        admitted.config.maximum_body_bytes,
    )
    .unwrap_or_else(|_| unreachable!())
    {
        Some(event) => event,
        _ => unreachable!(),
    }
}

#[derive(Debug, Default)]
struct Remote {
    dispatches: usize,
    recoveries: usize,
    plan: Option<WorkflowEffectPlan>,
}

#[derive(Debug)]
struct Workflow {
    profile: CapabilityProfile,
    remote: Arc<Mutex<Remote>>,
    ambiguous: bool,
    stale: bool,
    unavailable: bool,
}

fn observation(plan: &WorkflowEffectPlan, completed: bool, sequence: u64) -> WorkflowObservation {
    let reference = |kind: &str| {
        ExternalRef::new("lattice", kind, "fixture").unwrap_or_else(|_| unreachable!())
    };
    WorkflowObservation {
        effect_id: plan.effect_id.clone(),
        attempt_id: plan.attempt_id.clone(),
        candidate_id: plan.candidate_id.clone(),
        pipeline_revision_id: plan.pipeline_revision_id.clone(),
        workflow_policy_id: plan.workflow_policy_id.clone(),
        provider_profile: plan.provider_profile.clone(),
        idempotency_key: plan.idempotency_key.clone(),
        workflow: reference("workflow"),
        execution: reference("execution"),
        sequence,
        state: if completed {
            WorkflowState::Completed
        } else {
            WorkflowState::Accepted
        },
        terminal: completed,
        successful: completed,
        outcome: if completed {
            Outcome::Success
        } else {
            Outcome::Pending
        },
        nodes: plan
            .nodes
            .iter()
            .map(|node| WorkflowNodeObservation {
                node_id: node.id.clone(),
                state: if completed {
                    WorkflowNodeState::Completed
                } else {
                    WorkflowNodeState::Pending
                },
                terminal: completed,
                successful: completed,
                adapter: reference("adapter"),
                receipt: completed.then(|| reference("receipt")),
            })
            .collect(),
        logs: Vec::new(),
        receipt: completed.then(|| reference("receipt")),
    }
}

impl WorkflowPort for Workflow {
    fn profile(&self) -> &CapabilityProfile {
        &self.profile
    }
    fn dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        let mut remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
        remote.dispatches += 1;
        remote.plan = Some(plan.clone());
        if self.ambiguous {
            return Err(crate::infrastructure(
                "fixture_recovery_unavailable",
                "Immediate recovery failed after an accepted dispatch",
            ));
        }
        Ok(observation(plan, false, if self.stale { 10 } else { 0 }))
    }
    fn recover_dispatch(&mut self, plan: &WorkflowEffectPlan) -> PortResult<WorkflowObservation> {
        let mut remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
        remote.recoveries += 1;
        if self.unavailable || remote.plan.is_none() {
            return Err(crate::infrastructure(
                "fixture_recovery_unavailable",
                "Recovery is unavailable",
            ));
        }
        Ok(observation(plan, false, 0))
    }
    fn observe(&mut self, _: &EffectId) -> PortResult<WorkflowObservation> {
        let remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
        let plan = remote.plan.as_ref().unwrap_or_else(|| unreachable!());
        Ok(observation(plan, true, if self.stale { 9 } else { 1 }))
    }
    fn reconcile(&mut self, effect: &EffectId) -> PortResult<WorkflowObservation> {
        self.observe(effect)
    }
    fn control(&mut self, _: &WorkflowControlRequest) -> PortResult<WorkflowObservation> {
        Err(crate::domain(
            "fixture_control",
            "test",
            "Not selected by this fixture",
        ))
    }
    fn read_log(&mut self, _: &WorkflowLogReadRequest) -> PortResult<WorkflowLogChunk> {
        Err(crate::domain(
            "fixture_log",
            "test",
            "Not selected by this fixture",
        ))
    }
}

#[derive(Debug, Default)]
struct Publisher {
    plans: Vec<StatusPlan>,
    lose_response: bool,
    posts: usize,
    reads: usize,
}
impl StatusPort for Publisher {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        self.posts += 1;
        self.plans.push(plan.clone());
        if self.lose_response {
            return Err(kiln_provider_api::PortFailure::Unknown(
                kiln_provider_api::InfrastructureFailure {
                    code: "fixture_lost_response".into(),
                    message: "Status response was lost".into(),
                },
            ));
        }
        Ok(Publication {
            status_id: self.posts as u64,
            request_identity: request_identity(plan)?,
        })
    }
    fn reconcile(&mut self, plan: &StatusPlan) -> PortResult<Option<Publication>> {
        self.reads += 1;
        Ok(self
            .plans
            .iter()
            .position(|written| written == plan)
            .map(|index| Publication {
                status_id: (index + 1) as u64,
                request_identity: request_identity(plan).unwrap_or_else(|_| unreachable!()),
            }))
    }
}

fn service(
    admitted: &AdmittedGithubConfig,
    remote: Arc<Mutex<Remote>>,
    ambiguous: bool,
    stale: bool,
    unavailable: bool,
) -> GithubService<Workflow, Publisher> {
    let workflow = Workflow {
        profile: admitted.lattice.provider.clone(),
        remote,
        ambiguous,
        stale,
        unavailable,
    };
    GithubService::new(
        workflow,
        Publisher::default(),
        open_store(admitted).unwrap_or_else(|_| unreachable!()),
        admitted.config.clone(),
    )
}

#[test]
// r[verify kiln.github.replay]
fn durable_delivery_and_candidate_dedup_reject_conflict_and_stale_cas() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let first = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &first).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    let mut store = open_store(&admitted).unwrap_or_else(|_| unreachable!());
    assert!(
        store
            .reserve(&first, record.clone())
            .unwrap_or_else(|_| unreachable!())
            .inserted
    );
    assert!(
        !store
            .reserve(&first, record)
            .unwrap_or_else(|_| unreachable!())
            .inserted
    );
    let duplicate = event(&admitted, 'a', 2);
    assert!(
        !store
            .reserve(
                &duplicate,
                plan_event(&admitted, &duplicate).unwrap_or_else(|_| unreachable!())
            )
            .unwrap_or_else(|_| unreachable!())
            .inserted
    );
    let conflict = event(&admitted, 'b', 1);
    assert!(
        store
            .reserve(
                &conflict,
                plan_event(&admitted, &conflict).unwrap_or_else(|_| unreachable!())
            )
            .is_err()
    );
    let mut current = store
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    let mut stale = current.clone();
    current.phase = RunPhase::DispatchReserved;
    store.save(&mut current).unwrap_or_else(|_| unreachable!());
    stale.phase = RunPhase::DispatchReserved;
    assert!(store.save(&mut stale).is_err());
    drop(store);
    let restored = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(restored.phase, RunPhase::DispatchReserved);
    assert_eq!(
        restored.outcome().unwrap_or_else(|_| unreachable!()),
        Outcome::Pending
    );
}

#[test]
// r[verify kiln.github.replay]
fn retention_and_changed_profile_never_erase_prior_replay_state() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    cfg.maximum_run_records = 1;
    let admitted = admit_config(cfg.clone()).unwrap_or_else(|_| unreachable!());
    let mut store = open_store(&admitted).unwrap_or_else(|_| unreachable!());
    let first = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &first).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    store
        .reserve(&first, record)
        .unwrap_or_else(|_| unreachable!());
    let second = event(&admitted, 'b', 2);
    assert!(
        store
            .reserve(
                &second,
                plan_event(&admitted, &second).unwrap_or_else(|_| unreachable!())
            )
            .is_err()
    );
    assert_eq!(
        store
            .load(&run)
            .unwrap_or_else(|_| unreachable!())
            .unwrap_or_else(|| unreachable!())
            .phase,
        RunPhase::Queued
    );
    drop(store);
    cfg.status.context = "kiln/other".into();
    let changed = admit_config(cfg).unwrap_or_else(|_| unreachable!());
    assert!(open_store(&changed).is_err());
}

#[test]
// r[verify kiln.github.workflow]
fn accepted_dispatch_with_failed_recovery_stays_unknown_and_recovers_without_redispatch() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let event = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &event).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&event, record)
        .unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let mut first = service(&admitted, Arc::clone(&remote), true, false, false);
    first.tick().unwrap_or_else(|_| unreachable!());
    let unknown = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        unknown.outcome().unwrap_or_else(|_| unreachable!()),
        Outcome::Unknown
    );
    assert_eq!(unknown.phase, RunPhase::Unknown);
    drop(first);
    let mut restarted = service(&admitted, Arc::clone(&remote), false, false, false);
    restarted.tick().unwrap_or_else(|_| unreachable!());
    let completed = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        completed.outcome().unwrap_or_else(|_| unreachable!()),
        Outcome::Success
    );
    assert_eq!(completed.phase, RunPhase::Terminal);
    let remote = remote.lock().unwrap_or_else(|_| unreachable!());
    assert_eq!(remote.dispatches, 1);
    assert_eq!(remote.recoveries, 1);
}

#[test]
// r[verify kiln.github.status]
fn terminal_intent_does_not_hide_an_ambiguous_pending_status() {
    for lose_response in [false, true] {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
        let event = event(&admitted, 'a', 1);
        let record = plan_event(&admitted, &event).unwrap_or_else(|_| unreachable!());
        let run = record.run_identity.clone();
        let mut store = open_store(&admitted).unwrap_or_else(|_| unreachable!());
        store
            .reserve(&event, record)
            .unwrap_or_else(|_| unreachable!());
        let remote = Arc::new(Mutex::new(Remote::default()));
        let workflow = Workflow {
            profile: admitted.lattice.provider.clone(),
            remote: Arc::clone(&remote),
            ambiguous: false,
            stale: false,
            unavailable: false,
        };
        let publisher = Publisher {
            lose_response,
            ..Publisher::default()
        };
        let mut service = GithubService::new(
            workflow,
            publisher,
            open_store(&admitted).unwrap_or_else(|_| unreachable!()),
            admitted.config.clone(),
        );
        for _ in 0..4 {
            service.tick().unwrap_or_else(|_| unreachable!());
        }
        let record = store
            .load(&run)
            .unwrap_or_else(|_| unreachable!())
            .unwrap_or_else(|| unreachable!());
        assert_eq!(
            record.outcome().unwrap_or_else(|_| unreachable!()),
            Outcome::Success
        );
        assert_eq!(
            record
                .statuses
                .iter()
                .map(|status| status.plan.state)
                .collect::<Vec<_>>(),
            vec![StatusState::Pending, StatusState::Success]
        );
        assert_eq!(
            record
                .statuses
                .iter()
                .map(|status| status.phase)
                .collect::<Vec<_>>(),
            vec![crate::service::PublicationPhase::Published; 2]
        );
        assert_eq!(
            record
                .statuses
                .iter()
                .map(|status| status
                    .publication
                    .as_ref()
                    .map(|publication| publication.status_id))
                .collect::<Vec<_>>(),
            vec![Some(1), Some(2)]
        );
        assert!(!record.has_work());
        assert!(!service.tick().unwrap_or_else(|_| unreachable!()));
        assert_eq!(
            remote.lock().unwrap_or_else(|_| unreachable!()).dispatches,
            1
        );
    }
}

#[test]
// r[verify kiln.github.workflow]
fn stale_observations_consume_durable_budget_and_never_publish_success() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let event = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &event).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&event, record)
        .unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let mut service = service(&admitted, remote, false, true, false);
    service.tick().unwrap_or_else(|_| unreachable!());
    assert!(service.tick().is_err());
    assert!(service.tick().is_err());
    service.tick().unwrap_or_else(|_| unreachable!());
    let record = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(record.phase, RunPhase::Unresolved);
    assert_eq!(record.workflow_polls, 2);
    assert_eq!(
        record.outcome().unwrap_or_else(|_| unreachable!()),
        Outcome::Unknown
    );
    assert_eq!(
        record
            .observation
            .as_ref()
            .map(|observation| observation.sequence),
        Some(10)
    );
    assert!(
        record
            .statuses
            .iter()
            .all(|status| status.plan.state != StatusState::Success)
    );
}

#[test]
// r[verify kiln.github.workflow]
fn interrupted_reservation_never_becomes_permission_to_dispatch() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let event = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &event).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    let mut store = open_store(&admitted).unwrap_or_else(|_| unreachable!());
    store
        .reserve(&event, record)
        .unwrap_or_else(|_| unreachable!());
    let mut record = store
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    record.phase = RunPhase::DispatchReserved;
    store.save(&mut record).unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let mut service = service(&admitted, Arc::clone(&remote), false, false, true);
    for _ in 0..3 {
        service.tick().unwrap_or_else(|_| unreachable!());
    }
    let record = store
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(record.phase, RunPhase::Unresolved);
    assert_eq!(
        record.outcome().unwrap_or_else(|_| unreachable!()),
        Outcome::Unknown
    );
    assert_eq!(
        remote.lock().unwrap_or_else(|_| unreachable!()).dispatches,
        0
    );
}

fn request(address: std::net::SocketAddr, bytes: &[u8]) -> String {
    let mut stream = TcpStream::connect(address).unwrap_or_else(|_| unreachable!());
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap_or_else(|_| unreachable!());
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap_or_else(|_| unreachable!());
    stream.write_all(bytes).unwrap_or_else(|_| unreachable!());
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    loop {
        let mut line = String::new();
        assert!(
            reader
                .read_line(&mut line)
                .unwrap_or_else(|_| unreachable!())
                > 0
        );
        response.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    let length = response
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .unwrap_or_else(|| unreachable!())
        .parse::<usize>()
        .unwrap_or_else(|_| unreachable!());
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .unwrap_or_else(|_| unreachable!());
    response.push_str(&String::from_utf8(body).unwrap_or_else(|_| unreachable!()));
    response
}

fn http_event(delivery: u64, duplicate_header: bool) -> Vec<u8> {
    let bytes = body('a');
    let headers = headers(&bytes, delivery);
    let duplicate = if duplicate_header {
        "X-GitHub-Event: push\r\n"
    } else {
        ""
    };
    let mut request = format!("POST /github/webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-GitHub-Delivery: {}\r\nX-GitHub-Event: {}\r\nX-Hub-Signature-256: {}\r\n{duplicate}\r\n", bytes.len(), headers.delivery, headers.event, headers.signature).into_bytes();
    request.extend_from_slice(&bytes);
    request
}

#[test]
// r[verify kiln.github.shell]
// r[verify kiln.github.authentication]
fn http_daemon_survives_more_than_concurrency_limit_and_rejects_ambiguous_headers() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    cfg.listen_address = address;
    let admitted = admit_config(cfg.clone()).unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let service = service(&admitted, Arc::clone(&remote), false, false, false);
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        crate::server::serve_on(
            admitted,
            ResolvedSecret::from_bytes(SECRET.to_vec()).unwrap_or_else(|_| unreachable!()),
            service,
            shutdown,
            listener,
            Arc::new(AtomicUsize::new(0)),
        )
    });
    for _ in 0..6 {
        assert!(
            request(
                address,
                b"GET /github/webhook HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .starts_with("HTTP/1.1 405")
        );
    }
    assert!(request(address, &http_event(1, true)).starts_with("HTTP/1.1 400"));
    let accepted = request(address, &http_event(1, false));
    assert!(accepted.starts_with("HTTP/1.1 202"));
    let duplicate = request(address, &http_event(2, false));
    assert!(duplicate.starts_with("HTTP/1.1 202"));
    assert!(duplicate.contains("\"duplicate\":true"));
    let accepted_json = accepted
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or_else(|| unreachable!());
    let accepted_json: serde_json::Value =
        serde_json::from_str(accepted_json).unwrap_or_else(|_| unreachable!());
    let run = accepted_json
        .get("run_identity")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| unreachable!());
    let run = ContentId::from_blake3_hex(run.to_string()).unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(cfg).unwrap_or_else(|_| unreachable!());
    assert!(
        open_store(&admitted)
            .unwrap_or_else(|_| unreachable!())
            .load(&run)
            .unwrap_or_else(|_| unreachable!())
            .is_some()
    );
    stop.store(true, Ordering::Release);
    server
        .join()
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        remote.lock().unwrap_or_else(|_| unreachable!()).dispatches,
        1
    );
}

#[test]
// r[verify kiln.github.shell]
fn incomplete_connection_does_not_block_another_webhook() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    cfg.listen_address = address;
    cfg.read_timeout_ms = 5000;
    let admitted = admit_config(cfg).unwrap_or_else(|_| unreachable!());
    let service = service(
        &admitted,
        Arc::new(Mutex::new(Remote::default())),
        false,
        false,
        false,
    );
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        crate::server::serve_on(
            admitted,
            ResolvedSecret::from_bytes(SECRET.to_vec()).unwrap_or_else(|_| unreachable!()),
            service,
            shutdown,
            listener,
            Arc::new(AtomicUsize::new(0)),
        )
    });
    let mut slow = TcpStream::connect(address).unwrap_or_else(|_| unreachable!());
    slow.write_all(b"POST /github/webhook HTTP/1.1\r\n")
        .unwrap_or_else(|_| unreachable!());
    let before = Instant::now();
    assert!(request(address, &http_event(1, false)).starts_with("HTTP/1.1 202"));
    assert!(before.elapsed() < Duration::from_secs(2));
    drop(slow);
    stop.store(true, Ordering::Release);
    server
        .join()
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|_| unreachable!());
}

#[test]
// r[verify kiln.github.shell]
fn controlled_admission_state_rejects_at_capacity_without_effect_then_admits_same_delivery() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    cfg.listen_address = address;
    let admitted = admit_config(cfg).unwrap_or_else(|_| unreachable!());
    let run = plan_event(&admitted, &event(&admitted, 'a', 1))
        .unwrap_or_else(|_| unreachable!())
        .run_identity;
    let store = open_store(&admitted).unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let service = service(&admitted, Arc::clone(&remote), false, false, false);
    // Control admission state, not occupied workers or physical resource isolation.
    let active = Arc::new(AtomicUsize::new(admitted.config.maximum_connections));
    let server_active = Arc::clone(&active);
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        crate::server::serve_on(
            admitted,
            ResolvedSecret::from_bytes(SECRET.to_vec()).unwrap_or_else(|_| unreachable!()),
            service,
            shutdown,
            listener,
            server_active,
        )
    });
    let delivery = http_event(1, false);
    let rejected = request(address, &delivery);
    assert!(rejected.starts_with("HTTP/1.1 503"));
    let rejected: serde_json::Value = serde_json::from_str(
        rejected
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| unreachable!())
            .1,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        rejected,
        serde_json::json!({"accepted":false,"error":"github_http_capacity"})
    );
    assert!(
        store
            .load(&run)
            .unwrap_or_else(|_| unreachable!())
            .is_none()
    );
    assert_eq!(
        remote.lock().unwrap_or_else(|_| unreachable!()).dispatches,
        0
    );

    active.store(0, Ordering::Release);
    let accepted = request(address, &delivery);
    assert!(accepted.starts_with("HTTP/1.1 202"));
    let accepted: serde_json::Value = serde_json::from_str(
        accepted
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| unreachable!())
            .1,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        accepted
            .get("accepted")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        accepted
            .get("duplicate")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        accepted
            .get("run_identity")
            .and_then(serde_json::Value::as_str),
        Some(run.as_str())
    );
    assert!(
        store
            .load(&run)
            .unwrap_or_else(|_| unreachable!())
            .is_some()
    );
    stop.store(true, Ordering::Release);
    server
        .join()
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|_| unreachable!());
}

#[test]
// r[verify kiln.github.profile]
fn unsupported_graph_controls_and_unbounded_acknowledgement_fail_before_resources() {
    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let cfg = config(&root);
    let mut invalid = cfg.clone();
    invalid.workflow.controls.pause = true;
    assert!(admit_config(invalid).is_err());
    let mut invalid = cfg.clone();
    invalid
        .workflow
        .nodes
        .get_mut(0)
        .unwrap_or_else(|| unreachable!())
        .operation_identity = "not-a-content-identity".into();
    assert!(admit_config(invalid).is_err());
    let mut invalid = cfg.clone();
    invalid.read_timeout_ms = MAXIMUM_ACKNOWLEDGEMENT_MS;
    assert!(admit_config(invalid).is_err());
    let mut invalid = cfg;
    invalid.maximum_connections = MAXIMUM_HTTP_CONNECTIONS + 1;
    assert!(admit_config(invalid).is_err());
    assert!(!root.path().join("github.sqlite").exists());
}

#[test]
fn custom_effect_class_maps_to_the_custom_workflow_class() {
    assert_eq!(
        WorkflowEffectClass::from(ConfigEffectClass::Custom),
        WorkflowEffectClass::Custom
    );
}

// r[verify kiln.implementation.delivery_queue.scenario.idempotent] r[verify kiln.implementation.delivery_queue.scenario.forged]
#[test]
fn authenticated_issue_deliveries_are_queued_idempotently() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let mut config = config(&root);
    let path = root.path().join("implementation.sqlite");
    config.implementation_queue = Some(ImplementationQueueConfig {
        path: path.clone(),
        maximum_deliveries: 2,
    });
    let bytes = serde_json::to_vec(&serde_json::json!({
        "action": "opened",
        "repository": {"id": 1296269, "name": "Hello-World", "owner": {"login": "octocat"}},
        "sender": {"login": "operator"},
        "issue": {"number": 44, "title": "work", "state": "open", "updated_at": "2026-11-11T10:00:00Z"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let mut headers = headers(&bytes, 1);
    headers.event = "issues".into();
    assert_eq!(
        crate::server::store_issue_delivery(&config, &headers, &bytes, SECRET, 1)
            .unwrap_or_else(|_| unreachable!()),
        Some(true)
    );
    assert_eq!(
        crate::server::store_issue_delivery(&config, &headers, &bytes, SECRET, 2)
            .unwrap_or_else(|_| unreachable!()),
        Some(false)
    );
    let queue = DeliveryQueue::open(&path, 2).unwrap_or_else(|_| unreachable!());
    let listed = queue.list(2).unwrap_or_else(|_| unreachable!());
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed.first().map(|row| row.body.as_slice()),
        Some(bytes.as_slice())
    );

    let mut forged = headers.clone();
    forged.signature = format!("sha256={}", "0".repeat(64));
    assert!(crate::server::store_issue_delivery(&config, &forged, &bytes, SECRET, 3).is_err());
    let mut push = headers;
    push.event = "push".into();
    assert_eq!(
        crate::server::store_issue_delivery(&config, &push, &bytes, SECRET, 3)
            .unwrap_or_else(|_| unreachable!()),
        None
    );
}

// r[verify kiln.implementation.queue_drain.scenario.once] r[verify kiln.implementation.queue_drain.scenario.forged]
#[test]
fn queued_issue_deliveries_drain_into_admitted_work_once() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let mut config = config(&root);
    let queue_path = root.path().join("implementation.sqlite");
    config.implementation_queue = Some(ImplementationQueueConfig {
        path: queue_path.clone(),
        maximum_deliveries: 4,
    });
    let bytes = serde_json::to_vec(&serde_json::json!({
        "action": "opened",
        "repository": {"id": 1296269, "name": "Hello-World", "owner": {"login": "octocat"}},
        "sender": {"login": "operator"},
        "issue": {
            "number": 44,
            "title": "drain work",
            "state": "open",
            "updated_at": "2026-11-11T10:00:00Z"
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let mut headers = headers(&bytes, 1);
    headers.event = "issues".into();
    assert_eq!(
        crate::server::store_issue_delivery(&config, &headers, &bytes, SECRET, 1)
            .unwrap_or_else(|_| unreachable!()),
        Some(true)
    );
    let enrollment = Enrollment {
        repositories: ["octocat/hello-world".to_string()].into_iter().collect(),
        actors: ["operator".to_string()].into_iter().collect(),
    };
    let mut implementer = Implementer::open_with_local_operator(
        &root.path().join("work.sqlite"),
        enrollment,
        "test-operator",
    )
    .unwrap_or_else(|_| unreachable!());
    let policy = ImplementationIssuePolicy {
        repository: config.event_policy.clone(),
        project: "kiln".to_string(),
        base: None,
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_string()],
        permitted_effects: std::iter::once("write_source".to_string()).collect(),
        verification_profile: hash('a'),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        selection: None,
        runbook_routing: None,
    };
    let enrolled = ["operator".to_string()].into_iter().collect();
    assert_eq!(
        crate::implementation::drain_implementation_queue(
            &config,
            SECRET,
            &policy,
            &enrolled,
            &mut implementer,
            4
        )
        .unwrap_or_else(|_| unreachable!()),
        1
    );
    assert_eq!(
        implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .current()
            .count(),
        1
    );
    // Repeating the same delivery is admitted as a duplicate, not a new version.
    assert_eq!(
        crate::server::store_issue_delivery(&config, &headers, &bytes, SECRET, 2)
            .unwrap_or_else(|_| unreachable!()),
        Some(true)
    );
    assert_eq!(
        crate::implementation::drain_implementation_queue(
            &config,
            SECRET,
            &policy,
            &enrolled,
            &mut implementer,
            4
        )
        .unwrap_or_else(|_| unreachable!()),
        1
    );
    assert_eq!(
        implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .current()
            .count(),
        1
    );
    // A row with an invalid signature is never admitted and stays queued.
    let mut forged = DeliveryQueue::open(&queue_path, 4).unwrap_or_else(|_| unreachable!());
    forged
        .record(
            "00000000-0000-0000-0000-000000000009",
            "issues",
            "sha256=00",
            &bytes,
            3,
        )
        .unwrap_or_else(|_| unreachable!());
    assert!(
        crate::implementation::drain_implementation_queue(
            &config,
            SECRET,
            &policy,
            &enrolled,
            &mut implementer,
            4
        )
        .is_err()
    );
    assert_eq!(forged.len().unwrap_or_else(|_| unreachable!()), 1);
}

// r[verify kiln.implementation.intake_selection.scenario.refused]
#[test]
fn ignored_labeled_deliveries_drain_and_later_events_are_admitted() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let mut config = config(&root);
    config.implementation_queue = Some(ImplementationQueueConfig {
        path: root.path().join("implementation.sqlite"),
        maximum_deliveries: 8,
    });
    let delivery = |sender: &str, added: &str, state: &str, delivery: u64| {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "action": "labeled",
            "repository": {"id": 1296269, "name": "Hello-World", "owner": {"login": "octocat"}},
            "sender": {"login": sender},
            "label": {"name": added},
            "issue": {
                "number": 45,
                "title": "labelled pilot work",
                "state": state,
                "updated_at": format!("2026-11-11T10:00:0{delivery}Z"),
                "labels": [{"name": added}]
            }
        }))
        .unwrap_or_else(|_| unreachable!());
        let mut headers = headers(&bytes, delivery);
        headers.event = "issues".into();
        assert_eq!(
            crate::server::store_issue_delivery(&config, &headers, &bytes, SECRET, delivery)
                .unwrap_or_else(|_| unreachable!()),
            Some(true)
        );
    };
    delivery("stranger", "kiln-pilot", "open", 1);
    delivery("operator", "kiln-pilot", "closed", 2);
    delivery("operator", "triage", "open", 3);
    delivery("operator", "kiln-pilot", "open", 4);
    let enrollment = Enrollment {
        repositories: ["octocat/hello-world".to_string()].into_iter().collect(),
        actors: ["operator".to_string()].into_iter().collect(),
    };
    let mut implementer = Implementer::open_with_local_operator(
        &root.path().join("work.sqlite"),
        enrollment,
        "test-operator",
    )
    .unwrap_or_else(|_| unreachable!());
    let policy = ImplementationIssuePolicy {
        repository: config.event_policy.clone(),
        project: "kiln".to_string(),
        base: None,
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_string()],
        permitted_effects: std::iter::once("write_source".to_string()).collect(),
        verification_profile: hash('a'),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        selection: Some(crate::implementation::IssueSelection {
            issues: Default::default(),
            labels: std::iter::once("kiln-pilot".to_string()).collect(),
        }),
        runbook_routing: None,
    };
    let enrolled = ["operator".to_string()].into_iter().collect();
    // Every delivery drains; only the enrolled, selected, open labelling is work.
    assert_eq!(
        crate::implementation::drain_implementation_queue(
            &config,
            SECRET,
            &policy,
            &enrolled,
            &mut implementer,
            8
        )
        .unwrap_or_else(|error| unreachable!("{error:?}")),
        4
    );
    assert_eq!(
        implementer
            .work()
            .unwrap_or_else(|_| unreachable!())
            .current()
            .count(),
        1
    );
}

#[test]
fn admit_config_rejects_identical_implementation_and_runbook_routing_queue_paths() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    let shared = root.path().join("shared.sqlite");
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: shared.clone(),
        maximum_deliveries: 8,
    });
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: shared,
        maximum_deliveries: 8,
    });
    assert!(admit_config(cfg.clone()).is_err());

    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: root.path().join("runbook.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(admit_config(cfg).is_ok());
}

#[test]
fn admit_config_rejects_parent_dir_in_queue_paths() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());

    let mut cfg = config(&root);
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: root.path().join("sub/../impl.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: root.path().join("sub/../runbook.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: root.path().join("shared.sqlite"),
        maximum_deliveries: 8,
    });
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: root.path().join("sub/../shared.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: std::path::PathBuf::from("./impl.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: std::path::PathBuf::from("./runbook.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: root.path().join("shared.sqlite"),
        maximum_deliveries: 8,
    });
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: root.path().join("./shared.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(matches!(
        admit_config(cfg),
        Err(kiln_provider_api::PortFailure::Domain(d)) if d.code == "github_profile"
    ));

    let mut cfg = config(&root);
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: root.path().join("impl.sqlite"),
        maximum_deliveries: 8,
    });
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: root.path().join("runbook.sqlite"),
        maximum_deliveries: 8,
    });
    assert!(admit_config(cfg).is_ok());
}

#[test]
fn separate_queues_isolate_issues_and_issue_comments_and_reject_conflicts_http() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
    let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
    let mut cfg = config(&root);
    cfg.listen_address = address;
    let impl_queue_path = root.path().join("impl-queue.sqlite");
    let rb_queue_path = root.path().join("rb-queue.sqlite");
    cfg.implementation_queue = Some(ImplementationQueueConfig {
        path: impl_queue_path.clone(),
        maximum_deliveries: 8,
    });
    cfg.runbook_routing_queue = Some(ImplementationQueueConfig {
        path: rb_queue_path.clone(),
        maximum_deliveries: 8,
    });
    let admitted = admit_config(cfg).unwrap_or_else(|_| unreachable!());
    let remote = Arc::new(Mutex::new(Remote::default()));
    let service = service(&admitted, Arc::clone(&remote), false, false, false);
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        crate::server::serve_on(
            admitted,
            ResolvedSecret::from_bytes(SECRET.to_vec()).unwrap_or_else(|_| unreachable!()),
            service,
            shutdown,
            listener,
            Arc::new(AtomicUsize::new(0)),
        )
    });

    let build_http = |event: &str, delivery: &str, body: &[u8]| -> Vec<u8> {
        let h = headers(body, 1);
        let mut mac =
            hmac::Hmac::<sha2::Sha256>::new_from_slice(SECRET).unwrap_or_else(|_| unreachable!());
        hmac::Mac::update(&mut mac, body);
        let sig: String = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let _ = h;
        format!(
            "POST /github/webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-GitHub-Delivery: {delivery}\r\nX-GitHub-Event: {event}\r\nX-Hub-Signature-256: sha256={sig}\r\n\r\n",
            body.len()
        )
        .into_bytes()
        .into_iter()
        .chain(body.iter().copied())
        .collect()
    };

    // 1. `issues` routes to BOTH implementation_queue and runbook_routing_queue.
    let issue_body = serde_json::to_vec(&serde_json::json!({
        "action": "opened",
        "repository": {"id": 1296269, "name": "Hello-World", "owner": {"login": "octocat"}},
        "sender": {"login": "operator"},
        "issue": {
            "number": 70,
            "title": "separate queues",
            "state": "open",
            "updated_at": "2026-11-11T10:00:00Z"
        }
    }))
    .unwrap_or_else(|_| unreachable!());
    let issue_resp = request(
        address,
        &build_http(
            "issues",
            "00000000-0000-0000-0000-000000000701",
            &issue_body,
        ),
    );
    assert!(issue_resp.starts_with("HTTP/1.1 202"), "{issue_resp}");
    let issue_json: serde_json::Value = serde_json::from_str(
        issue_resp
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| unreachable!())
            .1,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        issue_json
            .get("implementation_queued")
            .and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        issue_json
            .get("runbook_routing_queued")
            .and_then(|v| v.as_bool()),
        Some(true)
    );

    // 2. `issue_comment` routes ONLY to runbook_routing_queue.
    let comment_body = serde_json::to_vec(&serde_json::json!({
        "action": "created",
        "repository": {"id": 1296269, "name": "Hello-World", "owner": {"login": "octocat"}},
        "sender": {"login": "operator", "type": "User"},
        "issue": {"number": 70, "state": "open", "updated_at": "2026-11-11T10:01:00Z"},
        "comment": {"id": 7001, "body": "/runbook flake-update", "user": {"login": "operator", "type": "User"}, "author_association": "OWNER"}
    }))
    .unwrap_or_else(|_| unreachable!());
    let comment_resp = request(
        address,
        &build_http(
            "issue_comment",
            "00000000-0000-0000-0000-000000000702",
            &comment_body,
        ),
    );
    assert!(comment_resp.starts_with("HTTP/1.1 202"), "{comment_resp}");
    let comment_json: serde_json::Value = serde_json::from_str(
        comment_resp
            .split_once("\r\n\r\n")
            .unwrap_or_else(|| unreachable!())
            .1,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(comment_json.get("implementation_queued"), None);
    assert_eq!(
        comment_json
            .get("runbook_routing_queued")
            .and_then(|v| v.as_bool()),
        Some(true)
    );

    // 3. Reusing the same delivery_id (even uppercase) with modified body returns HTTP 400 github_delivery_conflict.
    let mut modified_comment = comment_body.clone();
    modified_comment.push(b' ');
    let conflict_resp = request(
        address,
        &build_http(
            "issue_comment",
            "00000000-0000-0000-0000-000000000702",
            &modified_comment,
        ),
    );
    assert!(conflict_resp.starts_with("HTTP/1.1 400"), "{conflict_resp}");
    assert!(
        conflict_resp.contains("github_delivery_conflict"),
        "{conflict_resp}"
    );

    stop.store(true, Ordering::Release);
    server
        .join()
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|_| unreachable!());

    let impl_queue = DeliveryQueue::open(&impl_queue_path, 8).unwrap_or_else(|_| unreachable!());
    let rb_queue = DeliveryQueue::open(&rb_queue_path, 8).unwrap_or_else(|_| unreachable!());
    assert_eq!(impl_queue.len().unwrap_or_else(|_| unreachable!()), 1);
    assert_eq!(rb_queue.len().unwrap_or_else(|_| unreachable!()), 2);

    // Draining implementation_queue must leave runbook_routing_queue completely intact.
    let enrollment = Enrollment {
        repositories: ["octocat/hello-world".to_string()].into_iter().collect(),
        actors: ["operator".to_string()].into_iter().collect(),
    };
    let mut implementer = Implementer::open_with_local_operator(
        &root.path().join("work.sqlite"),
        enrollment,
        "test-operator",
    )
    .unwrap_or_else(|_| unreachable!());
    let policy = ImplementationIssuePolicy {
        repository: EventPolicy {
            owner: "octocat".to_string(),
            repository: "hello-world".to_string(),
            repository_id: 1296269,
            allow_fork_pull_requests: false,
            untrusted_pull_requests: Default::default(),
        },
        project: "kiln".to_string(),
        base: None,
        requested_outcome: "implement".to_string(),
        acceptance: vec![AcceptanceObligation {
            id: "accepted".to_string(),
            statement: "verified".to_string(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_string()],
        permitted_effects: std::iter::once("write_source".to_string()).collect(),
        verification_profile: hash('a'),
        budget: WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        selection: None,
        runbook_routing: None,
    };
    let enrolled = ["operator".to_string()].into_iter().collect();
    let impl_cfg = ImplementationQueueConfig {
        path: impl_queue_path.clone(),
        maximum_deliveries: 8,
    };
    assert_eq!(
        crate::implementation::drain_issue_queue(
            &impl_cfg,
            SECRET,
            &policy,
            &enrolled,
            &mut implementer,
            8
        )
        .unwrap_or_else(|_| unreachable!()),
        1
    );
    assert!(impl_queue.is_empty().unwrap_or_else(|_| unreachable!()));
    assert_eq!(rb_queue.len().unwrap_or_else(|_| unreachable!()), 2);
}

#[derive(Debug, Default)]
struct ScriptedStatusPort {
    failures: std::collections::VecDeque<kiln_provider_api::PortFailure>,
    published: Vec<StatusPlan>,
    reconciles: usize,
}

impl StatusPort for ScriptedStatusPort {
    fn publish(&mut self, plan: &StatusPlan) -> PortResult<Publication> {
        if let Some(failure) = self.failures.pop_front() {
            return Err(failure);
        }
        self.published.push(plan.clone());
        Ok(Publication {
            status_id: u64::try_from(self.published.len()).unwrap_or(u64::MAX),
            request_identity: request_identity(plan)?,
        })
    }

    fn reconcile(&mut self, plan: &StatusPlan) -> PortResult<Option<Publication>> {
        self.reconciles += 1;
        Ok(self
            .published
            .iter()
            .position(|written| written == plan)
            .map(|index| Publication {
                status_id: u64::try_from(index + 1).unwrap_or(u64::MAX),
                request_identity: request_identity(plan).unwrap_or_else(|_| unreachable!()),
            }))
    }
}

#[test]
// r[verify kiln.ci.forge.outbox]
fn service_outbox_backs_off_on_429_coalesces_pending_to_success_and_persists_across_restart() {
    use kiln_ci_core::forge_projection::{ForgeKind, OutboxLimits, RetryPolicy};
    use kiln_provider_api::{InfrastructureFailure, PortFailure};

    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let ev = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &ev).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&ev, record)
        .unwrap_or_else(|_| unreachable!());

    let limits = OutboxLimits {
        max_entries: 16,
        retry: RetryPolicy {
            base_delay_ms: 1_000,
            max_delay_ms: 8_000,
            max_attempts: 3,
        },
    };
    let remote = Arc::new(Mutex::new(Remote::default()));
    let mut port = ScriptedStatusPort::default();
    port.failures
        .push_back(PortFailure::Retryable(InfrastructureFailure {
            code: "github_status_rate_limit".into(),
            message: "HTTP 429".into(),
        }));
    let workflow = Workflow {
        profile: admitted.lattice.provider.clone(),
        remote: Arc::clone(&remote),
        ambiguous: false,
        stale: false,
        unavailable: false,
    };
    let mut svc = GithubService::new(
        workflow,
        port,
        open_store(&admitted).unwrap_or_else(|_| unreachable!()),
        admitted.config.clone(),
    )
    .with_outbox_limits(limits)
    .unwrap_or_else(|_| unreachable!());

    // Tick 1 at t=10_000: workflow dispatches, Pending hits 429 -> stays Ready and opens rate-limit window.
    assert!(svc.tick_at(10_000).unwrap_or_else(|_| unreachable!()));
    assert_eq!(
        svc.outbox().rate_limited_until(ForgeKind::GitHub, 10_000),
        Some(11_000)
    );
    let after_429 = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        after_429.statuses.first().map(|status| status.phase),
        Some(crate::service::PublicationPhase::Ready)
    );

    // Tick 2 at t=10_500: workflow finishes and appends Success. Pending coalesces to Superseded,
    // and Success respects the forge-wide 429 backoff window (zero publish attempts).
    assert!(svc.tick_at(10_500).unwrap_or_else(|_| unreachable!()));
    let coalesced = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        coalesced
            .statuses
            .iter()
            .map(|status| (status.plan.state, status.phase))
            .collect::<Vec<_>>(),
        vec![
            (
                StatusState::Pending,
                crate::service::PublicationPhase::Superseded
            ),
            (
                StatusState::Success,
                crate::service::PublicationPhase::Ready
            ),
        ]
    );

    // Simulate daemon restart while rate-limit window is still open.
    drop(svc);
    let restarted_workflow = Workflow {
        profile: admitted.lattice.provider.clone(),
        remote: Arc::clone(&remote),
        ambiguous: false,
        stale: false,
        unavailable: false,
    };
    let mut restarted = GithubService::new(
        restarted_workflow,
        ScriptedStatusPort::default(),
        open_store(&admitted).unwrap_or_else(|_| unreachable!()),
        admitted.config.clone(),
    )
    .with_outbox_limits(limits)
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        restarted
            .outbox()
            .rate_limited_until(ForgeKind::GitHub, 10_999),
        Some(11_000)
    );
    // Still inside persisted rate-limit window: Success remains Ready.
    assert!(restarted.tick_at(10_999).unwrap_or_else(|_| unreachable!()));
    let still_waiting = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        still_waiting.statuses.get(1).map(|status| status.phase),
        Some(crate::service::PublicationPhase::Ready)
    );

    // At t=11_000 the window expires: Success publishes and run finishes with no remaining work.
    assert!(restarted.tick_at(11_000).unwrap_or_else(|_| unreachable!()));
    let done = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        done.statuses
            .iter()
            .map(|status| (status.plan.state, status.phase))
            .collect::<Vec<_>>(),
        vec![
            (
                StatusState::Pending,
                crate::service::PublicationPhase::Superseded
            ),
            (
                StatusState::Success,
                crate::service::PublicationPhase::Published
            ),
        ]
    );
    assert!(!done.has_work());
}

#[test]
// r[verify kiln.ci.forge.outbox]
fn service_outbox_suppresses_stale_generation_and_exhausts_5xx_retry_budget() {
    use kiln_ci_core::forge_projection::{Lane, LaneAdvance, OutboxLimits, RetryPolicy, RevisionSha};
    use kiln_provider_api::{InfrastructureFailure, PortFailure};

    let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(config(&root)).unwrap_or_else(|_| unreachable!());
    let ev = event(&admitted, 'a', 1);
    let record = plan_event(&admitted, &ev).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&ev, record)
        .unwrap_or_else(|_| unreachable!());

    let limits = OutboxLimits {
        max_entries: 16,
        retry: RetryPolicy {
            base_delay_ms: 1_000,
            max_delay_ms: 4_000,
            max_attempts: 2,
        },
    };
    let remote = Arc::new(Mutex::new(Remote::default()));
    let mut port = ScriptedStatusPort::default();
    port.failures
        .push_back(PortFailure::Retryable(InfrastructureFailure {
            code: "github_status_server".into(),
            message: "HTTP 503".into(),
        }));
    port.failures
        .push_back(PortFailure::Retryable(InfrastructureFailure {
            code: "github_status_server".into(),
            message: "HTTP 503".into(),
        }));
    let workflow = Workflow {
        profile: admitted.lattice.provider.clone(),
        remote: Arc::clone(&remote),
        ambiguous: false,
        stale: false,
        unavailable: false,
    };
    let mut svc = GithubService::new(
        workflow,
        port,
        open_store(&admitted).unwrap_or_else(|_| unreachable!()),
        admitted.config.clone(),
    )
    .with_outbox_limits(limits)
    .unwrap_or_else(|_| unreachable!());
    svc.bind_run_lane(run.clone(), Lane::PullRequest(5), 1);

    // Attempt 1 (t=0): Pending hits 503 -> retrying at t=1_000.
    assert!(svc.tick_at(0).unwrap_or_else(|_| unreachable!()));
    // Before backoff elapses (t=500): workflow finishes and appends Success (coalesces Pending).
    assert!(svc.tick_at(500).unwrap_or_else(|_| unreachable!()));
    // Force-push arrives for PR #5 at generation 2 before Success can drain!
    let newer_rev = RevisionSha::parse(&"b".repeat(40)).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        svc.advance_lane(Lane::PullRequest(5), &newer_rev, 2)
            .unwrap_or_else(|_| unreachable!()),
        LaneAdvance::Advanced { dropped: 1 }
    );
    // Tick at t=2_000: stale generation 1 Success is suppressed, NEVER published!
    assert!(svc.tick_at(2_000).unwrap_or_else(|_| unreachable!()));
    let suppressed = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        suppressed
            .statuses
            .iter()
            .map(|status| status.phase)
            .collect::<Vec<_>>(),
        vec![
            crate::service::PublicationPhase::Superseded,
            crate::service::PublicationPhase::Superseded,
        ]
    );
    assert!(!suppressed.has_work());

    // Now test bounded 5xx retry exhaustion on a fresh revision (max_attempts = 2).
    let ev2 = event(&admitted, 'b', 2);
    let rec2 = plan_event(&admitted, &ev2).unwrap_or_else(|_| unreachable!());
    let run2 = rec2.run_identity.clone();
    open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&ev2, rec2)
        .unwrap_or_else(|_| unreachable!());
    svc.bind_run_lane(run2.clone(), Lane::PullRequest(5), 2);
    // Attempt 1 at t=3_000 fails 503 -> retries at t=4_000.
    assert!(svc.tick_at(3_000).unwrap_or_else(|_| unreachable!()));
    let mid = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run2)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        mid.statuses.first().map(|status| status.phase),
        Some(crate::service::PublicationPhase::Ready)
    );
    // Attempt 2 at t=4_000 succeeds? Wait: we only queued 2 failures (one used by run 1, one used by run 2),
    // so push one more 503 for run 2's second attempt by constructing a fresh service on the same DB.
    drop(svc);
    let mut failing_port = ScriptedStatusPort::default();
    failing_port
        .failures
        .push_back(PortFailure::Retryable(InfrastructureFailure {
            code: "github_status_server".into(),
            message: "HTTP 503".into(),
        }));
    let mut svc2 = GithubService::new(
        Workflow {
            profile: admitted.lattice.provider.clone(),
            remote,
            ambiguous: false,
            stale: false,
            unavailable: false,
        },
        failing_port,
        open_store(&admitted).unwrap_or_else(|_| unreachable!()),
        admitted.config.clone(),
    )
    .with_outbox_limits(limits)
    .unwrap_or_else(|_| unreachable!());
    assert!(svc2.tick_at(4_000).unwrap_or_else(|_| unreachable!()));
    let exhausted = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run2)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        exhausted.statuses.last().map(|status| status.phase),
        Some(crate::service::PublicationPhase::Failed)
    );
    assert_eq!(
        exhausted
            .statuses
            .last()
            .and_then(|status| status.error_code.as_deref()),
        Some("github_status_server")
    );
}
