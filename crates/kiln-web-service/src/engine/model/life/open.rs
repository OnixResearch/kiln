impl crate::engine::Engine {
    pub fn open(profile: crate::profile::ServiceProfile) -> Result<Self, String> {
        profile.admit()?;
        let mut ports: std::collections::BTreeMap<
            String,
            Box<dyn kiln_provider_api::WorkflowPort + Send>,
        > = std::collections::BTreeMap::new();
        for project in &profile.projects {
            if ports.len() >= profile.bounds.max_projects {
                return Err("project port bound exceeded".into());
            }
            let lattice = project.lattice(profile.bounds.max_runs)?;
            let exchange = kiln_adapter_lattice::UnixWorkflowExchange::new(
                project.workflow.socket_path.clone(),
                project.transport()?,
                lattice.contract.clone(),
                profile.bounds.max_runs,
            )
            .map_err(|_| "workflow transport could not be admitted")?;
            let port = kiln_adapter_lattice::LatticeAdapter::new(lattice, exchange)
                .map_err(|_| "workflow adapter could not be admitted")?;
            ports.insert(project.id.clone(), Box::new(port));
        }
        Self::open_with_ports(profile, ports)
    }

    pub fn open_with_ports(
        profile: crate::profile::ServiceProfile,
        ports: std::collections::BTreeMap<String, Box<dyn kiln_provider_api::WorkflowPort + Send>>,
    ) -> Result<Self, String> {
        profile.admit()?;
        if ports.len() != profile.projects.len() {
            return Err("workflow port set differs from reviewed projects".into());
        }
        for project in &profile.projects {
            let expected = project.execution_capabilities(profile.bounds.max_runs)?;
            if ports
                .get(&project.id)
                .is_none_or(|port| port.profile() != &expected)
            {
                return Err("workflow port capabilities differ from reviewed project".into());
            }
        }
        let feeds_token = profile
            .feeds
            .as_ref()
            .map(|feeds| {
                crate::cfgmodel::read_token(&feeds.token_file).and_then(|bytes| {
                    String::from_utf8(bytes).map_err(|_| "feed credential is not UTF-8".to_string())
                })
            })
            .transpose()?
            .map(zeroize::Zeroizing::new);
        let (store, state, lock) = crate::engine::model::store::Store::open(&profile)?;
        // r[impl kiln.storage.web_lock_free_io]
        let ports = ports
            .into_iter()
            .map(|(project_id, port)| {
                (
                    project_id,
                    std::sync::Arc::new(std::sync::Mutex::new(port)),
                )
            })
            .collect();
        let read_cache = crate::engine::snapshot::ReadCache::new(state.version);
        let mut engine = Self {
            profile,
            store,
            state,
            ports,
            known: std::collections::BTreeSet::new(),
            storage_failed: false,
            automation_profile: None,
            runbook_profile: None,
            runbooks_path: None,
            runbooks_dir: None,
            cache_store: None,
            worker_status: None,
            automation_affected: None,
            pending_untrusted: None,
            feeds_token,
            fleet_claims: crate::engine::FleetClaimsSnapshot::Unconfigured,
            defer_port_io: false,
            pre_refresh_outcome: None,
            pending_control: None,
            pending_finishes: Vec::new(),
            pending_supersede_cancels: Vec::new(),
            in_flight_dispatches: std::collections::BTreeSet::new(),
            in_flight_controls: std::collections::BTreeSet::new(),
            read_cache,
            _lock: lock,
        };
        engine.recover_stale_summary_notifications()?;
        Ok(engine)
    }
}
