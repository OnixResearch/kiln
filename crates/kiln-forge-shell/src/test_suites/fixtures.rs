//! Shared forge test fixtures for webhook payloads, outbox tests, workflow
//! observations, and service configuration tests.

use std::path::Path;

use kiln_ci_core::domain::Outcome;
use kiln_ci_core::forge_adapter::AdapterLimits;
use kiln_ci_core::forge_projection::{
    AdmittedCandidate, CandidateBinding, CommitState, ForgeKind, OutboxLimits,
    ProjectedRevisionKind, RepositoryKey, RetryPolicy, RevisionSha, StatusContext, StatusOutbox,
    StatusUpdate,
};
use kiln_ci_core::workflow::{
    WorkflowBounds, WorkflowControls, WorkflowEffectPlan, WorkflowNodeObservation,
    WorkflowNodeState, WorkflowObservation, WorkflowState,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure};
use kiln_types::{ContentId, ExternalRef};
use serde_json::json;

use crate::SecretReference;
use crate::events_runtime::{DeliveryHeaders, EventPolicy};
use crate::webhook;

/// Construct a deterministic 64-character repeated-hex [`ContentId`] fixture.
#[must_use]
pub fn repeat_content_id(character: char) -> ContentId {
    ContentId::from_blake3_hex(character.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
}

/// Construct the standard `octocat/hello-world` (`id = 1296269`) [`EventPolicy`].
#[must_use]
pub fn octocat_event_policy() -> EventPolicy {
    EventPolicy {
        owner: "octocat".into(),
        repository: "hello-world".into(),
        repository_id: 1_296_269,
        allow_fork_pull_requests: false,
        untrusted_pull_requests: kiln_ci_core::untrusted::UntrustedPullRequests::default(),
    }
}

/// Construct a deterministic `octocat/Hello-World` push payload JSON body.
#[must_use]
pub fn octocat_push_body(revision: char, reference: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "repository": {
            "id": 1_296_269,
            "name": "Hello-World",
            "full_name": "octocat/Hello-World",
            "owner": {"login": "octocat"}
        },
        "ref": reference,
        "after": revision.to_string().repeat(40),
        "deleted": false
    }))
    .unwrap_or_default()
}

/// Compute a lowercase hex HMAC-SHA256 webhook signature over `body`.
#[must_use]
pub fn hmac_sha256_hex(body: &[u8], secret: &[u8], include_sha256_prefix: bool) -> String {
    webhook::sign_hmac_sha256_hex(body, secret, include_sha256_prefix)
        .unwrap_or_else(|| unreachable!("test fixture secret must be valid"))
}

/// Construct signed push [`DeliveryHeaders`] for a sequential numeric delivery id.
#[must_use]
pub fn signed_push_headers(
    body: &[u8],
    secret: &[u8],
    delivery: u64,
    include_sha256_prefix: bool,
) -> DeliveryHeaders {
    DeliveryHeaders {
        delivery: format!("00000000-0000-4000-8000-{delivery:012x}"),
        event: "push".into(),
        signature: hmac_sha256_hex(body, secret, include_sha256_prefix),
    }
}

/// Construct push [`DeliveryHeaders`] carrying an explicit signature string.
#[must_use]
pub fn push_headers_with_signature(signature: String, delivery: u64) -> DeliveryHeaders {
    DeliveryHeaders {
        delivery: format!("00000000-0000-4000-8000-{delivery:012x}"),
        event: "push".into(),
        signature,
    }
}

/// Construct the canonical `octocat/hello-world` [`RepositoryKey`].
#[must_use]
pub fn octocat_repository_key() -> RepositoryKey {
    RepositoryKey::parse("octocat/hello-world").unwrap_or_else(|_| unreachable!())
}

/// Construct a 40-character repeated-hex [`RevisionSha`] fixture.
#[must_use]
pub fn repeat_revision_sha(character: char) -> RevisionSha {
    RevisionSha::parse(&character.to_string().repeat(40)).unwrap_or_else(|_| unreachable!())
}

/// Construct an [`AdmittedCandidate`] for `octocat/hello-world`.
#[must_use]
pub fn admitted_candidate(
    forge: ForgeKind,
    character: char,
    kind: ProjectedRevisionKind,
    generation: u64,
) -> AdmittedCandidate {
    AdmittedCandidate {
        forge,
        repository: octocat_repository_key(),
        revision: repeat_revision_sha(character),
        candidate_id: format!("candidate-{character}"),
        kind,
        generation,
    }
}

/// Construct standard test [`OutboxLimits`].
#[must_use]
pub fn default_outbox_limits() -> OutboxLimits {
    OutboxLimits {
        max_entries: 16,
        retry: RetryPolicy {
            base_delay_ms: 1_000,
            max_delay_ms: 8_000,
            max_attempts: 3,
        },
    }
}

/// Construct a fresh [`StatusOutbox`] with [`default_outbox_limits`].
#[must_use]
pub fn default_status_outbox() -> StatusOutbox {
    StatusOutbox::new(default_outbox_limits()).unwrap_or_else(|_| unreachable!())
}

/// Construct a [`StatusUpdate`] for `binding`, `context`, `sequence`, `state`, and `run_id`.
#[must_use]
pub fn make_status_update(
    binding: &CandidateBinding,
    context: &str,
    sequence: u64,
    state: CommitState,
    run_id: &str,
) -> StatusUpdate {
    StatusUpdate::for_binding(
        binding,
        StatusContext::parse(context).unwrap_or_else(|_| unreachable!()),
        sequence,
        state,
        "Kiln exact revision",
        run_id,
    )
    .unwrap_or_else(|_| unreachable!())
}

/// Construct a scripted retryable [`PortFailure`].
#[must_use]
pub fn scripted_retryable(code: &str) -> PortFailure {
    PortFailure::Retryable(InfrastructureFailure {
        code: code.into(),
        message: "scripted".into(),
    })
}

/// Construct a fixture [`SecretReference`] rooted at `project_root`.
#[must_use]
pub fn fixture_secret_reference(project_root: &Path) -> SecretReference {
    SecretReference {
        program_path: "/bin/sh".into(),
        program_blake3: "a".repeat(64),
        project_root: project_root.to_path_buf(),
        profile: "tests".to_string(),
        provider: None,
        secret_key: "WEBHOOK_SECRET".to_string(),
    }
}

/// Construct standard fixture [`AdapterLimits`].
#[must_use]
pub fn fixture_adapter_limits() -> AdapterLimits {
    AdapterLimits {
        maximum_request_bytes: 65_536,
        maximum_response_bytes: 65_536,
    }
}

/// Construct standard fixture [`WorkflowControls`].
#[must_use]
pub fn fixture_workflow_controls() -> WorkflowControls {
    WorkflowControls {
        cancel: true,
        pause: false,
        resume: false,
    }
}

/// Construct standard fixture [`WorkflowBounds`].
#[must_use]
pub fn fixture_workflow_bounds() -> WorkflowBounds {
    WorkflowBounds {
        max_nodes: 4,
        max_edges: 4,
        max_log_references: 4,
        max_log_read_bytes: 1_024,
        max_total_log_bytes: 4_096,
    }
}

/// Build a raw HTTP/1.1 webhook POST request with signed forge headers and an optional
/// duplicate event header for ambiguity testing.
#[must_use]
pub fn fixture_http_webhook_event(
    webhook_path: &str,
    header_prefix: &str,
    body: &[u8],
    headers: &DeliveryHeaders,
    duplicate_header: bool,
) -> Vec<u8> {
    let duplicate = if duplicate_header {
        format!("{header_prefix}-Event: push\r\n")
    } else {
        String::new()
    };
    let mut request = format!(
        "POST {webhook_path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{header_prefix}-Delivery: {}\r\n{header_prefix}-Event: {}\r\nX-Hub-Signature-256: {}\r\n{duplicate}\r\n",
        body.len(),
        headers.delivery,
        headers.event,
        headers.signature
    )
    .into_bytes();
    request.extend_from_slice(body);
    request
}

/// Build a signed `octocat/Hello-World` push HTTP/1.1 webhook POST request for forge daemon tests.
#[must_use]
pub fn fixture_octocat_http_webhook_event(
    webhook_path: &str,
    header_prefix: &str,
    secret: &[u8],
    delivery: u64,
    duplicate_header: bool,
) -> Vec<u8> {
    let body = octocat_push_body('a', "refs/heads/main");
    let headers = signed_push_headers(&body, secret, delivery, true);
    fixture_http_webhook_event(
        webhook_path,
        header_prefix,
        &body,
        &headers,
        duplicate_header,
    )
}

/// Construct a deterministic [`WorkflowObservation`] for a dispatched plan.
#[must_use]
pub fn fixture_workflow_observation(
    plan: &WorkflowEffectPlan,
    completed: bool,
    sequence: u64,
) -> WorkflowObservation {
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

/// Define the shared `Remote`, `Workflow` (`WorkflowPort`), and `Publisher`
/// (`StatusPort`) in-memory test doubles used by forge service test suites.
#[macro_export]
macro_rules! define_forge_test_doubles {
    (
        status_plan: $status_plan:path,
        status_port: $status_port:path,
        request_identity: $request_identity:path,
        admitted_config: $admitted_config:path,
        service_ty: $service_ty:ident,
        open_store: $open_store:path $(,)?
    ) => {
        #[derive(Debug, Default)]
        struct Remote {
            dispatches: usize,
            recoveries: usize,
            plan: Option<kiln_ci_core::workflow::WorkflowEffectPlan>,
        }

        #[derive(Debug)]
        struct Workflow {
            profile: kiln_ci_core::provider::CapabilityProfile,
            remote: std::sync::Arc<std::sync::Mutex<Remote>>,
            ambiguous: bool,
            stale: bool,
            unavailable: bool,
        }

        fn observation(
            plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
            completed: bool,
            sequence: u64,
        ) -> kiln_ci_core::workflow::WorkflowObservation {
            $crate::test_suites::fixtures::fixture_workflow_observation(plan, completed, sequence)
        }

        impl kiln_provider_api::WorkflowPort for Workflow {
            fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
                &self.profile
            }
            fn dispatch(
                &mut self,
                plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
                let mut remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
                remote.dispatches += 1;
                remote.plan = Some(plan.clone());
                if self.ambiguous {
                    return Err(kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "fixture_recovery_unavailable".into(),
                            message: "Immediate recovery failed after an accepted dispatch".into(),
                        },
                    ));
                }
                Ok(observation(plan, false, if self.stale { 10 } else { 0 }))
            }
            fn recover_dispatch(
                &mut self,
                plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
                let mut remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
                remote.recoveries += 1;
                if self.unavailable || remote.plan.is_none() {
                    return Err(kiln_provider_api::PortFailure::Infrastructure(
                        kiln_provider_api::InfrastructureFailure {
                            code: "fixture_recovery_unavailable".into(),
                            message: "Recovery is unavailable".into(),
                        },
                    ));
                }
                Ok(observation(plan, false, 0))
            }
            fn observe(
                &mut self,
                _: &kiln_types::EffectId,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
                let remote = self.remote.lock().unwrap_or_else(|_| unreachable!());
                let plan = remote.plan.as_ref().unwrap_or_else(|| unreachable!());
                Ok(observation(plan, true, if self.stale { 9 } else { 1 }))
            }
            fn reconcile(
                &mut self,
                effect: &kiln_types::EffectId,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
                self.observe(effect)
            }
            fn control(
                &mut self,
                _: &kiln_ci_core::workflow::WorkflowControlRequest,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
                Err(kiln_provider_api::PortFailure::Domain(
                    kiln_types::Diagnostic::new(
                        "fixture_control",
                        "test",
                        "Not selected by this fixture",
                    ),
                ))
            }
            fn read_log(
                &mut self,
                _: &kiln_ci_core::workflow::WorkflowLogReadRequest,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
                Err(kiln_provider_api::PortFailure::Domain(
                    kiln_types::Diagnostic::new(
                        "fixture_log",
                        "test",
                        "Not selected by this fixture",
                    ),
                ))
            }
        }

        #[derive(Debug, Default)]
        struct Publisher {
            plans: Vec<$status_plan>,
            lose_response: bool,
            posts: usize,
            reads: usize,
        }

        impl $status_port for Publisher {
            fn publish(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<$crate::service_runtime::Publication> {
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
                Ok($crate::service_runtime::Publication {
                    status_id: self.posts as u64,
                    request_identity: $request_identity(plan)?,
                })
            }
            fn reconcile(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<Option<$crate::service_runtime::Publication>> {
                self.reads += 1;
                Ok(self
                    .plans
                    .iter()
                    .position(|written| written == plan)
                    .map(|index| $crate::service_runtime::Publication {
                        status_id: (index + 1) as u64,
                        request_identity: $request_identity(plan)
                            .unwrap_or_else(|_| unreachable!()),
                    }))
            }
        }

        #[derive(Debug, Default)]
        struct ScriptedStatusPort {
            failures: std::collections::VecDeque<kiln_provider_api::PortFailure>,
            published: Vec<$status_plan>,
            reconciles: usize,
        }

        impl $status_port for ScriptedStatusPort {
            fn publish(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<$crate::service_runtime::Publication> {
                if let Some(failure) = self.failures.pop_front() {
                    return Err(failure);
                }
                self.published.push(plan.clone());
                Ok($crate::service_runtime::Publication {
                    status_id: u64::try_from(self.published.len()).unwrap_or(u64::MAX),
                    request_identity: $request_identity(plan)?,
                })
            }

            fn reconcile(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<Option<$crate::service_runtime::Publication>> {
                self.reconciles += 1;
                Ok(self
                    .published
                    .iter()
                    .position(|written| written == plan)
                    .map(|index| $crate::service_runtime::Publication {
                        status_id: u64::try_from(index + 1).unwrap_or(u64::MAX),
                        request_identity: $request_identity(plan)
                            .unwrap_or_else(|_| unreachable!()),
                    }))
            }
        }

        fn service(
            admitted: &$admitted_config,
            remote: std::sync::Arc<std::sync::Mutex<Remote>>,
            ambiguous: bool,
            stale: bool,
            unavailable: bool,
        ) -> $service_ty<Workflow, Publisher> {
            let workflow = Workflow {
                profile: admitted.lattice.provider.clone(),
                remote,
                ambiguous,
                stale,
                unavailable,
            };
            $service_ty::new(
                workflow,
                Publisher::default(),
                $open_store(admitted).unwrap_or_else(|_| unreachable!()),
                admitted.config.clone(),
            )
        }
    };
}

/// Construct a deterministic forge adapter service config fixture rooted in `$root`,
/// sharing the standard webhook, replay-store, and workflow limits across forge test suites.
#[macro_export]
macro_rules! fixture_forge_config {
    (
        config_ty: $config_ty:ident,
        workflow_ty: $workflow_ty:ident,
        node_ty: $node_ty:ident,
        effect_class_test: $effect_class_test:expr,
        root: $root:expr,
        schema: $schema:expr,
        webhook_path: $webhook_path:expr,
        db_filename: $db_filename:expr,
        policy_id: $policy_id:expr,
        non_claims: $non_claims:expr,
        status: $status:expr,
        extra_fields: { $($extra_field:ident : $extra_value:expr),* $(,)? } $(,)?
    ) => {{
        let root_path = $root.path();
        let secret = $crate::test_suites::fixtures::fixture_secret_reference(root_path);
        $config_ty {
            schema: ($schema).to_string(),
            event_policy: $crate::test_suites::fixtures::octocat_event_policy(),
            listen_address: "127.0.0.1:19091".parse().unwrap_or_else(|_| unreachable!()),
            webhook_path: ($webhook_path).into(),
            replay_database_path: root_path.join($db_filename),
            $($extra_field: $extra_value,)*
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
            status: $status,
            workflow: $workflow_ty {
                socket_path: root_path.join("lattice.sock"),
                allowed_user_ids: vec![1000],
                transport_limits: ::lattice_workflow_transport::TransportLimits {
                    maximum_frame_bytes: 65536,
                    maximum_log_bytes: 4096,
                    maximum_connections: 64,
                    read_deadline_milliseconds: 500,
                    write_deadline_milliseconds: 500,
                },
                adapter_limits: $crate::test_suites::fixtures::fixture_adapter_limits(),
                policy_id: ($policy_id).into(),
                provider_profile_id: "lattice-v1".into(),
                platform: "linux-x86_64".into(),
                nodes: vec![$node_ty {
                    id: "test".into(),
                    kind: "test".into(),
                    effect_class: $effect_class_test,
                    adapter_kind: "local".into(),
                    operation_identity: $crate::test_suites::fixtures::repeat_content_id('b')
                        .as_str()
                        .into(),
                }],
                edges: Vec::new(),
                controls: $crate::test_suites::fixtures::fixture_workflow_controls(),
                bounds: $crate::test_suites::fixtures::fixture_workflow_bounds(),
            },
            non_claims: ($non_claims).map(str::to_string).to_vec(),
        }
    }};
}
