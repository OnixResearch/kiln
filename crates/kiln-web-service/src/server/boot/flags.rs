/// Explicit runtime policies, never part of the canonical ServiceProfile identity.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub access: Option<std::path::PathBuf>,
    pub automation: Option<std::path::PathBuf>,
    pub cobs: Option<std::path::PathBuf>,
    pub sources: Option<std::path::PathBuf>,
    pub reviews: Option<std::path::PathBuf>,
    pub cache: Option<std::path::PathBuf>,
    pub workers: Option<std::path::PathBuf>,
    pub work: Option<std::path::PathBuf>,
    pub code_review: Option<std::path::PathBuf>,
    pub inventory: Option<std::path::PathBuf>,
    pub implementation_work: Option<std::path::PathBuf>,
    pub artifact_previews: Option<std::path::PathBuf>,
    pub preview_observations: Option<std::path::PathBuf>,
    /// Campaign control profile; requires `implementation_work`.
    pub campaign_controls: Option<std::path::PathBuf>,
    /// Optional reviewed runbook registry and per-runbook grant policy.
    pub runbooks: Option<std::path::PathBuf>,
    /// Optional on-disk Lattice runbook bundle catalog directory for BLAKE3 pin verification.
    pub runbooks_dir: Option<std::path::PathBuf>,
    /// Explicit owner-exported Lattice workflow sources.
    pub lattice_authoring: Option<std::path::PathBuf>,
    /// Explicit Lattice owner configuration for draft-only workflow edits.
    pub lattice_drafts: Option<std::path::PathBuf>,
    /// Explicit native Cairn authoring enrollment for exclusive worktrees.
    pub cairn_authoring: Option<std::path::PathBuf>,
    /// Optional owner profile for original Lattice recovery; requires `implementation_work`.
    pub dispatch_recovery: Option<std::path::PathBuf>,
    /// Optional immutable native inspection profile for one frozen Lattice attempt.
    pub native_runtime_evidence: Option<std::path::PathBuf>,
    /// Optional admitted route profile for observed execution graphs and logs.
    pub execution_artifacts: Option<std::path::PathBuf>,
    /// Runtime-only loopback fleet coordinator endpoint.
    pub fleet: Option<std::path::PathBuf>,
    /// Explicit bounded export from the deployment owner.
    pub delivery_observations: Option<std::path::PathBuf>,
    /// Optional coordinator-local directory roots scanned shallowly for checkouts.
    pub repository_roots: Vec<std::path::PathBuf>,
}

impl Options {
    pub(crate) fn lattice_draft_owner(
        &self,
    ) -> Result<Option<crate::lattice_drafts::DraftOwner>, String> {
        self.lattice_drafts
            .as_deref()
            .map(crate::lattice_drafts::DraftOwner::load)
            .transpose()
    }

    pub(crate) fn lattice_sources(
        &self,
    ) -> Result<Option<crate::lattice_authoring::SourceCatalog>, String> {
        self.lattice_authoring
            .as_deref()
            .map(crate::lattice_authoring::SourceCatalog::load)
            .transpose()
    }

    pub(crate) fn cairn_authoring(
        &self,
    ) -> Result<Option<crate::cairn_authoring::Authoring>, String> {
        self.cairn_authoring
            .as_deref()
            .map(crate::cairn_authoring::Authoring::load)
            .transpose()
    }

    pub(crate) fn access_profile(&self) -> Result<crate::access::AccessProfile, String> {
        self.access
            .as_deref()
            .map(crate::access::AccessProfile::load)
            .unwrap_or_else(|| Ok(crate::access::AccessProfile::default()))
    }

    pub(crate) fn automation_profile(
        &self,
    ) -> Result<Option<crate::automation::AutomationProfile>, String> {
        self.automation
            .as_deref()
            .map(crate::automation::AutomationProfile::load)
            .transpose()
    }

    pub(crate) fn observation_inputs(&self) -> Result<(), String> {
        if let Some(path) = &self.inventory {
            let input = crate::inventory::InventoryInput::load(path)?;
            kiln_ci_core::inventory::admit_snapshot(&input.profile, &input.snapshot)
                .map_err(str::to_owned)?;
        }
        if let Some(path) = &self.implementation_work {
            kiln_implementer::observation::ImplementationObservation::open(path)
                .map_err(|_| "implementation work observation unavailable".to_owned())?;
        }
        if let Some(path) = &self.fleet {
            crate::fleet::FleetProfile::load(path)?;
        }
        if self
            .delivery_observations
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        {
            return Err("delivery observation path must be absolute".into());
        }
        if self
            .repository_roots
            .iter()
            .any(|path| !crate::cfgmodel::absolute(path))
        {
            return Err("repository root path must be absolute".into());
        }
        Ok(())
    }

    pub(crate) fn campaign_controls(
        &self,
    ) -> Result<Option<crate::campaign_controls::Controls>, String> {
        self.campaign_controls
            .as_deref()
            .map(|path| {
                crate::campaign_controls::Controls::new(path, self.implementation_work.as_deref())
            })
            .transpose()
    }

    pub(crate) fn recovery_config(
        &self,
    ) -> Result<Option<crate::dispatch_recovery::RecoveryConfig>, String> {
        if self.dispatch_recovery.is_some() && self.implementation_work.is_none() {
            return Err("dispatch recovery requires implementation work".to_owned());
        }
        self.dispatch_recovery
            .as_deref()
            .map(crate::dispatch_recovery::RecoveryConfig::load)
            .transpose()
    }

    fn load_implementation_bound_profile<T>(
        &self,
        path: Option<&std::path::Path>,
        load: fn(&std::path::Path) -> Result<T, String>,
        db_path: fn(&T) -> &std::path::Path,
        label: &str,
    ) -> Result<Option<T>, String> {
        let Some(path) = path else {
            return Ok(None);
        };
        let profile = load(path)?;
        if self.implementation_work.as_deref() != Some(db_path(&profile)) {
            return Err(format!("{label} requires the same implementation database"));
        }
        Ok(Some(profile))
    }

    pub(crate) fn native_runtime_config(
        &self,
    ) -> Result<Option<crate::runtime_evidence::RuntimeEvidenceProfile>, String> {
        self.load_implementation_bound_profile(
            self.native_runtime_evidence.as_deref(),
            crate::runtime_evidence::RuntimeEvidenceProfile::load,
            |profile| profile.implementation_database.as_path(),
            "native runtime evidence",
        )
    }

    pub(crate) fn execution_artifacts_config(
        &self,
    ) -> Result<Option<crate::execution_artifacts::ExecutionArtifactsProfile>, String> {
        self.load_implementation_bound_profile(
            self.execution_artifacts.as_deref(),
            crate::execution_artifacts::ExecutionArtifactsProfile::load,
            |profile| profile.implementation_database.as_path(),
            "execution artifacts",
        )
    }
}

/// Load the optional review profile and merge access declarations exactly once
/// so `check` and `serve` admit the same runtime inputs.
pub(crate) fn load_review_profile(
    options: &Options,
    access_agents: std::collections::BTreeMap<String, crate::access::AgentDeclaration>,
) -> Result<Option<crate::code_review::Profile>, String> {
    let mut review_profile = options
        .code_review
        .as_deref()
        .map(crate::code_review::Profile::load)
        .transpose()?;
    if let Some(profile) = &mut review_profile {
        for (principal, declaration) in access_agents {
            profile.merge_agent(
                principal,
                kiln_review_core::change_review::AgentIdentity {
                    harness: declaration.harness,
                    model: declaration.model,
                },
            )?;
        }
    }
    Ok(review_profile)
}

// r[impl kiln.web.deploy.runtime]
/// Admit startup inputs without creating state, binding listeners or contacting providers.
pub fn check(path: &std::path::Path) -> Result<(), String> {
    check_with_options(path, &Options::default())
}

pub fn check_with_options(path: &std::path::Path, options: &Options) -> Result<(), String> {
    let profile = crate::profile::ServiceProfile::load(path)?;
    options.observation_inputs()?;
    options.lattice_sources()?;
    options.lattice_draft_owner()?;
    options.cairn_authoring()?;
    let _controls = options.campaign_controls()?;
    let _recovery = options.recovery_config()?;
    let _native_runtime = options.native_runtime_config()?;
    let _execution_artifacts = options.execution_artifacts_config()?;
    let access = options.access_profile()?;
    let access_agents = access.agent_bindings();
    let _credentials = crate::auth::Credentials::load(&profile, access)?;
    let _automation = options.automation_profile()?;
    admit_runbooks(&profile, options)?;
    admit_optional_profiles(&profile, options, access_agents)?;
    let _tls = super::runtime::tls_config(&profile)?;
    super::admission::runtime_inputs(&profile)
}

pub(crate) fn admit_runbooks(
    profile: &crate::profile::ServiceProfile,
    options: &Options,
) -> Result<(), String> {
    if let Some(runbooks_path) = options.runbooks.as_deref() {
        let runbooks = crate::runbooks::RunbookRegistry::load(runbooks_path)?;
        runbooks.admit_for_service(profile)?;
        if let Some(runbooks_dir) = options.runbooks_dir.as_deref() {
            crate::runbooks::bundle::verify_registry_bundles(runbooks_dir, &runbooks)?;
        }
    }
    Ok(())
}

fn admit_optional_profiles(
    profile: &crate::profile::ServiceProfile,
    options: &Options,
    access_agents: std::collections::BTreeMap<String, crate::access::AgentDeclaration>,
) -> Result<(), String> {
    let _cobs = options
        .cobs
        .as_deref()
        .map(crate::cobs::Profile::load)
        .transpose()?;
    let _sources = options
        .sources
        .as_deref()
        .map(crate::sources::Profile::load)
        .transpose()?;
    let _reviews = options
        .reviews
        .as_deref()
        .map(crate::reviews::Profile::load)
        .transpose()?;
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
    let _work = crate::work::Workspace::new(
        options
            .work
            .as_deref()
            .map(crate::work::Profile::load)
            .transpose()?,
    )?;
    let review_profile = load_review_profile(options, access_agents)?;
    let mut code_review = crate::code_review::Workspace::for_service(review_profile, profile)?;
    code_review.configure_previews(options.artifact_previews.as_deref())?;
    code_review.configure_preview_observations(options.preview_observations.as_deref())?;
    if let Some(cache) = &cache {
        cache.preflight_for(profile)?;
    }
    if let Some(workers) = &workers {
        workers.preflight_for(profile)?;
    }
    Ok(())
}
