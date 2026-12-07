//! Shared test service fixture and non-dispatching WorkflowPort stub.

mod cfg;

pub(in crate::engine::verify::suite) struct NoProviderEffects {
    profile: kiln_ci_core::provider::CapabilityProfile,
    was_invoked: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl NoProviderEffects {
    fn reject(&self, message: &str) -> kiln_provider_api::PortFailure {
        self.was_invoked
            .store(true, std::sync::atomic::Ordering::SeqCst);
        kiln_provider_api::PortFailure::Domain(kiln_types::Diagnostic::new(
            "provider_effect_forbidden",
            "workflow",
            message,
        ))
    }
}

impl kiln_provider_api::WorkflowPort for NoProviderEffects {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.profile
    }

    fn dispatch(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(self.reject("verification must not dispatch Lattice"))
    }

    fn recover_dispatch(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(self.reject("verification must not recover through Lattice"))
    }

    fn observe(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(self.reject("verification must not poll Lattice"))
    }

    fn control(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(self.reject("verification must not control Lattice"))
    }

    fn read_log(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(self.reject("verification must not read provider logs"))
    }

    fn reconcile(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(self.reject("verification must not reconcile Lattice"))
    }
}

pub(in crate::engine::verify::suite) fn content(
    byte: char,
) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(byte.to_string().repeat(64))
        .map_err(crate::engine::verify::proof::debug_text)
}

pub(in crate::engine::verify::suite) fn make_service() -> Result<
    (
        tempfile::TempDir,
        crate::engine::Engine,
        kiln_ci_core::source::SourceResolution,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ),
    String,
> {
    let root = tempfile::tempdir().map_err(crate::engine::verify::proof::debug_text)?;
    service_in(root)
}

pub(in crate::engine::verify::suite) fn service_in(
    root: tempfile::TempDir,
) -> Result<
    (
        tempfile::TempDir,
        crate::engine::Engine,
        kiln_ci_core::source::SourceResolution,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ),
    String,
> {
    let path = root.path().join("repository");
    let commit = cfg::init_repo(&path)?;
    let profile = cfg::make_profile(root.path(), &path)?;
    let project = profile.projects.first().ok_or("fixture project missing")?;
    let provider = kiln_types::ProviderProfileId::new("test-git")
        .map_err(crate::engine::verify::proof::debug_text)?;
    let adapter = kiln_adapter_git::LocalGitAdapter::new(
        project.repository_path.clone(),
        commit.to_string(),
        kiln_adapter_git::GitSourceProfile::pinned_local(
            provider.clone(),
            project.source_limits.clone(),
        ),
    )
    .map_err(crate::engine::verify::proof::debug_text)?;
    let source = kiln_adapter_git::resolve_and_acquire(&adapter, provider)
        .map_err(crate::engine::verify::proof::debug_text)?;
    let (mut service, was_invoked) = reopen_service(profile)?;
    service.state.enrolled.insert("fixture".into());
    Ok((root, service, source, was_invoked))
}

pub(in crate::engine::verify::suite) fn reopen_service(
    profile: crate::profile::ServiceProfile,
) -> Result<
    (
        crate::engine::Engine,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ),
    String,
> {
    let project = profile.projects.first().ok_or("fixture project missing")?;
    let capability = project.execution_capabilities(profile.bounds.max_runs)?;
    let was_invoked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>> =
        std::collections::BTreeMap::from([(
            "fixture".into(),
            Box::new(NoProviderEffects {
                profile: capability,
                was_invoked: std::sync::Arc::clone(&was_invoked),
            }) as Box<dyn kiln_provider_api::WorkflowPort + Send>,
        )]);
    let service = crate::engine::Engine::open_with_ports(profile, ports)?;
    Ok((service, was_invoked))
}
