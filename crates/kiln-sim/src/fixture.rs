//! Shared deterministic fixture helpers for `kiln-sim` library and benchmark binaries.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use kiln_ci_core::provider::CapabilityProfile;
use kiln_ci_core::workflow::{WorkflowLogChunk, WorkflowLogReadRequest, WorkflowLogReference};
use kiln_fleet_core::claims::FleetAgent;
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult, WorkflowPort};
use kiln_types::ExternalRef;
use kiln_web_service::engine::Engine;
use kiln_web_service::profile::ServiceProfile;

use crate::rng::SimRng;

/// Parameterization for deterministic Git + `ServiceProfile` engine fixtures.
#[derive(Clone, Copy, Debug)]
pub struct EngineFixtureSpec<'a> {
    pub source_contents: &'a [u8],
    pub git_author_name: &'a str,
    pub git_author_email: &'a str,
    pub git_commit_message: &'a str,
    pub service_id: &'a str,
    pub project_id: &'a str,
    pub project_label: &'a str,
    pub max_log_references: usize,
    pub max_log_read_bytes: usize,
    pub max_total_log_bytes: usize,
    pub max_request_bytes: usize,
    pub max_runs: usize,
    pub max_state_bytes: usize,
}

/// Construct a `PortFailure::Infrastructure` with the given code and message.
#[must_use]
pub fn port_infra_failure(code: &str, message: impl Into<String>) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_owned(),
        message: message.into(),
    })
}

/// Select one of three deterministic simulated `FleetAgent` identities using `session_prefix`.
#[must_use]
pub fn pick_sim_agent(rng: &mut SimRng, session_prefix: &str) -> FleetAgent {
    match rng.next_usize(3) {
        0 => FleetAgent {
            tool: String::from("omp"),
            host: String::from("britton-desktop"),
            session: format!("{session_prefix}-1"),
        },
        1 => FleetAgent {
            tool: String::from("codex"),
            host: String::from("aspen1"),
            session: format!("{session_prefix}-2"),
        },
        _ => FleetAgent {
            tool: String::from("antigravity"),
            host: String::from("aspen2"),
            session: format!("{session_prefix}-3"),
        },
    }
}

/// Initialize a deterministic single-commit Git repository and corresponding `ServiceProfile`.
///
/// # Errors
/// Returns an error string if repository initialization, commit creation, or profile decoding fails.
pub fn init_engine_fixture(
    root: &Path,
    spec: &EngineFixtureSpec<'_>,
) -> Result<(ServiceProfile, String), String> {
    let repository_path = root.join("repository");
    let repository = git2::Repository::init(&repository_path)
        .map_err(|err| format!("git init fixture repo failed: {err}"))?;
    std::fs::write(repository_path.join("source.txt"), spec.source_contents)
        .map_err(|err| format!("write fixture source failed: {err}"))?;
    let mut index = repository
        .index()
        .map_err(|err| format!("git index failed: {err}"))?;
    index
        .add_path(Path::new("source.txt"))
        .map_err(|err| format!("git add_path failed: {err}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|err| format!("git write_tree failed: {err}"))?;
    let tree = repository
        .find_tree(tree_id)
        .map_err(|err| format!("git find_tree failed: {err}"))?;
    let fixed_time = git2::Time::new(1_800_000_000, 0);
    let signature = git2::Signature::new(spec.git_author_name, spec.git_author_email, &fixed_time)
        .map_err(|err| format!("git signature failed: {err}"))?;
    let revision = repository
        .commit(
            Some("refs/heads/main"),
            &signature,
            &signature,
            spec.git_commit_message,
            &tree,
            &[],
        )
        .map_err(|err| format!("git commit failed: {err}"))?;

    let profile_val = serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": spec.service_id,
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("engine-state"),
        "projects": [{
            "id": spec.project_id,
            "label": spec.project_label,
            "repository_path": repository_path,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32,
                "max_path_bytes": 1024,
                "max_file_bytes": 4096,
                "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [1000],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576,
                    "maximum_log_bytes": 65536,
                    "maximum_connections": 4,
                    "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576,
                    "maximum_response_bytes": 1_048_576
                },
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job",
                    "kind": "test",
                    "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {
                    "max_nodes": 8,
                    "max_edges": 16,
                    "max_log_references": spec.max_log_references,
                    "max_log_read_bytes": spec.max_log_read_bytes,
                    "max_total_log_bytes": spec.max_total_log_bytes
                }
            }
        }],
        "bounds": {
            "max_request_bytes": spec.max_request_bytes,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": spec.max_runs,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": spec.max_log_read_bytes,
            "max_requests": 64,
            "max_events_per_run": 8,
            "max_state_bytes": spec.max_state_bytes
        }
    });
    let profile: ServiceProfile = serde_json::from_value(profile_val)
        .map_err(|err| format!("service profile decode failed: {err}"))?;
    Ok((profile, revision.to_string()))
}

/// Open an [`Engine`] for a single-project fixture [`ServiceProfile`] using a caller-provided port.
///
/// # Errors
/// Returns an error string if the profile has no project or engine opening fails.
pub fn open_single_project_engine(
    profile: &ServiceProfile,
    make_port: impl FnOnce(CapabilityProfile) -> Box<dyn WorkflowPort + Send>,
) -> Result<Engine, String> {
    let project = profile
        .projects
        .first()
        .ok_or_else(|| String::from("service profile missing fixture project"))?;
    let capability = project.execution_capabilities(profile.bounds.max_runs)?;
    let mut ports: BTreeMap<String, Box<dyn WorkflowPort + Send>> = BTreeMap::new();
    ports.insert(project.id.clone(), make_port(capability));
    Engine::open_with_ports(profile.clone(), ports)
}

/// Construct an [`ExternalRef`] mapping validation errors to an infrastructure [`PortFailure`].
///
/// # Errors
/// Returns [`PortFailure::Infrastructure`] with `err_code` when the reference is invalid.
pub fn port_external_ref(
    provider: &str,
    kind: &str,
    id: &str,
    err_code: &str,
) -> PortResult<ExternalRef> {
    ExternalRef::new(provider, kind, id)
        .map_err(|error| port_infra_failure(err_code, format!("{error:?}")))
}

/// Build an empty retained [`WorkflowLogChunk`] for deterministic fixture ports.
///
/// # Errors
/// Returns [`PortFailure::Infrastructure`] if constructing the diagnostic external reference fails.
pub fn empty_log_chunk(
    request: &WorkflowLogReadRequest,
    provider: &str,
    kind: &str,
    id: &str,
    err_code: &str,
) -> PortResult<WorkflowLogChunk> {
    Ok(WorkflowLogChunk {
        reference: WorkflowLogReference {
            node_id: request.node_id.clone(),
            stream: request.stream,
            reference: port_external_ref(provider, kind, id, err_code)?,
            cursor: request.cursor,
            bytes: 0,
            truncated: false,
            gap_before: false,
            retained: true,
        },
        bytes: Vec::new(),
    })
}

/// View of a simulation invariant violation for uniform [`fmt::Display`] formatting.
pub(crate) struct InvariantViolationView<'a> {
    pub(crate) label: &'a str,
    pub(crate) invariant: &'a dyn fmt::Display,
    pub(crate) step: usize,
    pub(crate) seed: u64,
    pub(crate) now_ms: u64,
    pub(crate) replay_token: &'a str,
    pub(crate) detail: &'a str,
}

/// Format a simulation invariant violation with replay coordinates.
///
/// # Errors
/// Propagates formatting errors from `f`.
pub(crate) fn fmt_invariant_violation(
    f: &mut fmt::Formatter<'_>,
    view: &InvariantViolationView<'_>,
) -> fmt::Result {
    write!(
        f,
        "{} {} violated at step {} (seed={:#x}, now_ms={}, {}): {}",
        view.label,
        view.invariant,
        view.step,
        view.seed,
        view.now_ms,
        view.replay_token,
        view.detail
    )
}

macro_rules! impl_invariant_violation_display {
    ($ty:ty, $label:literal) => {
        impl std::fmt::Display for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                crate::fixture::fmt_invariant_violation(
                    f,
                    &crate::fixture::InvariantViolationView {
                        label: $label,
                        invariant: &self.invariant,
                        step: self.step,
                        seed: self.seed,
                        now_ms: self.now_ms,
                        replay_token: &self.replay_token(),
                        detail: &self.detail,
                    },
                )
            }
        }
    };
}
pub(crate) use impl_invariant_violation_display;
