pub(super) struct Harness {
    pub(super) fixture: super::env::Fixture,
    pub(super) workspace: kiln_web_service::code_review::Workspace,
    pub(super) engine: kiln_web_service::engine::Engine,
    pub(super) backend: std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>,
    pub(super) change_id: String,
    pub(super) now_ms: i64,
}

impl Harness {
    pub(super) fn new() -> super::env::TestResult<Self> {
        let fixture = super::env::Fixture::new()?;
        let workspace =
            kiln_web_service::code_review::Workspace::new(Some(fixture.review.clone()))?;
        let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::mock::Backend::new()));
        let mut engine = fixture.engine(backend.clone())?;
        super::env::accepted(super::env::engine_api(
            &mut engine,
            "POST",
            "/api/projects",
            serde_json::json!({"project_id": "fixture", "request_id": "enroll"}),
        )?)?;
        let mut harness = Self {
            fixture,
            workspace,
            engine,
            backend,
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
                    "title": "Queued review",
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

    pub(super) fn detail(&self) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(self.workspace.response(
            "GET",
            &format!("/api/code-review/changes/{}", self.change_id),
            &[],
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Viewer,
                principal: super::env::AUTHOR,
                now_ms: self.now_ms,
                ci: &[],
            },
        ))
    }

    pub(super) fn action(
        &mut self,
        actor: &str,
        request: &str,
        action: serde_json::Value,
    ) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
        let detail = self.detail()?;
        let command = serde_json::json!({
            "request_id": request,
            "change_id": self.change_id,
            "expected_version": super::env::field(&detail, "/change/version")?,
            "action": action
        });
        self.post(actor, &command)
    }

    pub(super) fn enqueue(&mut self) -> super::env::TestResult {
        let target = self.fixture.target.clone();
        super::env::accepted(self.action(
            super::env::SUBMITTER,
            "enqueue",
            serde_json::json!({"type": "enqueue", "expected_target": target}),
        )?)?;
        Ok(())
    }

    pub(super) fn tick(&mut self) -> super::env::TestResult {
        self.now_ms += 1000;
        self.workspace
            .advance_queue(&mut self.engine, self.now_ms)?;
        Ok(())
    }

    pub(super) fn candidate(&self) -> super::env::TestResult<String> {
        super::env::text(&self.detail()?, "/queue/candidate_commit")
    }

    pub(super) fn run_id(&self) -> super::env::TestResult<String> {
        super::env::text(&self.detail()?, "/queue/ci_run")
    }

    pub(super) fn run(&mut self, id: &str) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(super::env::engine_api(
            &mut self.engine,
            "GET",
            &format!("/api/runs/{id}"),
            serde_json::Value::Null,
        )?)
    }

    pub(super) fn finish(&mut self, candidate: &str, is_success: bool) -> super::env::TestResult {
        {
            let mut backend = self.backend.lock();
            let execution = backend
                .executions
                .values_mut()
                .find(|execution| {
                    execution
                        .plan
                        .source
                        .as_ref()
                        .is_some_and(|source| source.revision.native_id.as_str() == candidate)
                })
                .ok_or("candidate was not dispatched")?;
            execution.sequence += 1;
            execution.succeeded = Some(is_success);
        }
        let _notifications = self.engine.poll()?;
        Ok(())
    }

    pub(super) fn assert_merge(&self, candidate: &str, target: &str) -> super::env::TestResult {
        let repo = self.fixture.repository()?;
        let selected = repo.find_commit(git2::Oid::from_str(candidate)?)?;
        assert_eq!(selected.parent_count(), 2);
        assert_eq!(selected.parent_id(0)?.to_string(), target);
        assert_eq!(selected.parent_id(1)?.to_string(), self.fixture.source);
        let tree = selected.tree()?;
        for (path, expected) in [
            ("source.txt", b"reviewed\n".as_slice()),
            ("target.txt", b"target\n".as_slice()),
        ] {
            let entry = tree.get_path(std::path::Path::new(path))?;
            assert_eq!(repo.find_blob(entry.id())?.content(), expected);
        }
        Ok(())
    }
}
