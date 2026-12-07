//! Unit tests and shared fixtures for inventory and implementation routes.

mod actions;
mod fixture;
mod inbox;
mod routing;
mod setup;

fn unused_port_error() -> kiln_provider_api::PortFailure {
    kiln_provider_api::PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
        code: "dummy_port_unused".into(),
        message: "dummy workflow port is not expected to be called".into(),
    })
}

pub(crate) struct DummyWorkflowPort(pub(crate) kiln_ci_core::provider::CapabilityProfile);

impl kiln_provider_api::WorkflowPort for DummyWorkflowPort {
    fn profile(&self) -> &kiln_ci_core::provider::CapabilityProfile {
        &self.0
    }

    fn dispatch(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unused_port_error())
    }

    fn recover_dispatch(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowEffectPlan,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unused_port_error())
    }

    fn observe(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unused_port_error())
    }

    fn control(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowControlRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unused_port_error())
    }

    fn reconcile(
        &mut self,
        _: &kiln_types::EffectId,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation> {
        Err(unused_port_error())
    }

    fn read_log(
        &mut self,
        _: &kiln_ci_core::workflow::WorkflowLogReadRequest,
    ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowLogChunk> {
        Err(unused_port_error())
    }
}

pub(super) fn repeat_hash(ch: &str) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(ch.repeat(64)).map_err(|_| "invalid hash".into())
}

pub(super) fn sample_contract(
    id: &str,
    repository: &str,
    hash: &kiln_types::ContentId,
) -> kiln_impl_core::campaign::CampaignContract {
    kiln_impl_core::campaign::CampaignContract {
        schema: kiln_impl_core::campaign::CAMPAIGN_SCHEMA.to_owned(),
        campaign_id: id.to_owned(),
        revision: 1,
        repository: repository.to_owned(),
        members: vec![kiln_impl_core::campaign::MemberBinding {
            selector: kiln_impl_core::campaign::MemberSelector::WholeChange {
                change: "chg-1".to_owned(),
            },
            prerequisite_inclusion: false,
            profile: kiln_impl_core::campaign::WorkflowProfile::SpecDriven,
            profile_version: hash.clone(),
            policy: hash.clone(),
            repository_instructions: hash.clone(),
            integration_policy: hash.clone(),
            goal: kiln_impl_core::campaign::CompletionGoal::VerifiedCandidate,
            required_checks: Vec::new(),
            required_reviews: Vec::new(),
            context: Vec::new(),
        }],
        max_concurrency: 1,
        max_outstanding_decisions: 4,
        parent_budget_id: hash.clone(),
        agent_definition: hash.clone(),
        require_one_writer_per_repository: true,
    }
}

pub(super) fn sample_work(
    repository: &str,
    title: &str,
    cairn_native_id: &str,
    version_ch: &str,
) -> Result<kiln_impl_core::ImplementationWork, Box<dyn std::error::Error>> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "local:operator".to_owned(),
        repository: repository.to_owned(),
        project: "kiln".to_owned(),
        base: None,
        title: title.to_owned(),
        requested_outcome: "deliver".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "a1".into(),
            statement: "test".into(),
        }],
        dependencies: Vec::new(),
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: kiln_types::ExternalRef::new("cairn", "task", cairn_native_id)
                .map_err(|err| std::io::Error::other(err.message))?,
            native_id: cairn_native_id.into(),
            version: repeat_hash(version_ch)?,
        }],
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::new(),
        verification_profile: repeat_hash("9")?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
    })
}
