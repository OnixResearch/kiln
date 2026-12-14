impl super::FleetConfig {
    /// Read, parse and validate one configuration file.
    ///
    /// # Errors
    /// Returns a bounded diagnostic for an unreadable, oversized, malformed, or invalid document.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = super::read_bounded(path, super::MAX_CONFIG_BYTES)?;
        let mut config = Self::from_json(&bytes)?;
        config.source_path = Some(path.to_path_buf());
        Ok(config)
    }

    /// Parse and validate one JSON document.
    ///
    /// # Errors
    /// Returns the parse or validation diagnostic.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let config: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("fleet configuration is malformed: {error}"))?;
        config.validate()?;
        Ok(config)
    }

    /// The configured swarm, when present and enabled.
    #[must_use]
    pub fn active_swarm(&self) -> Option<&kiln_adapter_swarm::SwarmConfig> {
        self.swarm.as_ref().filter(|swarm| swarm.enabled)
    }

    /// The configured Linear live claim mirror, when present and enabled.
    #[must_use]
    pub fn active_linear_mirror(&self) -> Option<&kiln_adapter_linear::mirror::LinearMirrorConfig> {
        self.linear_mirror.as_ref().filter(|mirror| mirror.enabled)
    }

    /// The configured Slurm cluster integration, when present and enabled.
    #[must_use]
    pub fn active_slurm(&self) -> Option<&super::SlurmFleetConfig> {
        self.slurm.as_ref().filter(|slurm| slurm.enabled)
    }

    /// Parsed listen addresses.
    ///
    /// # Errors
    /// Returns a diagnostic for an address that does not parse.
    pub fn listen_addresses(&self) -> Result<Vec<std::net::SocketAddr>, String> {
        self.listen
            .iter()
            .map(|value| {
                value
                    .parse::<std::net::SocketAddr>()
                    .map_err(|_| format!("listen address {value:?} is not ip:port"))
            })
            .collect()
    }

    /// Every machine the service can authenticate: the coordinator and each peer machine.
    #[must_use]
    pub fn machines(&self) -> std::collections::BTreeSet<&str> {
        std::iter::once(self.machine.as_str())
            .chain(self.peers.values().map(String::as_str))
            .chain(self.iroh_peers.values().map(String::as_str))
            .collect()
    }

    #[must_use]
    pub fn is_operator(&self, machine: &str) -> bool {
        self.operators.iter().any(|operator| operator == machine)
    }

    /// Validate the document alone.
    ///
    /// # Errors
    /// Returns the first violated rule.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != super::FLEET_CONFIG_SCHEMA {
            return Err(format!(
                "fleet configuration schema must be {}",
                super::FLEET_CONFIG_SCHEMA
            ));
        }
        if !super::machine_label(&self.machine) {
            return Err("machine must be a label [a-z0-9][a-z0-9-]*".to_owned());
        }
        self.validate_listen()?;
        let machines = self.machines();
        self.validate_peers_and_paths(&machines)?;
        self.validate_scheduling(&machines)?;
        self.validate_workload_and_runtime()?;
        self.validate_extensions()?;
        self.validate_policy()?;
        self.validate_dispatch()
    }

    fn validate_peers_and_paths(
        &self,
        machines: &std::collections::BTreeSet<&str>,
    ) -> Result<(), String> {
        if self.peers.len() > super::MAX_PEERS {
            return Err("too many peers".to_owned());
        }
        for (node, machine) in &self.peers {
            if !super::rules::node_name(node) {
                return Err(format!("peer node name {node:?} is invalid"));
            }
            if !super::machine_label(machine) {
                return Err(format!("peer machine {machine:?} is not a label"));
            }
        }
        if self.iroh_peers.len() > super::MAX_PEERS {
            return Err("too many iroh_peers".to_owned());
        }
        for (endpoint_hex, machine) in &self.iroh_peers {
            if let Err(error) = kiln_fleet_core::iroh_peer::IrohEndpointId::parse_hex(endpoint_hex)
            {
                return Err(format!(
                    "iroh peer endpoint id {endpoint_hex:?} is invalid: {error}"
                ));
            }
            if !super::machine_label(machine) {
                return Err(format!("iroh peer machine {machine:?} is not a label"));
            }
        }
        if self.operators.len() > super::MAX_OPERATORS {
            return Err("too many operators".to_owned());
        }
        let mut seen = std::collections::BTreeSet::new();
        for operator in &self.operators {
            if !machines.contains(operator.as_str()) || !seen.insert(operator.as_str()) {
                return Err(format!(
                    "operator {operator:?} is duplicated or not the coordinator or a peer machine"
                ));
            }
        }
        for (path, field) in [
            (&self.tailscale, "tailscale"),
            (&self.implementer.database, "implementer.database"),
            (&self.implementer.enrollment, "implementer.enrollment"),
            (&self.inventory, "inventory"),
        ] {
            super::rules::absolute(path, field)?;
        }
        self.validate_herdr_and_swarm(machines)
    }

    fn validate_herdr_and_swarm(
        &self,
        machines: &std::collections::BTreeSet<&str>,
    ) -> Result<(), String> {
        if let Some(core) = &self.herdr_core {
            super::rules::absolute(&core.socket, "herdr_core.socket")?;
            let mut aliases = std::collections::BTreeSet::new();
            if !super::valid_herdr_core_version(&core.version)
                || core.hosts.is_empty()
                || core.hosts.iter().any(|(host, alias)| {
                    !machines.contains(host.as_str())
                        || (!alias.is_empty() && !super::machine_label(alias))
                        || !aliases.insert(alias)
                })
            {
                return Err(
                    "herdr_core requires a generation-1 0.1.<patch> version and unique aliases for enrolled hosts"
                        .to_owned(),
                );
            }
        }
        if let Some(swarm) = &self.swarm {
            swarm.validate()?;
            self.validate_from(swarm)?;
        }
        if !super::rules::group_name(&self.decision_group) {
            return Err("decision_group is not a group name".to_owned());
        }
        if let Some(capture) = &self.capture {
            super::rules::validate_capture(capture)?;
        }
        if let Some(console_url) = &self.console_url {
            let _normalized = super::validate_console_url(console_url)?;
        }
        if self.repository_scan_roots.len() > super::MAX_REPOSITORY_SCAN_ROOTS {
            return Err(format!(
                "repository_scan_roots must name at most {} directories",
                super::MAX_REPOSITORY_SCAN_ROOTS
            ));
        }
        for root in &self.repository_scan_roots {
            super::rules::absolute(root, "repository_scan_roots")?;
        }
        Ok(())
    }

    fn validate_listen(&self) -> Result<(), String> {
        let allow_empty_tcp = self.iroh_listen
            && self.transport_policy == kiln_fleet_core::iroh_peer::TransportPolicy::IrohOnly;
        if (!allow_empty_tcp && self.listen.is_empty())
            || self.listen.len() > super::MAX_LISTEN_ADDRESSES
        {
            return Err(format!(
                "listen must name 1 to {} addresses",
                super::MAX_LISTEN_ADDRESSES
            ));
        }
        let addresses = self.listen_addresses()?;
        let mut seen = std::collections::BTreeSet::new();
        for address in addresses {
            if !seen.insert(address) {
                return Err(format!("listen address {address} is duplicated"));
            }
            if !(address.ip().is_loopback() || super::tailnet(address.ip())) {
                return Err(format!(
                    "listen address {address} is neither loopback nor a tailnet address"
                ));
            }
        }
        Ok(())
    }

    fn validate_from(&self, swarm: &kiln_adapter_swarm::SwarmConfig) -> Result<(), String> {
        let address = kiln_impl_core::swarm::from_address(&swarm.from).to_ascii_lowercase();
        let listed = self
            .machines()
            .into_iter()
            .chain(self.operators.iter().map(String::as_str));
        for machine in listed {
            if address == format!("{machine}@{}", super::SWARM_LOCAL_DOMAIN) {
                return Err(format!(
                    "swarm.from must be Kiln's own address, not machine {machine}'s"
                ));
            }
        }
        Ok(())
    }

    fn validate_policy(&self) -> Result<(), String> {
        let policy = &self.policy;
        policy
            .fleet()
            .validate()
            .map_err(|error| format!("policy: {}", error.message))?;
        let lease = kiln_fleet_core::MIN_CLAIM_LEASE_MS..=kiln_fleet_core::MAX_CLAIM_LEASE_MS;
        if !lease.contains(&policy.claim_lease_ms)
            || !lease.contains(&policy.max_claim_lease_ms)
            || policy.claim_lease_ms > policy.max_claim_lease_ms
        {
            return Err(format!(
                "policy claim leases must lie within {}..={} ms with claim_lease_ms <= max_claim_lease_ms",
                kiln_fleet_core::MIN_CLAIM_LEASE_MS,
                kiln_fleet_core::MAX_CLAIM_LEASE_MS
            ));
        }
        Ok(())
    }

    fn validate_dispatch(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        if self.dispatch.kinds.iter().any(|kind| !seen.insert(*kind)) {
            return Err("dispatch.kinds has a duplicate kind".to_owned());
        }
        if self.dispatch.cairn_auto_import_interval_ms < super::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS {
            return Err(format!(
                "dispatch.cairn_auto_import_interval_ms must be at least {}",
                super::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS
            ));
        }
        if self.dispatch.enabled {
            if self.dispatch.kinds.is_empty() {
                return Err("dispatch.kinds must name a kind when dispatch is enabled".to_owned());
            }
            if self.capture.is_none() {
                return Err("dispatch requires capture configuration".to_owned());
            }
        }
        Ok(())
    }
}
