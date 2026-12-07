/// Three projects on the review repository: the primary `fixture` (source.txt)
/// and `docs` (declares source.txt) are affected by the reviewed source;
/// `other` (other.txt) is skipped.
pub(super) struct Monorepo {
    pub(super) fixture: super::env::Fixture,
    pub(super) service: kiln_web_service::profile::ServiceProfile,
    pub(super) workspace: kiln_web_service::code_review::Workspace,
    pub(super) engine: kiln_web_service::engine::Engine,
    pub(super) backends: std::collections::BTreeMap<
        String,
        std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>,
    >,
    pub(super) change_id: String,
    pub(super) now_ms: i64,
}

fn build_monorepo_service(
    fixture: &super::env::Fixture,
) -> super::env::TestResult<kiln_web_service::profile::ServiceProfile> {
    let mut service = serde_json::to_value(&fixture.service)?;
    let template = super::env::field(&service, "/projects/0")?.clone();
    let project =
        |id: &str, scope: serde_json::Value| -> super::env::TestResult<serde_json::Value> {
            let mut entry = template.clone();
            let object = entry.as_object_mut().ok_or("project")?;
            object.insert("id".into(), serde_json::json!(id));
            object.insert("label".into(), serde_json::json!(format!("Project {id}")));
            object.insert("scope".into(), scope);
            Ok(entry)
        };
    let projects = serde_json::json!([
        project(
            "fixture",
            serde_json::json!({"root": "", "include": ["source.txt"]})
        )?,
        project(
            "docs",
            serde_json::json!({"root": "", "include": ["docs.txt"], "depends_on": ["source.txt"]})
        )?,
        project(
            "other",
            serde_json::json!({"root": "", "include": ["other.txt"]})
        )?,
    ]);
    let object = service.as_object_mut().ok_or("service")?;
    object.insert("projects".into(), projects);
    let bounds = object
        .get_mut("bounds")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("bounds")?;
    bounds.insert("max_projects".into(), serde_json::json!(4));
    bounds.insert("max_runs".into(), serde_json::json!(16));
    let profile: kiln_web_service::profile::ServiceProfile = serde_json::from_value(service)?;
    profile.admit()?;
    Ok(profile)
}

type BackendMap =
    std::collections::BTreeMap<String, std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>>;

fn open_monorepo_engine(
    service: &kiln_web_service::profile::ServiceProfile,
) -> super::env::TestResult<(kiln_web_service::engine::Engine, BackendMap)> {
    let backends: BackendMap = service
        .projects
        .iter()
        .map(|project| {
            let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::mock::Backend::new()));
            (project.id.clone(), backend)
        })
        .collect();
    let ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>> =
        service
            .projects
            .iter()
            .map(|project| {
                let backend = backends
                    .get(&project.id)
                    .ok_or("missing project backend")?
                    .clone();
                let port: Box<dyn kiln_provider_api::WorkflowPort + Send> =
                    Box::new(super::mock::Port {
                        profile: project.lattice(service.bounds.max_runs)?.provider,
                        backend,
                    });
                Ok((project.id.clone(), port))
            })
            .collect::<super::env::TestResult<_>>()?;
    let mut engine = kiln_web_service::engine::Engine::open_with_ports(service.clone(), ports)?;
    for id in ["fixture", "docs", "other"] {
        super::env::accepted(super::env::engine_api(
            &mut engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": id, "request_id": format!("enroll-{id}")}),
        )?)?;
    }
    Ok((engine, backends))
}

impl Monorepo {
    pub(super) fn new() -> super::env::TestResult<Self> {
        let fixture = super::env::Fixture::new()?;
        let service = build_monorepo_service(&fixture)?;
        let workspace = kiln_web_service::code_review::Workspace::for_service(
            Some(fixture.review.clone()),
            &service,
        )?;
        let (engine, backends) = open_monorepo_engine(&service)?;
        let mut harness = Self {
            fixture,
            service,
            workspace,
            engine,
            backends,
            change_id: String::new(),
            now_ms: 1000,
        };
        let created = super::env::accepted(harness.post(
            super::env::AUTHOR,
            &serde_json::json!({
                "request_id": "create",
                "change_id": null,
                "expected_version": null,
                "action": {
                    "type": "create",
                    "commit": harness.fixture.source,
                    "target_ref": super::env::MAIN,
                    "title": "Monorepo review",
                    "description": "Exact integration",
                    "wip": false
                }
            }),
        )?)?;
        harness.change_id = super::env::text(&created, "/change/id")?;
        super::env::accepted(harness.action(
            super::env::AUTHOR,
            "assign-reviewer",
            serde_json::json!({"type": "set_reviewer", "principal": super::env::REVIEWER, "role": "reviewer"}),
        )?)?;
        super::env::accepted(harness.action(
            super::env::REVIEWER,
            "approve",
            serde_json::json!({"type": "vote", "value": "approve"}),
        )?)?;
        let target = harness.fixture.target.clone();
        super::env::accepted(harness.action(
            super::env::SUBMITTER,
            "enqueue",
            serde_json::json!({"type": "enqueue", "expected_target": target}),
        )?)?;
        Ok(harness)
    }

    pub(super) fn post(
        &mut self,
        actor: &str,
        request: &serde_json::Value,
    ) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
        self.now_ms += 1000;
        Ok(self.workspace.response(
            "POST",
            "/api/code-review/commands",
            &serde_json::to_vec(request)?,
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Viewer,
                principal: actor,
                now_ms: self.now_ms,
                ci: &[],
            },
        ))
    }

    pub(super) fn detail_with(
        &self,
        ci: &[kiln_review_core::change_review::CiFact],
    ) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(self.workspace.response(
            "GET",
            &format!("/api/code-review/changes/{}", self.change_id),
            &[],
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Viewer,
                principal: super::env::AUTHOR,
                now_ms: self.now_ms,
                ci,
            },
        ))
    }

    pub(super) fn action(
        &mut self,
        actor: &str,
        request: &str,
        action: serde_json::Value,
    ) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
        let detail = self.detail_with(&[])?;
        let command = serde_json::json!({
            "request_id": request,
            "change_id": self.change_id,
            "expected_version": super::env::field(&detail, "/change/version")?,
            "action": action
        });
        self.post(actor, &command)
    }

    pub(super) fn tick(&mut self) -> super::env::TestResult {
        self.now_ms += 1000;
        self.workspace
            .advance_queue(&mut self.engine, self.now_ms)?;
        Ok(())
    }

    pub(super) fn backend(
        &self,
        project: &str,
    ) -> super::env::TestResult<&std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>> {
        Ok(self.backends.get(project).ok_or("backend")?)
    }

    pub(super) fn finish(&mut self, project: &str, is_success: bool) -> super::env::TestResult {
        {
            let mut backend = self.backend(project)?.lock();
            let execution = backend
                .executions
                .values_mut()
                .next()
                .ok_or("project candidate was not dispatched")?;
            execution.sequence += 1;
            execution.succeeded = Some(is_success);
        }
        let _notifications = self.engine.poll()?;
        Ok(())
    }

    pub(super) fn scope(&self, project: &str) -> super::env::TestResult<String> {
        Ok(self
            .service
            .projects
            .iter()
            .find(|p| p.id == project)
            .ok_or("project")?
            .admitted_scope()?
            .ok_or("scope")?
            .identity()
            .as_str()
            .to_owned())
    }

    pub(super) fn run(&mut self, id: &str) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(super::env::engine_api(
            &mut self.engine,
            "GET",
            &format!("/api/runs/{id}"),
            serde_json::Value::Null,
        )?)
    }

    /// Start CI for the constructed candidate; returns (candidate, runs).
    pub(super) fn start(&mut self) -> super::env::TestResult<(String, Vec<String>)> {
        self.tick()?;
        self.tick()?;
        let detail = self.detail_with(&[])?;
        let candidate = super::env::text(&detail, "/queue/candidate_commit")?;
        let runs = super::env::field(&detail, "/queue/ci_runs")?
            .as_array()
            .ok_or("ci_runs")?
            .iter()
            .map(|run| run.as_str().map(str::to_owned).ok_or("run id"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok((candidate, runs))
    }
}

pub(super) fn row<'a>(
    detail: &'a serde_json::Value,
    project: &str,
) -> super::env::TestResult<&'a serde_json::Value> {
    Ok(super::env::field(detail, "/checklist/items")?
        .as_array()
        .ok_or("items")?
        .iter()
        .find(|item| item.get("key") == Some(&serde_json::json!("ci")))
        .and_then(|item| item.get("ci_projects"))
        .and_then(serde_json::Value::as_array)
        .ok_or("ci_projects")?
        .iter()
        .find(|entry| entry.get("project_id") == Some(&serde_json::json!(project)))
        .ok_or("project row")?)
}
