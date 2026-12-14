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
        request_identity: $request_identity:path $(,)?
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
    };
}
