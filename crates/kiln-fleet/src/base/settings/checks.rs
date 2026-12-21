impl super::FleetConfig {
    pub(super) fn validate_scheduling(
        &self,
        machines: &std::collections::BTreeSet<&str>,
    ) -> Result<(), String> {
        if self.disruption_budgets.len() > super::MAX_DISRUPTION_BUDGETS {
            return Err(format!(
                "disruption_budgets must name at most {} entries",
                super::MAX_DISRUPTION_BUDGETS
            ));
        }
        let mut budget_names = std::collections::BTreeSet::new();
        for budget in &self.disruption_budgets {
            if budget.name.is_empty()
                || budget.name.len() > super::MAX_SCHEDULING_NAME_BYTES
                || budget.name.chars().any(char::is_control)
            {
                return Err(format!(
                    "disruption budget name {:?} is invalid",
                    budget.name
                ));
            }
            if !budget_names.insert(budget.name.as_str()) {
                return Err(format!("disruption budget {:?} is duplicated", budget.name));
            }
            if budget.hosts.is_empty() {
                return Err(format!(
                    "disruption budget {:?} must name at least one host",
                    budget.name
                ));
            }
            for host in &budget.hosts {
                if !machines.contains(host.as_str()) {
                    return Err(format!(
                        "disruption budget {:?} names unknown host {host:?}",
                        budget.name
                    ));
                }
            }
        }
        for (host, taints) in &self.taints {
            if !machines.contains(host.as_str()) {
                return Err(format!("taints names unknown host {host:?}"));
            }
            if taints.len() > super::MAX_TAINTS_PER_MACHINE {
                return Err(format!(
                    "host {host:?} defines more than {} taints",
                    super::MAX_TAINTS_PER_MACHINE
                ));
            }
            for taint in taints {
                if taint.key.is_empty()
                    || taint.key.len() > super::MAX_SCHEDULING_NAME_BYTES
                    || taint.key.chars().any(char::is_control)
                    || taint.value.len() > super::MAX_SCHEDULING_NAME_BYTES
                    || taint.value.chars().any(char::is_control)
                {
                    return Err(format!("taint on host {host:?} has invalid key or value"));
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_workload_and_runtime(&self) -> Result<(), String> {
        if let Some(key_path) = &self.workload_identity_key_path {
            super::rules::absolute(key_path, "workload_identity_key_path")?;
        }
        if let Some(key_path) = &self.iroh_secret_key_path {
            super::rules::absolute(key_path, "iroh_secret_key_path")?;
        }
        if let Some(raw_bind) = &self.iroh_bind_addr {
            raw_bind.parse::<std::net::SocketAddr>().map_err(|_| {
                format!("iroh_bind_addr {raw_bind:?} is not a valid ip:port socket address")
            })?;
        }
        if let Some(issuer) = &self.workload_identity_issuer {
            let _doc = kiln_fleet_core::workload_identity::build_oidc_discovery(issuer)
                .map_err(|diag| format!("workload_identity_issuer: {}", diag.message))?;
        }
        if self.workload_identity_audiences.len()
            > kiln_fleet_core::workload_identity::MAX_AUDIENCE_ALLOWLIST
        {
            return Err(format!(
                "workload_identity_audiences must name at most {} audiences",
                kiln_fleet_core::workload_identity::MAX_AUDIENCE_ALLOWLIST
            ));
        }
        for audience in &self.workload_identity_audiences {
            if audience.is_empty()
                || audience.len() > kiln_fleet_core::workload_identity::MAX_CLAIM_FIELD_BYTES
                || audience.trim() != audience
                || audience.chars().any(char::is_control)
            {
                return Err(format!(
                    "workload_identity_audiences entry {audience:?} is invalid"
                ));
            }
        }
        if let Some(dir) = &self.autoscale_state_dir {
            super::rules::absolute(dir, "autoscale_state_dir")?;
        }
        if let Some(checkout) = &self.autonomous_rollout_checkout {
            super::rules::absolute(checkout, "autonomous_rollout_checkout")?;
            if checkout.to_str().is_none_or(|raw| {
                !kiln_fleet_core::live_policy::is_valid_rollout_checkout_path(raw)
            }) {
                return Err(
                    "autonomous_rollout_checkout must be a bounded UTF-8 absolute path without `..` or NUL/control chars"
                        .to_owned(),
                );
            }
        }
        if self.cloud_hypervisor_endpoints.len() > crate::guest_move::MAX_CH_ENDPOINTS {
            return Err(format!(
                "cloud_hypervisor_endpoints must name at most {} entries",
                crate::guest_move::MAX_CH_ENDPOINTS
            ));
        }
        let mut seen_ch_machines = std::collections::BTreeSet::new();
        for endpoint in &self.cloud_hypervisor_endpoints {
            if !super::machine_label(&endpoint.machine)
                || !seen_ch_machines.insert(endpoint.machine.as_str())
            {
                return Err(format!(
                    "cloud_hypervisor_endpoints machine {:?} is invalid or duplicated",
                    endpoint.machine
                ));
            }
            super::rules::absolute(
                &endpoint.api_socket,
                "cloud_hypervisor_endpoints.api_socket",
            )?;
            super::rules::absolute(
                &endpoint.snapshot_dir,
                "cloud_hypervisor_endpoints.snapshot_dir",
            )?;
            if endpoint.max_slots > kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP {
                return Err(format!(
                    "cloud_hypervisor_endpoints machine {:?} max_slots exceeds {}",
                    endpoint.machine,
                    kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP
                ));
            }
            if let Some(iface) = &endpoint.overlay_interface
                && (iface.trim().is_empty()
                    || iface.len() > kiln_fleet_core::guest_move::MAX_OVERLAY_ATTACHMENT_BYTES
                    || iface.chars().any(|c| c.is_control() || c.is_whitespace()))
            {
                return Err(format!(
                    "cloud_hypervisor_endpoints machine {:?} overlay_interface {:?} is invalid",
                    endpoint.machine, iface
                ));
            }
        }
        if let Some(raw_lattice) = &self.lattice_reconnect_endpoint {
            let _parsed = crate::guest_move::LatticeReconnectTarget::parse(raw_lattice)?;
        }
        if !self.aspen_placement_voters.is_empty() {
            if self.aspen_placement_voters.len() != 3 && self.aspen_placement_voters.len() != 5 {
                return Err(format!(
                    "aspen_placement_voters must contain 3 or 5 voters, got {}",
                    self.aspen_placement_voters.len()
                ));
            }
            let mut seen_voters = std::collections::BTreeSet::new();
            for voter in &self.aspen_placement_voters {
                if !super::machine_label(voter) || !seen_voters.insert(voter.as_str()) {
                    return Err(format!(
                        "aspen_placement_voters entry {voter:?} is invalid or duplicated"
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn validate_extensions(&self) -> Result<(), String> {
        if self.cairn_roots.len() > super::MAX_CAPTURE_REPOSITORIES {
            return Err(format!(
                "cairn_roots must name at most {} repositories",
                super::MAX_CAPTURE_REPOSITORIES
            ));
        }
        for (repo, root) in &self.cairn_roots {
            if repo != &repo.to_ascii_lowercase()
                || !super::rules::repository_name(repo)
                || repo.contains("..")
            {
                return Err(format!(
                    "cairn_roots repository {repo:?} must be canonical lowercase owner/repo"
                ));
            }
            super::rules::absolute(root, "cairn_roots")?;
        }
        if let Some(cairn_bin) = &self.cairn_executable {
            super::rules::absolute(cairn_bin, "cairn_executable")?;
        }
        if let Some(slurm) = &self.slurm {
            slurm.validate()?;
        }
        if self.user_hc_connections.len() > super::MAX_USER_HC_CONNECTIONS {
            return Err(format!(
                "user_hc_connections must name at most {} entries",
                super::MAX_USER_HC_CONNECTIONS
            ));
        }
        let mut seen_hc_ids = std::collections::BTreeSet::new();
        for (id, conn) in &self.user_hc_connections {
            conn.validate(id)?;
            let canonical = kiln_fleet_core::wire_types::HcConnectionId::parse(id)?.into_inner();
            if !seen_hc_ids.insert(canonical.clone()) {
                return Err(format!(
                    "user_hc_connections id `{canonical}` is duplicated"
                ));
            }
        }
        if self.merge_train_hooks.len() > super::MAX_MERGE_TRAIN_HOOKS {
            return Err(format!(
                "merge_train_hooks must name at most {} entries",
                super::MAX_MERGE_TRAIN_HOOKS
            ));
        }
        let mut seen_hook_ids = std::collections::BTreeSet::new();
        for hook in &self.merge_train_hooks {
            hook.validate()?;
            if !seen_hook_ids.insert(hook.id.as_str()) {
                return Err(format!("merge_train_hooks id {:?} is duplicated", hook.id));
            }
        }
        if let Some(linear_mirror) = &self.linear_mirror {
            linear_mirror
                .validate()
                .map_err(|error| format!("linear_mirror is invalid: {error:?}"))?;
        }
        Ok(())
    }
}
