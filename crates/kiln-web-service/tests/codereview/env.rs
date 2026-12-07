use std::os::unix::fs::PermissionsExt as _;

pub(crate) type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) const ALICE: &str = "local:author";
pub(crate) const BOB: &str = "local:reviewer";
pub(crate) const CAROL: &str = "local:submitter";
pub(crate) const MAIN: &str = "refs/heads/main";
pub(crate) const RELEASE: &str = "refs/heads/release";

pub(crate) struct Fixture {
    pub(crate) temp: tempfile::TempDir,
    pub(crate) profile: kiln_web_service::code_review::Profile,
    pub(crate) base: String,
    pub(crate) first: String,
    pub(crate) second: String,
}

impl Fixture {
    pub(crate) fn new() -> TestResult<Self> {
        let temp = tempfile::tempdir()?;
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700))?;
        let path = temp.path().join("review.git");
        let repository = git2::Repository::init_bare(&path)?;
        let base = commit(&repository, None, "base", &[("file.txt", "one\ntwo\n")])?;
        let first = commit(
            &repository,
            Some(base),
            "first",
            &[("file.txt", "one\nchanged\n")],
        )?;
        let second = commit(
            &repository,
            Some(first),
            "second",
            &[("file.txt", "one\nchanged again\n")],
        )?;
        repository.reference(MAIN, base, false, "fixture")?;
        repository.reference(RELEASE, base, false, "fixture")?;
        let canonical = path.canonicalize()?;
        let text = canonical.to_str().ok_or("non-UTF8 fixture")?;
        let repository_id = kiln_codec::identity_from_bytes(text.as_bytes())?
            .as_str()
            .to_owned();
        let profile = build_profile(temp.path(), path, repository_id);
        Ok(Self {
            temp,
            profile,
            base: base.to_string(),
            first: first.to_string(),
            second: second.to_string(),
        })
    }

    pub(crate) fn workspace(&self) -> TestResult<kiln_web_service::code_review::Workspace> {
        Ok(kiln_web_service::code_review::Workspace::new(Some(
            self.profile.clone(),
        ))?)
    }

    pub(crate) fn ci(
        &self,
        revision: &str,
        ordinal: u64,
        is_success: bool,
    ) -> kiln_review_core::change_review::CiFact {
        kiln_review_core::change_review::CiFact {
            project: self.profile.project.clone(),
            repository: self.profile.provider.repository_id.clone(),
            revision: revision.into(),
            run_id: format!("run-{ordinal}"),
            ordinal,
            success: is_success,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,
            checks: Vec::new(),
        }
    }

    pub(crate) fn target(&self, target: &str) -> TestResult<String> {
        Ok(
            git2::Repository::open_bare(&self.profile.provider.repository_path)?
                .find_reference(target)?
                .target()
                .ok_or("target not direct")?
                .to_string(),
        )
    }
}

fn build_profile(
    root: &std::path::Path,
    repository_path: std::path::PathBuf,
    repository_id: String,
) -> kiln_web_service::code_review::Profile {
    kiln_web_service::code_review::Profile {
        schema: "kiln.code-review-profile.v1".into(),
        database: root.join("review.sqlite"),
        project: "project".into(),
        provider: kiln_adapter_git::change_review::LocalGitReviewProfile {
            repository_id,
            repository_path,
            target_refs: vec![MAIN.into(), RELEASE.into()],
            capabilities: vec![
                kiln_provider_api::change_review::ReviewCapability::Inspect,
                kiln_provider_api::change_review::ReviewCapability::Compare,
                kiln_provider_api::change_review::ReviewCapability::Register,
                kiln_provider_api::change_review::ReviewCapability::Submit,
                kiln_provider_api::change_review::ReviewCapability::Rebase,
                kiln_provider_api::change_review::ReviewCapability::Revert,
                kiln_provider_api::change_review::ReviewCapability::CherryPick,
            ],
        },
        policy: kiln_review_core::change_review::Policy {
            id: "review-policy".into(),
            eligible_reviewers: std::collections::BTreeSet::from([BOB.into()]),
            submitters: std::collections::BTreeSet::from([CAROL.into()]),
            minimum_approvals: 1,
            require_ci: true,
            ownership: kiln_review_core::change_review::OwnershipPolicy {
                teams: std::collections::BTreeMap::new(),
                rules: Vec::new(),
                classes: Vec::new(),
                dependents: std::collections::BTreeMap::new(),
            },
            optional_ci: Vec::new(),
            agent_votes: kiln_review_core::change_review::AgentVotes::Advisory,
            required_checks: Vec::new(),
        },
        read_principals: vec![ALICE.into(), BOB.into(), CAROL.into()],
        write_principals: vec![ALICE.into(), BOB.into(), CAROL.into()],
        signature_name: "Review service".into(),
        signature_email: "review@example.invalid".into(),
        intake: None,
        delivery: None,
        queue: None,
        review: None,
        agent_principals: Vec::new(),
        agent_metadata: std::collections::BTreeMap::new(),
        session_traces: false,
    }
}

pub(crate) fn commit(
    repository: &git2::Repository,
    parent: Option<git2::Oid>,
    message: &str,
    files: &[(&str, &str)],
) -> TestResult<git2::Oid> {
    let mut builder = repository.treebuilder(None)?;
    for (path, content) in files {
        builder.insert(*path, repository.blob(content.as_bytes())?, 0o100644)?;
    }
    let tree = repository.find_tree(builder.write()?)?;
    let signature = git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let parent = parent.map(|id| repository.find_commit(id)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repository.commit(None, &signature, &signature, message, &tree, &parents)?)
}

/// Service projects sharing the review repository: the primary project and
/// `docs` (declares a dependency on file.txt) are affected by the fixture's
/// first revision; `lib` is skipped.
pub(crate) fn monorepo_service(
    fixture: &Fixture,
) -> TestResult<kiln_web_service::profile::ServiceProfile> {
    let root = fixture.temp.path();
    let repository = &fixture.profile.provider.repository_path;
    let project = |id: &str, scope: serde_json::Value| {
        serde_json::json!({
            "id": id,
            "label": format!("Project {id}"),
            "repository_path": repository,
            "reference": MAIN,
            "admitted_references": [RELEASE],
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": root.join(format!("{id}.sock")),
                "allowed_user_ids": [0],
                "transport_limits": {"maximum_frame_bytes": 1_048_576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1_048_576, "maximum_response_bytes": 1_048_576},
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "a".repeat(64)}],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
            },
            "scope": scope
        })
    };
    Ok(serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "review-monorepo",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {"certificate_path": root.join("cert.pem"), "private_key_path": root.join("key.pem"), "min_version": "TLS1.3"},
        "operator_token_file": root.join("operator.token"),
        "worker_token_file": root.join("worker.token"),
        "state_directory": root.join("state"),
        "projects": [
            project("project", serde_json::json!({"root": "", "include": ["file.txt"]})),
            project("lib", serde_json::json!({"root": "", "include": ["lib.txt"]})),
            project("docs", serde_json::json!({"root": "", "include": ["docs.txt"], "depends_on": ["file.txt"]})),
        ],
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1_048_576, "max_header_bytes": 4096,
            "max_connections": 4, "timeout_seconds": 2, "poll_interval_ms": 10,
            "max_projects": 4, "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2,
            "max_run_artifact_bytes": 2048, "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096, "max_requests": 32, "max_events_per_run": 8, "max_state_bytes": 1_048_576
        }
    }))?)
}

pub(crate) fn ci_projects(detail: &serde_json::Value) -> TestResult<Vec<serde_json::Value>> {
    Ok(super::rpc::field(detail, "/checklist/items")?
        .as_array()
        .ok_or("items")?
        .iter()
        .find(|item| item.get("key") == Some(&serde_json::json!("ci")))
        .ok_or("ci item")?
        .get("ci_projects")
        .and_then(serde_json::Value::as_array)
        .ok_or("ci_projects")?
        .clone())
}
