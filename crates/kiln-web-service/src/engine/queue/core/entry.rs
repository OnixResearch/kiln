pub(super) struct IdentityInput<'a> {
    pub(super) service_id: &'a str,
    pub(super) request_id: &'a str,
    pub(super) source: &'a kiln_core::source::SourceResolution,
    pub(super) pipeline: &'a kiln_core::types::ContentId,
    pub(super) parent: &'a Option<String>,
    pub(super) selected: &'a [String],
    pub(super) project_id: &'a str,
    pub(super) scope: &'a Option<crate::monorepo::RunScope>,
    pub(super) runbook: &'a Option<crate::runbooks::RunbookRunBinding>,
}

pub(super) struct BaseRecord {
    pub(super) id: String,
    pub(super) ordinal: u64,
    pub(super) project_id: String,
    pub(super) pipeline_identity: kiln_core::types::ContentId,
    pub(super) source: kiln_core::source::SourceResolution,
    pub(super) requested_reference: Option<String>,
    pub(super) requested_pull_request: Option<u64>,
    pub(super) requested_trigger: Option<String>,
    pub(super) dirty_snapshot: Option<crate::snapshot::SnapshotProvenance>,
    pub(super) affected: Option<crate::monorepo::RunAffected>,
    pub(super) scope: Option<crate::monorepo::RunScope>,
    pub(super) plan: kiln_core::workflow::WorkflowEffectPlan,
    pub(super) parent_run_id: Option<String>,
    pub(super) auto_retry: Option<u32>,
    pub(super) selected_nodes: Vec<String>,
    pub(super) runbook: Option<crate::runbooks::RunbookRunBinding>,
    pub(super) fanout_run_id: Option<String>,
}

pub(super) fn compute_run_identity(
    input: &IdentityInput<'_>,
) -> Result<kiln_core::types::ContentId, String> {
    // r[impl kiln.monorepo.gating]
    // A scoped project's scope identity (and so its project) enters the run
    // and candidate identity; a changed scope never reuses older results.
    match (input.scope, input.runbook) {
        (None, None) => crate::engine::identity(&(
            input.service_id,
            input.request_id,
            input.source,
            input.pipeline,
            input.parent,
            input.selected,
        )),
        (Some(scope), None) => crate::engine::identity(&(
            input.service_id,
            input.request_id,
            input.source,
            input.pipeline,
            input.parent,
            input.selected,
            input.project_id,
            &scope.identity,
        )),
        (None, Some(rb)) => crate::engine::identity(&(
            input.service_id,
            input.request_id,
            input.source,
            input.pipeline,
            input.parent,
            input.selected,
            rb,
        )),
        (Some(scope), Some(rb)) => crate::engine::identity(&(
            input.service_id,
            input.request_id,
            input.source,
            input.pipeline,
            input.parent,
            input.selected,
            input.project_id,
            &scope.identity,
            rb,
        )),
    }
}

pub(super) fn build_workflow_context(
    source: &kiln_core::source::SourceResolution,
) -> Result<kiln_core::workflow::WorkflowSourceContext, String> {
    Ok(kiln_core::workflow::WorkflowSourceContext {
        provider: kiln_core::types::Alias::new("git").map_err(|_| "git alias invalid")?,
        repository: source.repository.clone(),
        revision: kiln_core::types::ExternalRef::new(
            "git",
            "revision",
            source.exact_revision.native_id.as_str(),
        )
        .map_err(|_| "source revision invalid")?,
    })
}

pub(super) fn new_run_record(base: BaseRecord) -> Result<crate::engine::model::RunRecord, String> {
    Ok(crate::engine::model::RunRecord {
        id: base.id,
        ordinal: base.ordinal,
        project_id: base.project_id,
        pipeline_identity: base.pipeline_identity,
        source: base.source,
        requested_reference: base.requested_reference,
        requested_pull_request: base.requested_pull_request,
        requested_trigger: base.requested_trigger,
        dirty_snapshot: base.dirty_snapshot,
        affected: base.affected,
        scope: base.scope,
        step_telemetry: Vec::new(),
        plan: base.plan,
        events: Vec::new(),
        event_recorded_at_ms: Vec::new(),
        phase: "queued".into(),
        observation: None,
        error_code: None,
        superseded_by: None,
        superseded_revision: None,
        artifacts: Vec::new(),
        logs: Vec::new(),
        created_at_ms: Some(crate::engine::host_time_ms()?),
        started_at_ms: None,
        completed_at_ms: None,
        parent_run_id: base.parent_run_id,
        auto_retry: base.auto_retry,
        selected_nodes: base.selected_nodes,
        node_timing: std::collections::BTreeMap::new(),
        reports: Vec::new(),
        untrusted: None,
        implementation_verification: None,
        preview_build: None,
        runbook: base.runbook,
        fanout_run_id: base.fanout_run_id,
        state: kiln_core::domain::State {
            revision: 0,
            runs: std::collections::BTreeMap::new(),
            attempts: std::collections::BTreeMap::new(),
            holds: std::collections::BTreeSet::new(),
            seen_commands: std::collections::BTreeSet::new(),
        },
    })
}

impl crate::engine::Engine {
    pub(crate) fn enqueue_fanout_child(
        &mut self,
        project: &crate::profile::ProjectProfile,
        fanout_id: &str,
        child_index: u16,
        source: kiln_core::source::SourceResolution,
        binding: crate::runbooks::RunbookRunBinding,
    ) -> Result<String, String> {
        if self.state.runs.len() >= self.profile.bounds.max_runs {
            return Err("run_retention".into());
        }
        let pipeline = crate::engine::identity(&project.workflow)?;
        let scope = crate::monorepo::run_scope(project)?;
        let affected = crate::monorepo::manual_affected(project)?;
        let run_identity = crate::engine::identity(&(
            "kiln.fanout-child-run.v1",
            &self.profile.service_id,
            fanout_id,
            child_index,
            &source,
            &pipeline,
            &project.id,
            &scope.as_ref().map(|s| &s.identity),
            &binding,
        ))?;
        let id = format!("web-run-{}", run_identity.as_str());
        let context = build_workflow_context(&source)?;
        let plan =
            crate::engine::model::workflow_plan(project, &run_identity, &pipeline, Some(context))?;
        project.admit_execution_plan(&plan, self.profile.bounds.max_runs)?;
        let mut record = new_run_record(BaseRecord {
            id: id.clone(),
            ordinal: self.state.version,
            project_id: project.id.clone(),
            pipeline_identity: pipeline,
            source,
            requested_reference: Some(binding.target.clone()),
            requested_pull_request: None,
            requested_trigger: None,
            dirty_snapshot: None,
            affected,
            scope,
            plan: plan.clone(),
            parent_run_id: None,
            auto_retry: None,
            selected_nodes: Vec::new(),
            runbook: Some(binding),
            fanout_run_id: Some(fanout_id.to_owned()),
        })?;
        record.apply(kiln_core::domain::Command::StartRun {
            run_id: kiln_core::types::RunId::new(id.clone()).map_err(|_| "run identity invalid")?,
            attempt_id: plan.attempt_id.clone(),
            provider_profile: plan.provider_profile.clone(),
            effect_id: plan.effect_id.clone(),
        })?;
        self.state.runs.insert(id.clone(), record);
        Ok(id)
    }
}
