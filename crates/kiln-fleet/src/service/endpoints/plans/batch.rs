//! Slurm cluster status, job submission, inspection, cancellation, and Cairn DAG launch.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn slurm_status(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ReadFleet,
            None,
        )?;
        let status = self.slurm.status(now_ms);
        let payload = serde_json::json!(status);
        let etag =
            crate::gateway::core::diag::compute_json_etag("slurm", self.slurm.cache_rv(), &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn slurm_submit(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::TriggerBuild,
            None,
        )?;
        let parsed: kiln_fleet_core::wire_types::SlurmSubmitRequest =
            crate::gateway::core::diag::parse_body(body)?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let summary = self
            .slurm
            .submit_job(&parsed, &principal.display_name(), now_ms)
            .map_err(crate::gateway::core::diag::mappers::slurm_error_response)?;
        Ok(crate::http::Response::new(201, serde_json::json!(summary)))
    }

    pub(in crate::gateway) fn slurm_job_detail(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ReadFleet,
            None,
        )?;
        let detail = self
            .slurm
            .job_detail(id, now_ms)
            .map_err(crate::gateway::core::diag::mappers::slurm_error_response)?;
        Ok(crate::http::Response::new(200, serde_json::json!(detail)))
    }

    pub(in crate::gateway) fn slurm_job_cancel(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        id: &str,
        body: &[u8],
        _now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::AdminControl,
            None,
        )?;
        let parsed: kiln_fleet_core::wire_types::SlurmCancelRequest =
            if body.trim_ascii().is_empty() {
                kiln_fleet_core::wire_types::SlurmCancelRequest { reason: None }
            } else {
                crate::gateway::core::diag::parse_body(body)?
            };
        let summary = self
            .slurm
            .cancel_job(id, parsed.reason.as_deref(), &principal.display_name())
            .map_err(crate::gateway::core::diag::mappers::slurm_error_response)?;
        Ok(crate::http::Response::new(200, serde_json::json!(summary)))
    }

    pub(in crate::gateway) fn slurm_cairn_dag_launch(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::TriggerBuild,
            Some(parsed.repository.as_str()),
        )?;
        let response = crate::cairn_dag_slurm::launch_slurm_cairn_dag(
            &self.projects,
            &self.slurm,
            &parsed,
            &principal.display_name(),
            now_ms,
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?;
        let status = if response.dry_run { 200 } else { 201 };
        Ok(crate::http::Response::new(
            status,
            serde_json::json!(response),
        ))
    }
}
