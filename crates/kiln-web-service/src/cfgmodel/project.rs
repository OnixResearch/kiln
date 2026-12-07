impl super::ProjectProfile {
    /// BLAKE3 over the canonical repository path; equal for projects that share it.
    pub fn repository_key(&self) -> String {
        blake3::hash(super::canonical_repository(&self.repository_path).as_bytes())
            .to_hex()
            .to_string()
    }

    /// Admitted scope, `None` for an unscoped project. Errors name the
    /// project and the offending field.
    pub fn admitted_scope(&self) -> Result<Option<kiln_ci_core::monorepo::AdmittedScope>, String> {
        self.scope
            .as_ref()
            .map(|scope| {
                kiln_ci_core::monorepo::admit_scope(&self.id, scope).map_err(|error| error.to_string())
            })
            .transpose()
    }

    /// API projection of the admitted scope with its project-bound identity.
    pub fn scope_view(&self) -> Result<serde_json::Value, String> {
        serde_json::to_value(self.admitted_scope()?)
            .map_err(|_| "project scope encoding failed".into())
    }

    pub fn reviewed_request(&self) -> Result<serde_json::Value, String> {
        self.reviewed_request_for_nodes(&[])
    }

    pub fn reviewed_request_for_nodes(
        &self,
        selected_nodes: &[String],
    ) -> Result<serde_json::Value, String> {
        let id = crate::engine::identity(&self.workflow)?;
        let plan = crate::engine::model::selected_plan(
            crate::engine::model::workflow_plan(self, &id, &id, None)?,
            selected_nodes,
        )?;
        self.request_projection(&plan, 1)
    }

    /// Capabilities of the reviewed Lattice execution profile.
    pub fn execution_capabilities(
        &self,
        maximum_runs: impl core::convert::TryInto<u64>,
    ) -> Result<kiln_ci_core::provider::CapabilityProfile, String> {
        Ok(self.lattice(maximum_runs)?.provider)
    }

    pub(crate) fn admit_execution_plan(
        &self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        maximum_runs: usize,
    ) -> Result<(), String> {
        kiln_ci_core::workflow::validate_workflow_plan(plan).map_err(|_| "workflow plan rejected")?;
        kiln_adapter_lattice::lower_request(&self.lattice(maximum_runs)?, plan)
            .map_err(|_| "workflow lowering rejected")?;
        Ok(())
    }

    pub(crate) fn request_projection(
        &self,
        plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
        maximum_runs: usize,
    ) -> Result<serde_json::Value, String> {
        let request = kiln_adapter_lattice::lower_request(&self.lattice(maximum_runs)?, plan)
            .map_err(|_| "workflow lowering rejected")?;
        serde_json::to_value(request).map_err(|_| "workflow request encoding failed".into())
    }

    pub fn lattice(
        &self,
        maximum_runs: impl core::convert::TryInto<u64>,
    ) -> Result<kiln_adapter_lattice::LatticeProfile, String> {
        let max_in_flight = maximum_runs
            .try_into()
            .ok()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or("invalid Lattice profile")?;
        kiln_adapter_lattice::LatticeProfile::pinned(
            kiln_types::ProviderProfileId::new(self.workflow.provider_profile_id.clone())
                .map_err(|_| "invalid provider identity")?,
            kiln_adapter_lattice::LatticeAdapterLimits {
                workflow: self.workflow.bounds,
                max_request_bytes: self.workflow.adapter_limits.maximum_request_bytes,
                max_response_bytes: self.workflow.adapter_limits.maximum_response_bytes,
                max_in_flight,
            },
        )
        .map_err(|_| "invalid Lattice profile".into())
    }

    pub fn transport(&self) -> Result<lattice_workflow_transport::TransportProfile, String> {
        let profile = lattice_workflow_transport::TransportProfile {
            schema: lattice_workflow_transport::TRANSPORT_PROFILE_SCHEMA.into(),
            limits: self.workflow.transport_limits,
            peers: lattice_workflow_transport::PeerPolicy {
                allowed_user_ids: self.workflow.allowed_user_ids.clone(),
            },
            non_claims: lattice_workflow_transport::REQUIRED_NON_CLAIMS
                .map(str::to_string)
                .to_vec(),
        };
        lattice_workflow_transport::validate_transport_profile(&profile)
            .map_err(|_| "invalid workflow transport profile")?;
        Ok(profile)
    }
}
