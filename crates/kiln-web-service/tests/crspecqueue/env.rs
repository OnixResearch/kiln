use std::os::unix::fs::PermissionsExt as _;

pub(super) type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) const AUTHOR: &str = "local:author";
pub(super) const REVIEWER: &str = "local:reviewer";
pub(super) const SUBMITTER: &str = "local:submitter";
pub(super) const ADVISOR: &str = "local:advisor";
pub(super) const MAIN: &str = "refs/heads/main";
pub(super) const SOURCES: [&str; 3] = ["first", "second", "third"];

pub(super) fn commit(
    repo: &git2::Repository,
    parent: Option<git2::Oid>,
    message: &str,
    files: &[(&str, &str)],
) -> TestResult<git2::Oid> {
    let mut builder = repo.treebuilder(None)?;
    for (path, body) in files {
        builder.insert(*path, repo.blob(body.as_bytes())?, 0o100644)?;
    }
    let tree = repo.find_tree(builder.write()?)?;
    let sig = git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let parent = parent.map(|id| repo.find_commit(id)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repo.commit(None, &sig, &sig, message, &tree, &parents)?)
}

pub(super) fn accepted(
    response: kiln_web_service::engine::ApiResponse,
) -> TestResult<serde_json::Value> {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    Ok(serde_json::from_slice(&response.body)?)
}

pub(super) fn field<'a>(
    value: &'a serde_json::Value,
    path: &str,
) -> TestResult<&'a serde_json::Value> {
    value
        .pointer(path)
        .ok_or_else(|| format!("missing {path}: {value}").into())
}

pub(super) fn text(value: &serde_json::Value, path: &str) -> TestResult<String> {
    Ok(field(value, path)?.as_str().ok_or("not text")?.to_owned())
}

pub(super) fn window(floor: usize, ceiling: usize) -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.review-queue.v1",
        "max_entries": 100,
        "max_candidate_builds": 16,
        "mode": "speculative",
        "window": {"floor": floor, "ceiling": ceiling, "increase": 1, "decrease": 1}
    })
}

pub(super) fn serial() -> serde_json::Value {
    serde_json::json!({
        "schema": "kiln.review-queue.v1",
        "max_entries": 100,
        "max_candidate_builds": 16
    })
}

pub(super) struct Fixture {
    pub(super) root: tempfile::TempDir,
    pub(super) review: kiln_web_service::code_review::Profile,
    pub(super) service: kiln_web_service::profile::ServiceProfile,
    pub(super) sources: Vec<String>,
    pub(super) target: String,
}

impl Fixture {
    /// `queue` is the exact `kiln.review-queue.v1` JSON under test.
    pub(super) fn new(queue: serde_json::Value, has_speculative_cap: bool) -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        let path = root.path().join("repository.git");
        let repo = git2::Repository::init_bare(&path)?;
        let base = commit(&repo, None, "base", &[("base.txt", "base\n")])?;
        let mut sources = Vec::with_capacity(SOURCES.len());
        for name in SOURCES {
            let file = format!("{name}.txt");
            sources.push(
                commit(
                    &repo,
                    Some(base),
                    name,
                    &[("base.txt", "base\n"), (file.as_str(), "reviewed\n")],
                )?
                .to_string(),
            );
        }
        let target = commit(
            &repo,
            Some(base),
            "target",
            &[("base.txt", "base\n"), ("target.txt", "target\n")],
        )?;
        repo.reference(MAIN, target, false, "disposable fixture")?;
        let canonical = path.canonicalize()?;
        let repository_id = kiln_codec::identity_from_bytes(
            canonical.to_str().ok_or("non-UTF8 fixture")?.as_bytes(),
        )?
        .as_str()
        .to_owned();
        let review = build_review_profile(
            root.path(),
            &path,
            &repository_id,
            queue,
            has_speculative_cap,
        )?;
        let service = build_service_profile(root.path(), &path)?;
        Ok(Self {
            root,
            review,
            service,
            sources,
            target: target.to_string(),
        })
    }

    pub(super) fn repository(&self) -> TestResult<git2::Repository> {
        Ok(git2::Repository::open_bare(
            &self.review.provider.repository_path,
        )?)
    }

    pub(super) fn target(&self) -> TestResult<String> {
        Ok(self.repository()?.refname_to_id(MAIN)?.to_string())
    }

    pub(super) fn operation_requests(&self) -> TestResult<usize> {
        Ok(self
            .repository()?
            .references_glob("refs/kiln/review-operations/*/request")?
            .count())
    }

    pub(super) fn engine(
        &self,
        backend: std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>,
    ) -> TestResult<kiln_web_service::engine::Engine> {
        let capability = self
            .service
            .projects
            .first()
            .ok_or("missing project")?
            .lattice(self.service.bounds.max_runs)?
            .provider;
        let mut ports: std::collections::BTreeMap<
            String,
            Box<dyn kiln_provider_api::WorkflowPort + Send>,
        > = std::collections::BTreeMap::new();
        ports.insert(
            "fixture".into(),
            Box::new(super::mock::Port {
                profile: capability,
                backend,
            }),
        );
        Ok(kiln_web_service::engine::Engine::open_with_ports(
            self.service.clone(),
            ports,
        )?)
    }
}

fn build_review_profile(
    root: &std::path::Path,
    path: &std::path::Path,
    repository_id: &str,
    queue: serde_json::Value,
    has_speculative_cap: bool,
) -> TestResult<kiln_web_service::code_review::Profile> {
    let mut capabilities = Vec::with_capacity(7);
    capabilities.extend([
        "inspect",
        "compare",
        "register",
        "submit",
        "build_integration",
        "apply_suggestions",
    ]);
    if has_speculative_cap {
        capabilities.push("speculative_integration");
    }
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.code-review-profile.v1",
        "database": root.join("review.sqlite"),
        "project": "fixture",
        "provider": {
            "repository_id": repository_id,
            "repository_path": path,
            "target_refs": [MAIN],
            "capabilities": capabilities
        },
        "policy": {
            "id": "queue-review-policy",
            "eligible_reviewers": [REVIEWER],
            "submitters": [SUBMITTER],
            "minimum_approvals": 1,
            "require_ci": true
        },
        "read_principals": [AUTHOR, REVIEWER, SUBMITTER, ADVISOR],
        "write_principals": [AUTHOR, REVIEWER, SUBMITTER],
        "signature_name": "Queue service",
        "signature_email": "queue@example.invalid",
        "queue": queue
    }))?)
}

fn build_service_profile(
    root: &std::path::Path,
    path: &std::path::Path,
) -> TestResult<kiln_web_service::profile::ServiceProfile> {
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "queue-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.join("cert.pem"),
            "private_key_path": root.join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": path,
            "reference": MAIN,
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": root.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {"maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576},
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
            }
        }],
        "bounds": {
            "max_request_bytes": 16384,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": 16,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 256,
            "max_events_per_run": 32,
            "max_state_bytes": 1_048_576
        }
    }))?)
}
