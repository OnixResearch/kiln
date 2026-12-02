use std::os::unix::fs::PermissionsExt;

pub(super) struct Arm<'a> {
    pub(super) load: &'a kiln_web_service::code_review::queue_wait::Load,
    pub(super) _root: tempfile::TempDir,
    pub(super) repository_path: std::path::PathBuf,
    pub(super) workspace: kiln_web_service::code_review::Workspace,
    pub(super) engine: kiln_web_service::engine::Engine,
    pub(super) backend: std::sync::Arc<parking_lot::Mutex<super::port::Backend>>,
    pub(super) changes: Vec<String>,
    pub(super) observed: Vec<kiln_web_service::code_review::queue_wait::Observed>,
    pub(super) setup_ms: i64,
}

fn commit(
    repo: &git2::Repository,
    parent: Option<git2::Oid>,
    message: &str,
    files: &[(&str, &str)],
) -> super::Result<git2::Oid> {
    let mut builder = repo.treebuilder(None)?;
    for (path, text) in files {
        builder.insert(*path, repo.blob(text.as_bytes())?, 0o100644)?;
    }
    let tree = repo.find_tree(builder.write()?)?;
    let signature = git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(1_700_000_000, 0),
    )?;
    let parent = parent.map(|id| repo.find_commit(id)).transpose()?;
    let parents: Vec<_> = parent.iter().collect();
    Ok(repo.commit(None, &signature, &signature, message, &tree, &parents)?)
}

fn empty_observed(
    candidate: String,
    source_commit: String,
) -> kiln_web_service::code_review::queue_wait::Observed {
    kiln_web_service::code_review::queue_wait::Observed {
        candidate,
        source_commit,
        change: None,
        arrival_ms: 0,
        refusal: None,
        enqueue_ms: None,
        start_ms: None,
        ci_requested_ms: None,
        ci_dispatches_ms: Vec::new(),
        terminal_ms: None,
        withdrawn_ms: None,
        status: None,
        detail: None,
        ci_unknown: false,
        candidate_commits: Vec::new(),
        ci_runs: Vec::new(),
        transitions: Vec::new(),
    }
}

fn init_fixture_repo(
    path: &std::path::Path,
    load: &kiln_web_service::code_review::queue_wait::Load,
) -> super::Result<(Vec<String>, String)> {
    let repo = git2::Repository::init_bare(path)?;
    let base = commit(&repo, None, "base", &[("base.txt", "base\n")])?;
    let mut sources = Vec::with_capacity(load.candidates.len());
    for candidate in &load.candidates {
        let file = format!("{}.txt", candidate.id);
        let source = commit(
            &repo,
            Some(base),
            &candidate.id,
            &[("base.txt", "base\n"), (file.as_str(), "reviewed\n")],
        )?;
        sources.push(source.to_string());
    }
    let target = commit(
        &repo,
        Some(base),
        "target",
        &[("base.txt", "base\n"), ("target.txt", "target\n")],
    )?;
    repo.reference(super::MAIN, target, false, "disposable fixture")?;
    let canonical = path.canonicalize()?;
    let repository_id =
        kiln_codec::identity_from_bytes(canonical.to_str().ok_or("non-UTF8 fixture")?.as_bytes())?
            .as_str()
            .to_owned();
    Ok((sources, repository_id))
}

impl<'a> Arm<'a> {
    pub(super) fn new(
        load: &'a kiln_web_service::code_review::queue_wait::Load,
        mode: &kiln_web_service::code_review::queue_wait::ModeSpec,
    ) -> super::Result<Self> {
        let root = tempfile::tempdir()?;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
        let path = root.path().join("repository.git");
        let (sources, repository_id) = init_fixture_repo(&path, load)?;
        let review = super::profile::build_review(root.path(), &path, &repository_id, load, mode)?;
        let service = super::profile::build_service(root.path(), &path)?;
        let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::port::Backend::new()));
        let capability = service
            .projects
            .first()
            .ok_or("missing project")?
            .lattice(service.bounds.max_runs)?
            .provider;
        let mut ports: std::collections::BTreeMap<
            String,
            Box<dyn kiln_provider_api::WorkflowPort + Send>,
        > = std::collections::BTreeMap::new();
        ports.insert(
            super::PROJECT.into(),
            Box::new(super::port::ScriptedWorkflow {
                profile: capability,
                backend: backend.clone(),
            }),
        );
        let mut engine = kiln_web_service::engine::Engine::open_with_ports(service, ports)?;
        super::accepted(engine.api(
            "POST",
            "/api/projects",
            &serde_json::to_vec(
                &serde_json::json!({"project_id": super::PROJECT, "request_id": "enroll"}),
            )?,
            kiln_web_service::engine::Role::Operator,
        )?)?;
        let workspace = kiln_web_service::code_review::Workspace::new(Some(review))?;
        let observed = load
            .candidates
            .iter()
            .zip(&sources)
            .map(|(candidate, source)| empty_observed(candidate.id.clone(), source.clone()))
            .collect();
        let mut arm = Self {
            load,
            _root: root,
            repository_path: path,
            workspace,
            engine,
            backend,
            changes: Vec::with_capacity(sources.len()),
            observed,
            setup_ms: 0,
        };
        arm.seed_candidates(&sources)?;
        Ok(arm)
    }

    fn seed_candidates(&mut self, sources: &[String]) -> super::Result {
        for (index, (candidate, source)) in self.load.candidates.iter().zip(sources).enumerate() {
            self.setup_ms += super::SETUP_STEP_MS;
            let created = super::accepted(self.post(
                super::AUTHOR,
                self.setup_ms,
                &serde_json::json!({
                    "request_id": format!("create-{index}"),
                    "change_id": null,
                    "expected_version": null,
                    "action": {
                        "type": "create",
                        "commit": source,
                        "target_ref": super::MAIN,
                        "title": format!("Queue wait {}", candidate.id),
                        "description": "Synthetic parallel candidate",
                        "wip": false
                    }
                }),
            )?)?;
            let change = super::text(&created, "/change/id")?;
            self.changes.push(change.clone());
            if let Some(observed) = self.observed.get_mut(index) {
                observed.change = Some(change);
            }
            for (actor, request, action) in [
                (
                    super::AUTHOR,
                    "assign",
                    serde_json::json!({
                        "type": "set_reviewer",
                        "principal": super::REVIEWER,
                        "role": "reviewer"
                    }),
                ),
                (
                    super::REVIEWER,
                    "approve",
                    serde_json::json!({"type": "vote", "value": "approve"}),
                ),
            ] {
                self.setup_ms += super::SETUP_STEP_MS;
                super::accepted(self.command(
                    index,
                    actor,
                    &format!("{request}-{index}"),
                    action,
                    self.setup_ms,
                )?)?;
            }
        }
        if self.setup_ms >= super::EPOCH_MS {
            return Err("setup overlaps the measured clock".into());
        }
        Ok(())
    }
}
