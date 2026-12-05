/// Owned, `Send + Sync` web-service runtime context backing [`super::asyncnet::serve_async_http`].
///
/// Mirrors the exact validated subsystems initialized by `run_with_options` so
/// asynchronous HTTP/1.1 + HTTP/2 requests reuse the same authentication,
/// authorization, denial-audit, and application routing logic without sharing
/// mutable state across Tokio reactor threads.
pub struct ServiceContext {
    pub(crate) profile: crate::profile::ServiceProfile,
    pub(crate) credentials: crate::auth::Credentials,
    pub(crate) engine: std::sync::Mutex<crate::engine::Engine>,
    pub(crate) cobs: crate::cobs::Browser,
    pub(crate) sources: crate::sources::Browser,
    pub(crate) reviews: crate::reviews::Browser,
    pub(crate) work: crate::work::Workspace,
    pub(crate) code_review: crate::code_review::Workspace,
    pub(crate) repository_catalog: crate::repository_catalog::CatalogService,
    pub(crate) inventory: Option<std::path::PathBuf>,
    pub(crate) implementation_work: Option<std::path::PathBuf>,
    pub(crate) campaign_controls: Option<crate::campaign_controls::Controls>,
    pub(crate) dispatch_recovery: Option<crate::dispatch_recovery::RecoveryConfig>,
    pub(crate) native_runtime_evidence: Option<crate::runtime_evidence::RuntimeEvidenceProfile>,
    pub(crate) execution_artifacts: Option<crate::execution_artifacts::ExecutionArtifactsProfile>,
    pub(crate) fleet: Option<crate::fleet::Client>,
    pub(crate) lattice_sources: Option<crate::lattice_authoring::SourceCatalog>,
    pub(crate) lattice_drafts: Option<crate::lattice_drafts::DraftOwner>,
    pub(crate) cairn_authoring: Option<crate::cairn_authoring::Authoring>,
    pub(crate) delivery_observations: Option<std::path::PathBuf>,
    pub(crate) mantle: crate::mantle::MantleService,
    pub(crate) events: crate::server::bus::fanout::EventHub,
    pub(crate) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl std::fmt::Debug for ServiceContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServiceContext")
            .field("origin", &self.profile.origin)
            .field("restricted_projection", &self.profile.restricted_projection)
            .field("fleet_configured", &self.fleet.is_some())
            .field("project_count", &self.profile.projects.len())
            .finish_non_exhaustive()
    }
}

struct LoadedBrowsers {
    cobs: crate::cobs::Browser,
    sources: crate::sources::Browser,
    repository_catalog: crate::repository_catalog::CatalogService,
    reviews: crate::reviews::Browser,
    work: crate::work::Workspace,
    code_review: crate::code_review::Workspace,
}

fn load_browsers(
    profile: &crate::profile::ServiceProfile,
    options: &crate::server::boot::flags::Options,
    access_agents: std::collections::BTreeMap<String, crate::access::AgentDeclaration>,
) -> Result<LoadedBrowsers, String> {
    let cobs = crate::cobs::Browser::new(
        options
            .cobs
            .as_deref()
            .map(crate::cobs::Profile::load)
            .transpose()?,
    )?;
    let sources_profile = options
        .sources
        .as_deref()
        .map(crate::sources::Profile::load)
        .transpose()?;
    let configured_sources = sources_profile
        .as_ref()
        .map(|loaded| {
            loaded
                .sources
                .iter()
                .map(|source| crate::repository_catalog::ConfiguredSource {
                    id: source.id.clone(),
                    label: source.label.clone(),
                    kind: source.kind.clone(),
                    path: source.path.clone(),
                    executable: source.executable.clone(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let sources = if profile.restricted_projection {
        crate::sources::Browser::restricted(sources_profile)?
    } else {
        crate::sources::Browser::new(sources_profile)?
    };
    let repository_catalog = crate::repository_catalog::CatalogService::new(
        profile,
        configured_sources,
        options.repository_roots.clone(),
    );
    let reviews = crate::reviews::Browser::new(
        options
            .reviews
            .as_deref()
            .map(crate::reviews::Profile::load)
            .transpose()?,
    )?;
    let work = crate::work::Workspace::new(
        options
            .work
            .as_deref()
            .map(crate::work::Profile::load)
            .transpose()?,
    )?;
    let review_profile = crate::server::boot::flags::load_review_profile(options, access_agents)?;
    let mut code_review = crate::code_review::Workspace::for_service(review_profile, profile)?;
    code_review.configure_previews(options.artifact_previews.as_deref())?;
    code_review.configure_preview_observations(options.preview_observations.as_deref())?;
    Ok(LoadedBrowsers {
        cobs,
        sources,
        repository_catalog,
        reviews,
        work,
        code_review,
    })
}

fn open_configured_engine(
    profile: crate::profile::ServiceProfile,
    options: &crate::server::boot::flags::Options,
    access_identity: &str,
) -> Result<crate::engine::Engine, String> {
    let automation = options.automation_profile()?;
    let cache = options
        .cache
        .as_deref()
        .map(crate::cache::CacheProfile::load)
        .transpose()?;
    let workers = options
        .workers
        .as_deref()
        .map(crate::engine::WorkerStatusProfile::load)
        .transpose()?;
    let mut engine = crate::engine::Engine::open(profile)?;
    engine.configure_access_identity(access_identity)?;
    if let Some(automation) = automation {
        engine.configure_automation(automation)?;
    }
    if let Some(runbooks_path) = options.runbooks.as_deref() {
        engine.configure_runbooks_path(runbooks_path)?;
    }
    if let Some(runbooks_dir) = options.runbooks_dir.as_deref() {
        engine.configure_runbooks_dir(runbooks_dir)?;
    }
    if let Some(cache) = cache {
        engine.install_cache(cache)?;
    }
    if let Some(workers) = workers {
        engine.configure_worker_status(workers)?;
    }
    Ok(engine)
}

impl ServiceContext {
    /// Load and admit a `ServiceProfile` from `path` together with runtime `options`.
    ///
    /// # Errors
    /// Returns a diagnostic if the profile, credentials, optional runtime
    /// profiles, or SQLite engine fail admission or initialization.
    pub fn load(
        path: &std::path::Path,
        options: &crate::server::boot::flags::Options,
    ) -> Result<Self, String> {
        let profile = crate::profile::ServiceProfile::load(path)?;
        Self::from_profile(profile, options)
    }

    /// Initialize a [`ServiceContext`] from an already-constructed `ServiceProfile`
    /// and runtime `options`.
    ///
    /// # Errors
    /// Returns a diagnostic if profile admission, credentials, optional runtime
    /// profiles, or the canonical engine fail initialization.
    pub fn from_profile(
        profile: crate::profile::ServiceProfile,
        options: &crate::server::boot::flags::Options,
    ) -> Result<Self, String> {
        profile.admit()?;
        options.observation_inputs()?;
        let campaign_controls = options.campaign_controls()?;
        let dispatch_recovery = options.recovery_config()?;
        let native_runtime = options.native_runtime_config()?;
        let execution_artifacts = options.execution_artifacts_config()?;
        let lattice_sources = options.lattice_sources()?;
        let lattice_drafts = options.lattice_draft_owner()?;
        let cairn_authoring = options.cairn_authoring()?;
        let access = options.access_profile()?;
        let access_identity = access.identity()?;
        let access_agents = access.agent_bindings();
        let credentials = crate::auth::Credentials::load(&profile, access)?;
        crate::server::boot::flags::admit_runbooks(&profile, options)?;
        let browsers = load_browsers(&profile, options, access_agents)?;
        let engine = open_configured_engine(profile.clone(), options, &access_identity)?;
        let fleet_profile = options
            .fleet
            .as_deref()
            .map(crate::fleet::FleetProfile::load)
            .transpose()?;
        let fleet = fleet_profile
            .as_ref()
            .map(crate::fleet::Client::new)
            .transpose()?;
        Ok(Self {
            profile,
            credentials,
            engine: std::sync::Mutex::new(engine),
            cobs: browsers.cobs,
            sources: browsers.sources,
            reviews: browsers.reviews,
            work: browsers.work,
            code_review: browsers.code_review,
            repository_catalog: browsers.repository_catalog,
            inventory: options.inventory.clone(),
            implementation_work: options.implementation_work.clone(),
            campaign_controls,
            dispatch_recovery,
            native_runtime_evidence: native_runtime,
            execution_artifacts,
            fleet,
            lattice_sources,
            lattice_drafts,
            cairn_authoring,
            delivery_observations: options.delivery_observations.clone(),
            mantle: crate::mantle::MantleService::new(),
            events: crate::server::bus::fanout::EventHub::new(),
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    /// The admitted `ServiceProfile` governing this context.
    #[must_use]
    pub const fn profile(&self) -> &crate::profile::ServiceProfile {
        &self.profile
    }

    /// Shared shutdown flag for cooperative cancellation.
    #[must_use]
    pub fn stop_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.stop)
    }

    pub(crate) const fn repository_catalog(&self) -> &crate::repository_catalog::CatalogService {
        &self.repository_catalog
    }

    pub(crate) fn as_context(&self) -> crate::server::boot::runtime::Context<'_> {
        crate::server::boot::runtime::Context {
            profile: &self.profile,
            credentials: &self.credentials,
            engine: &self.engine,
            cobs: &self.cobs,
            sources: &self.sources,
            reviews: &self.reviews,
            work: &self.work,
            code_review: &self.code_review,
            inventory: self.inventory.as_deref(),
            implementation_work: self.implementation_work.as_deref(),
            campaign_controls: self.campaign_controls.as_ref(),
            dispatch_recovery: self.dispatch_recovery.as_ref(),
            native_runtime_evidence: self.native_runtime_evidence.as_ref(),
            execution_artifacts: self.execution_artifacts.as_ref(),
            fleet: self.fleet.as_ref(),
            lattice_sources: self.lattice_sources.as_ref(),
            lattice_drafts: self.lattice_drafts.as_ref(),
            cairn_authoring: self.cairn_authoring.as_ref(),
            delivery_observations: self.delivery_observations.as_deref(),
            mantle: &self.mantle,
            events: Some(&self.events),
            stop: &self.stop,
        }
    }

    pub(crate) fn expected_host(&self) -> &str {
        self.profile
            .origin
            .strip_prefix("https://")
            .or_else(|| self.profile.origin.strip_prefix("http://"))
            .unwrap_or("localhost")
    }
}
