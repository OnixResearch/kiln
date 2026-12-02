impl crate::engine::Engine {
    pub fn configure_runbooks(
        &mut self,
        registry: crate::runbooks::RunbookRegistry,
    ) -> Result<(), String> {
        registry.admit_for_service(&self.profile)?;
        if let Some(dir) = &self.runbooks_dir {
            crate::runbooks::bundle::verify_registry_bundles(dir, &registry)?;
        }
        self.runbook_profile = Some(registry);
        self.recover_stale_summary_notifications()?;
        Ok(())
    }

    pub fn configure_runbooks_path(&mut self, path: &std::path::Path) -> Result<(), String> {
        let registry = crate::runbooks::RunbookRegistry::load(path)?;
        registry.admit_for_service(&self.profile)?;
        if let Some(dir) = &self.runbooks_dir {
            crate::runbooks::bundle::verify_registry_bundles(dir, &registry)?;
        }
        self.runbooks_path = Some(path.to_path_buf());
        self.runbook_profile = Some(registry);
        self.recover_stale_summary_notifications()?;
        Ok(())
    }

    pub fn configure_runbooks_dir(&mut self, dir: &std::path::Path) -> Result<(), String> {
        if let Some(registry) = self.current_runbooks()? {
            crate::runbooks::bundle::verify_registry_bundles(dir, &registry)?;
        }
        self.runbooks_dir = Some(dir.to_path_buf());
        Ok(())
    }

    pub(crate) fn verify_configured_runbook_bundle(
        &self,
        runbook: &crate::runbooks::RunbookDefinition,
    ) -> Result<Result<bool, crate::engine::ApiResponse>, String> {
        let Some(dir) = &self.runbooks_dir else {
            return Ok(Ok(false));
        };
        match crate::runbooks::bundle::verify_runbook_bundle(dir, runbook) {
            Ok(_) => Ok(Ok(true)),
            Err(err) => {
                let (status, code) = err.status_and_code();
                Ok(Err(crate::engine::api::error(status, code)?))
            }
        }
    }

    pub(crate) fn current_runbooks(
        &self,
    ) -> Result<Option<crate::runbooks::RunbookRegistry>, String> {
        if let Some(path) = &self.runbooks_path {
            let registry = crate::runbooks::RunbookRegistry::load(path)?;
            registry.admit_for_service(&self.profile)?;
            return Ok(Some(registry));
        }
        Ok(self.runbook_profile.clone())
    }

    pub(crate) fn authorize_runbook_principal(
        &self,
        id: &str,
        principal: &crate::access::Principal,
    ) -> Result<Result<crate::runbooks::RunbookDefinition, crate::engine::ApiResponse>, String>
    {
        let registry = match self.current_runbooks() {
            Ok(Some(registry)) => registry,
            Ok(None) => return Ok(Err(crate::engine::api::error(404, "runbook_not_found")?)),
            Err(_) => return Ok(Err(crate::engine::api::error(503, "runbooks_unavailable")?)),
        };
        let Some(runbook) = registry.find(id).cloned() else {
            return Ok(Err(crate::engine::api::error(404, "runbook_not_found")?));
        };
        let now_ms = crate::engine::host_time_ms()?;
        if let Err(code) = registry.permits(principal, &runbook, now_ms) {
            return Ok(Err(crate::engine::api::error(403, code)?));
        }
        Ok(Ok(runbook))
    }

    fn validate_rerun_target(
        project: &crate::profile::ProjectProfile,
        prior: &crate::engine::model::RunRecord,
        rb: &crate::runbooks::RunbookRunBinding,
        runbook: &crate::runbooks::RunbookDefinition,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        let Ok((repo, raw_ref)) = crate::runbooks::parse_target(&rb.target) else {
            return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
        };
        let Some(target_rule) = crate::runbooks::resolve_target_rule(runbook, repo) else {
            return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
        };
        if target_rule.project_id != prior.project_id {
            return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
        }
        if crate::runbooks::is_hex40(raw_ref) {
            if !target_rule.allow_commit_sha {
                return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
            }
            if let Err((status, code)) =
                super::binding::resolve_sha_target_source(project, target_rule, raw_ref)
            {
                return crate::engine::api::error(status, code).map(Some);
            }
        } else if super::binding::target_allows_reference(target_rule, raw_ref).is_none() {
            return crate::engine::api::error(409, "runbook_target_not_allowed").map(Some);
        }
        Ok(None)
    }

    fn validate_runbook_rerun_definition(
        &self,
        project: &crate::profile::ProjectProfile,
        prior: &crate::engine::model::RunRecord,
        rb: &crate::runbooks::RunbookRunBinding,
        runbook: &crate::runbooks::RunbookDefinition,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        if runbook.mode != rb.mode || runbook.approval_gate != rb.approval_gate {
            return crate::engine::api::error(409, "runbook_mode_changed").map(Some);
        }
        if let Some(response) = Self::validate_rerun_target(project, prior, rb, runbook)? {
            return Ok(Some(response));
        }
        if runbook.lattice.bundle_id != rb.lattice_bundle_id
            || runbook.lattice.bundle_identity != rb.lattice_bundle_identity
            || runbook.lattice.workflow_name != rb.lattice_workflow_name
            || runbook.lattice.workflow_revision != rb.lattice_workflow_revision
        {
            return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
        }
        let supplied: std::collections::BTreeMap<String, serde_json::Value> = rb
            .params
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::json!(v)))
            .collect();
        let Ok(resolved) = crate::runbooks::resolve_params(&runbook.params, &supplied) else {
            return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
        };
        if resolved.identity != rb.params_identity || resolved.env_bindings != rb.env_bindings {
            return crate::engine::api::error(409, "runbook_definition_changed").map(Some);
        }
        Ok(None)
    }

    pub(crate) fn authorize_runbook_rerun(
        &self,
        principal: &crate::access::Principal,
        project: &crate::profile::ProjectProfile,
        prior: &crate::engine::model::RunRecord,
        rb: &crate::runbooks::RunbookRunBinding,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        let runbook = match self.authorize_runbook_principal(&rb.runbook_id, principal)? {
            Ok(runbook) => runbook,
            Err(response) => return Ok(Some(response)),
        };
        if let Err(response) = self.verify_configured_runbook_bundle(&runbook)? {
            return Ok(Some(response));
        }
        self.validate_runbook_rerun_definition(project, prior, rb, &runbook)
    }

    pub(crate) fn list_runbooks(
        &self,
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let registry = match self.current_runbooks() {
            Ok(Some(registry)) => registry,
            Ok(None) => {
                return crate::engine::api::json_response(
                    200,
                    crate::runbooks::RunbookListResponse {
                        schema: crate::runbooks::RUNBOOKS_VIEW_SCHEMA,
                        configured: false,
                        principal: principal.id.clone(),
                        runbooks: Vec::new(),
                    },
                );
            }
            Err(_) => return crate::engine::api::error(503, "runbooks_unavailable"),
        };
        let now_ms = crate::engine::host_time_ms()?;
        crate::engine::api::json_response(200, registry.list_view(principal, now_ms))
    }
}
