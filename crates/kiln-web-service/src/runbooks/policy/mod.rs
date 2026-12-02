//! Registry loading, admission, RBAC authorization, and summary projection.

mod alerts;
mod entries;
pub(super) mod syntax;

impl super::spec::RunbookRegistry {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, super::spec::MAX_PROFILE_BYTES, false)?;
        let registry: Self =
            serde_json::from_slice(&bytes).map_err(|_| "runbook registry JSON invalid")?;
        registry.admit()?;
        Ok(registry)
    }

    pub fn admit(&self) -> Result<(), String> {
        if self.schema != super::spec::RUNBOOK_REGISTRY_SCHEMA {
            return Err("runbook registry schema invalid".into());
        }
        if self.runbooks.is_empty() || self.runbooks.len() > super::spec::MAX_RUNBOOKS {
            return Err("runbook registry count outside bounds".into());
        }
        let mut runbook_ids = std::collections::BTreeSet::new();
        for runbook in &self.runbooks {
            if !syntax::valid_runbook_id(&runbook.id) || !runbook_ids.insert(runbook.id.as_str()) {
                return Err("runbook registry id invalid or duplicated".into());
            }
            entries::verify_definition(runbook)?;
        }
        alerts::verify_grants(&self.grants, &runbook_ids)?;
        alerts::verify_notifications(&self.notifications, &runbook_ids)?;
        Ok(())
    }

    pub fn admit_for_service(
        &self,
        service: &crate::profile::ServiceProfile,
    ) -> Result<(), String> {
        self.admit()?;
        for runbook in &self.runbooks {
            for target in &runbook.allowed_targets {
                alerts::verify_service_target(runbook, target, service)?;
            }
        }
        Ok(())
    }

    pub fn find(&self, id: &str) -> Option<&super::spec::RunbookDefinition> {
        self.runbooks.iter().find(|runbook| runbook.id == id)
    }

    pub fn has_active_grant(&self, principal_id: &str, runbook_id: &str, now_ms: u64) -> bool {
        self.grants.iter().any(|grant| {
            grant.principal == principal_id
                && grant.runbooks.iter().any(|id| id == runbook_id)
                && grant.not_after_ms.is_none_or(|limit| now_ms < limit)
        })
    }

    pub fn permits(
        &self,
        principal: &crate::access::Principal,
        runbook: &super::spec::RunbookDefinition,
        now_ms: u64,
    ) -> Result<(), &'static str> {
        match principal.role {
            crate::engine::Role::Worker => Err("worker_scope"),
            crate::engine::Role::Viewer => Err("operator_required"),
            crate::engine::Role::Operator => match runbook.mode {
                super::RunbookMode::ReadOnly => Ok(()),
                super::RunbookMode::Mutating => {
                    if self.has_active_grant(&principal.id, &runbook.id, now_ms) {
                        Ok(())
                    } else {
                        Err("runbook_grant_required")
                    }
                }
            },
        }
    }

    pub fn list_view(
        &self,
        principal: &crate::access::Principal,
        now_ms: u64,
    ) -> super::spec::RunbookListResponse {
        let runbooks = self
            .runbooks
            .iter()
            .map(|runbook| summary_view(self, principal, runbook, now_ms))
            .collect();
        super::spec::RunbookListResponse {
            schema: super::spec::RUNBOOKS_VIEW_SCHEMA,
            configured: true,
            principal: principal.id.clone(),
            runbooks,
        }
    }
}

fn summary_view(
    registry: &super::spec::RunbookRegistry,
    principal: &crate::access::Principal,
    runbook: &super::spec::RunbookDefinition,
    now_ms: u64,
) -> super::spec::RunbookSummaryView {
    let (can_dispatch, dispatch_refusal) = match registry.permits(principal, runbook, now_ms) {
        Ok(()) => (true, None),
        Err(code) => (false, Some(code)),
    };
    super::spec::RunbookSummaryView {
        id: runbook.id.clone(),
        display_name: runbook.display_name.clone(),
        description: runbook.description.clone(),
        mode: runbook.mode,
        approval_gate: runbook.approval_gate,
        lattice_bundle_id: runbook.lattice.bundle_id.clone(),
        lattice_bundle_identity: runbook.lattice.bundle_identity.clone(),
        lattice_workflow_name: runbook.lattice.workflow_name.clone(),
        lattice_workflow_revision: runbook.lattice.workflow_revision.clone(),
        params: runbook.params.iter().map(param_view).collect(),
        allowed_targets: runbook
            .allowed_targets
            .iter()
            .map(|target| super::spec::RunbookTargetView {
                repository: target.repository.clone(),
                project_id: target.project_id.clone(),
                references: target.references.clone(),
                allow_commit_sha: target.allow_commit_sha,
            })
            .collect(),
        fanout: runbook.fanout.clone(),
        can_dispatch,
        dispatch_refusal,
    }
}

fn param_view(param: &super::spec::ParamDeclaration) -> super::spec::RunbookParamView {
    let (kind, enum_values, integer_min, integer_max, relative_path_max_bytes) = match &param
        .param_type
    {
        super::spec::ParamType::Bool {} => ("bool", None, None, None, None),
        super::spec::ParamType::Integer { min, max } => {
            ("integer", None, Some(*min), Some(*max), None)
        }
        super::spec::ParamType::Enum { values } => ("enum", Some(values.clone()), None, None, None),
        super::spec::ParamType::RelativePath { max_bytes } => {
            ("relative_path", None, None, None, Some(*max_bytes))
        }
    };
    super::spec::RunbookParamView {
        name: param.name.clone(),
        kind,
        required: param.required,
        default: param.default.clone(),
        enum_values,
        integer_min,
        integer_max,
        relative_path_max_bytes,
        bindings: param.bindings.clone(),
    }
}
