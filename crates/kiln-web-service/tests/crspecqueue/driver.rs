pub(super) struct Harness {
    pub(super) fixture: super::env::Fixture,
    pub(super) workspace: kiln_web_service::code_review::Workspace,
    pub(super) engine: kiln_web_service::engine::Engine,
    pub(super) backend: std::sync::Arc<parking_lot::Mutex<super::mock::Backend>>,
    pub(super) changes: Vec<String>,
    pub(super) now_ms: i64,
}

impl Harness {
    pub(super) fn new(queue: serde_json::Value, count: usize) -> super::env::TestResult<Self> {
        let fixture = super::env::Fixture::new(queue, true)?;
        let workspace =
            kiln_web_service::code_review::Workspace::new(Some(fixture.review.clone()))?;
        let backend = std::sync::Arc::new(parking_lot::Mutex::new(super::mock::Backend::new()));
        let mut engine = fixture.engine(backend.clone())?;
        super::env::accepted(engine.api(
            "POST",
            "/api/projects",
            &serde_json::to_vec(
                &serde_json::json!({"project_id": "fixture", "request_id": "enroll"}),
            )?,
            kiln_web_service::engine::Role::Operator,
        )?)?;
        let mut harness = Self {
            fixture,
            workspace,
            engine,
            backend,
            changes: Vec::with_capacity(count),
            now_ms: 1000,
        };
        for index in 0..count {
            let source = harness.fixture.sources.get(index).ok_or("source")?.clone();
            let created = super::env::accepted(harness.post(
                super::env::AUTHOR,
                &serde_json::json!({
                    "request_id": format!("create-{index}"),
                    "change_id": null,
                    "expected_version": null,
                    "action": {
                        "type": "create",
                        "commit": source,
                        "target_ref": super::env::MAIN,
                        "title": format!("Queued {index}"),
                        "description": "Exact integration",
                        "wip": false
                    }
                }),
            )?)?;
            harness
                .changes
                .push(super::env::text(&created, "/change/id")?);
            super::env::accepted(harness.action(
                index,
                super::env::AUTHOR,
                "assign-reviewer",
                serde_json::json!({"type": "set_reviewer", "principal": super::env::REVIEWER, "role": "reviewer"}),
            )?)?;
            super::env::accepted(harness.action(
                index,
                super::env::REVIEWER,
                "approve",
                serde_json::json!({"type": "vote", "value": "approve"}),
            )?)?;
        }
        Ok(harness)
    }

    pub(super) fn restart(self) -> super::env::TestResult<Self> {
        let Self {
            fixture,
            workspace,
            engine,
            backend,
            changes,
            now_ms,
        } = self;
        drop(workspace);
        drop(engine);
        let workspace =
            kiln_web_service::code_review::Workspace::new(Some(fixture.review.clone()))?;
        let mut engine = fixture.engine(backend.clone())?;
        let _notifications = engine.poll()?;
        Ok(Self {
            fixture,
            workspace,
            engine,
            backend,
            changes,
            now_ms,
        })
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

    pub(super) fn detail(&self, index: usize) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(self.workspace.response(
            "GET",
            &format!(
                "/api/code-review/changes/{}",
                self.changes.get(index).ok_or("change")?
            ),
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
        index: usize,
        actor: &str,
        request: &str,
        action: serde_json::Value,
    ) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
        let detail = self.detail(index)?;
        let command = serde_json::json!({
            "request_id": format!("{request}-{index}"),
            "change_id": self.changes.get(index),
            "expected_version": super::env::field(&detail, "/change/version")?,
            "action": action
        });
        self.post(actor, &command)
    }

    pub(super) fn enqueue_all(&mut self) -> super::env::TestResult {
        let target = self.fixture.target.clone();
        for index in 0..self.changes.len() {
            super::env::accepted(self.action(
                index,
                super::env::SUBMITTER,
                "enqueue",
                serde_json::json!({"type": "enqueue", "expected_target": target}),
            )?)?;
        }
        Ok(())
    }

    pub(super) fn tick(&mut self) -> super::env::TestResult {
        self.now_ms += 1000;
        self.workspace
            .advance_queue(&mut self.engine, self.now_ms)?;
        Ok(())
    }

    pub(super) fn queue(
        &self,
        index: usize,
        path: &str,
    ) -> super::env::TestResult<serde_json::Value> {
        Ok(super::env::field(&self.detail(index)?, &format!("/queue{path}"))?.clone())
    }

    pub(super) fn candidate(&self, index: usize) -> super::env::TestResult<String> {
        super::env::text(&self.detail(index)?, "/queue/candidate_commit")
    }

    pub(super) fn run_id(&self, index: usize) -> super::env::TestResult<String> {
        super::env::text(&self.detail(index)?, "/queue/ci_run")
    }

    pub(super) fn status(&self, index: usize) -> super::env::TestResult<String> {
        super::env::text(&self.detail(index)?, "/queue/status")
    }

    pub(super) fn run(&mut self, id: &str) -> super::env::TestResult<serde_json::Value> {
        super::env::accepted(self.engine.api(
            "GET",
            &format!("/api/runs/{id}"),
            &[],
            kiln_web_service::engine::Role::Operator,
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

    /// First parent and source parent of an exact merge candidate.
    pub(super) fn parents(&self, candidate: &str) -> super::env::TestResult<(String, String)> {
        let repo = self.fixture.repository()?;
        let selected = repo.find_commit(git2::Oid::from_str(candidate)?)?;
        assert_eq!(selected.parent_count(), 2);
        Ok((
            selected.parent_id(0)?.to_string(),
            selected.parent_id(1)?.to_string(),
        ))
    }

    pub(super) fn source(&self, index: usize) -> super::env::TestResult<String> {
        Ok(self.fixture.sources.get(index).ok_or("source")?.clone())
    }
}
