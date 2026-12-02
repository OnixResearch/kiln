pub(crate) mod api;
pub mod fanouts;
pub(crate) mod model;
mod queue;
mod runbooks;
mod verify;

pub(crate) mod untrusted {
    pub(crate) const AWAITING_APPROVAL: &str = super::verify::gate::AWAITING_APPROVAL;
}

pub use fanouts::FleetClaimsSnapshot;
pub use kiln_review_service::support::{ApiResponse, PreviewBuildEvidence, Role};
pub use queue::admit::extend_projects;
pub use queue::nodes::WorkerStatusProfile;
pub use runbooks::auto::{NotificationCompletion, NotificationWork};
pub use verify::PreviewServerSpec;

pub(crate) fn identity<T: serde::Serialize>(
    value: &T,
) -> Result<kiln_core::types::ContentId, String> {
    kiln_review_service::support::identity(value)
}

pub(crate) fn read_only_code_review_ci(
    profile: &crate::profile::ServiceProfile,
) -> Result<Vec<kiln_core::change_review::CiFact>, String> {
    verify::cr::read_only_code_review_ci(profile)
}

pub(crate) fn host_time_ms() -> Result<u64, String> {
    Ok(crate::host::wall_ms())
}

impl kiln_review_service::code_review::queue::ReviewQueueEngine for Engine {
    fn code_review_ci(&self) -> Vec<kiln_core::change_review::CiFact> {
        self.code_review_ci()
    }

    fn review_ci_outcome(&self, run_id: &str) -> Option<(bool, bool)> {
        self.review_ci_outcome(run_id)
    }

    fn start_review_candidate(
        &mut self,
        project_id: &str,
        candidate: &str,
        request_id: &str,
        affected: Option<crate::monorepo::RunAffected>,
    ) -> Result<ApiResponse, String> {
        self.start_review_candidate(project_id, candidate, request_id, affected)
    }

    fn cancel_review_candidate(&mut self, run_id: &str) -> Result<(), String> {
        Self::cancel_review_candidate(self, run_id).map(|_| ())
    }
}

/// Compatibility API for the single-tenant CI application engine.
pub struct Engine {
    profile: crate::profile::ServiceProfile,
    store: model::store::Store,
    state: model::DurableState,
    ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>>,
    known: std::collections::BTreeSet<String>,
    storage_failed: bool,
    automation_profile: Option<crate::automation::AutomationProfile>,
    runbook_profile: Option<crate::runbooks::RunbookRegistry>,
    runbooks_path: Option<std::path::PathBuf>,
    runbooks_dir: Option<std::path::PathBuf>,
    cache_store: Option<crate::cache::CacheStore>,
    worker_status: Option<queue::nodes::Store>,
    /// Affected decision handed from automation dispatch to the run it starts.
    automation_affected: Option<crate::monorepo::RunAffected>,
    /// Untrusted gate handed from automation dispatch or retry to its new run.
    pending_untrusted: Option<kiln_core::untrusted::UntrustedGate>,
    /// Raw dedicated feed capability token, used only to render operator-facing
    /// subscription links and Atom self links.
    feeds_token: Option<zeroize::Zeroizing<String>>,
    fleet_claims: FleetClaimsSnapshot,
    _lock: model::store::StateLock,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Engine")
            .field("service_id", &self.profile.service_id)
            .field("runs", &self.state.runs.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Whether this service has at least one reviewed runbook configured.
    #[must_use]
    pub fn has_runbooks(&self) -> bool {
        self.runbook_profile
            .as_ref()
            .is_some_and(|registry| !registry.runbooks.is_empty())
    }

    /// Whether this service has an automation policy with at least one trigger,
    /// schedule, or notification registered.
    #[must_use]
    pub fn has_active_automation(&self) -> bool {
        self.automation_profile.as_ref().is_some_and(|profile| {
            !profile.triggers.is_empty()
                || !profile.schedules.is_empty()
                || !profile.notifications.is_empty()
        })
    }

    /// Bounded derived CI facts for the Work API. Reads only the admitted
    /// project profile and retained run records; it dispatches nothing, reads
    /// no clock and mutates no state.
    #[must_use]
    pub fn work_ci_facts(&self) -> crate::work::ci::CiFacts {
        let projects = self
            .profile
            .projects
            .iter()
            .map(|project| crate::work::ci::CiProjectFact {
                id: project.id.clone(),
                label: project.label.clone(),
                repository: crate::cfgmodel::canonical_repository(&project.repository_path),
                repository_key: project.repository_key(),
                scope_root: project.scope.as_ref().map(|scope| scope.root.clone()),
            });
        let runs = self
            .state
            .runs
            .iter()
            .filter(|(_, run)| !run.is_canonical_nix_build())
            .map(|(id, run)| (id.clone(), run.project_id.clone()));
        crate::work::ci::CiFacts::new(projects, runs)
    }

    /// Monotonic durable CI state version for SSE invalidation.
    #[must_use]
    pub(crate) fn state_version(&self) -> u64 {
        self.state.version
    }

    /// Bounded live CI snapshot JSON matching `/api/live` and `/api/events` (`ci` frame).
    pub(crate) fn live_snapshot_json(&self) -> Result<(u64, Vec<u8>), String> {
        let runs: Vec<model::RunView> = self
            .state
            .runs
            .values()
            .map(model::RunRecord::view)
            .collect();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "version": self.state.version,
            "runs": runs,
        }))
        .map_err(|_| "snapshot encoding failed".to_owned())?;
        Ok((self.state.version, bytes))
    }

    /// Runs currently requiring human attention (untrusted awaiting approval or Unknown outcome).
    #[must_use]
    pub(crate) fn attention_runs(&self) -> Vec<model::RunView> {
        self.state
            .runs
            .values()
            .filter(|run| {
                run.phase == untrusted::AWAITING_APPROVAL
                    || run.outcome() == kiln_core::domain::Outcome::Unknown
                    || run.phase == "unknown"
            })
            .map(model::RunRecord::view)
            .collect()
    }

    /// Canonical repositories enrolled in the CI service profile.
    #[must_use]
    pub(crate) fn project_repositories(&self) -> Vec<String> {
        self.profile
            .projects
            .iter()
            .map(|project| crate::cfgmodel::canonical_repository(&project.repository_path))
            .collect()
    }
}
