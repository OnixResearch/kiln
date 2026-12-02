//! Live policy hot-reload, workload identity key rotation, and watch notification.

impl crate::gateway::core::Service {
    /// Snapshot the current hot-reloaded live policy state.
    #[must_use]
    pub fn live_policy_snapshot(&self) -> kiln_fleet_core::live_policy::LivePolicyState {
        self.live_policy.read().map_or_else(
            |_| kiln_fleet_core::live_policy::LivePolicyState {
                generation: 0,
                machine_slot_overrides: std::collections::BTreeMap::new(),
                autonomous_reconcile: false,
                auto_remediate: false,
                tick_ms: None,
                workload_identity_audiences: None,
                updated_ms: 0,
            },
            |guard| guard.clone(),
        )
    }

    /// Effective slot ceiling for `machine`, checking live policy overrides
    /// before falling back to static Herdr inventory or Cloud Hypervisor endpoints.
    #[must_use]
    pub fn effective_machine_slots(&self, machine: &str) -> u32 {
        if let Ok(guard) = self.live_policy.read()
            && let Some(override_slots) = guard.machine_slot_overrides.get(machine)
        {
            return *override_slots;
        }
        if let Some(herdr) = self.herdr_client()
            && let Some(host) = herdr.inventory().machine(machine)
        {
            return host
                .agents
                .iter()
                .map(|agent| agent.slots)
                .fold(0_u32, u32::saturating_add);
        }
        if let Some(endpoint) = self
            .config
            .cloud_hypervisor_endpoints
            .iter()
            .find(|endpoint| endpoint.machine == machine)
        {
            return endpoint.max_slots;
        }
        0
    }

    /// Reload live policy overrides from `config.source_path` on disk, atomically
    /// updating `live_policy` and refreshing workload identity audiences if changed.
    ///
    /// Callable from both `POST /v1/config/reload` and `SIGHUP` in `kiln-fleet serve`.
    ///
    /// # Errors
    /// Returns a diagnostic if no `source_path` is configured, the disk file is
    /// unreadable/malformed/invalid, or lock/audience refresh fails.
    pub fn reload_config_from_disk(
        &self,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyState, String> {
        let patch = kiln_fleet_core::live_policy::LivePolicyPatch {
            machine_slots: Vec::new(),
            autonomous_reconcile: None,
            auto_remediate: None,
            tick_ms: None,
            workload_identity_audiences: None,
            reload_from_disk: true,
        };
        self.apply_live_policy_with_optional_disk(&patch, now_ms)
    }

    pub(in crate::gateway) fn apply_live_policy_with_optional_disk(
        &self,
        inline_patch: &kiln_fleet_core::live_policy::LivePolicyPatch,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyState, String> {
        kiln_fleet_core::live_policy::validate_live_policy_patch(inline_patch)
            .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;

        let effective_patch = if inline_patch.reload_from_disk {
            self.merge_disk_policy_patch(inline_patch)?
        } else {
            inline_patch.clone()
        };

        let mut guard = self
            .live_policy
            .write()
            .map_err(|_| "live_policy_lock: live policy lock is poisoned".to_owned())?;
        let next =
            kiln_fleet_core::live_policy::apply_live_policy_patch(&guard, &effective_patch, now_ms)
                .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
        if let Some(audiences) = &effective_patch.workload_identity_audiences {
            self.update_workload_issuer_audiences(audiences)?;
        }
        *guard = next.clone();
        Ok(next)
    }

    fn merge_disk_policy_patch(
        &self,
        inline_patch: &kiln_fleet_core::live_policy::LivePolicyPatch,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyPatch, String> {
        let Some(path) = self.config.source_path.as_deref() else {
            return Err(
                "live_policy_no_source_path: fleet configuration has no source_path on disk"
                    .to_owned(),
            );
        };
        let disk_config = crate::config::FleetConfig::load(path)
            .map_err(|error| format!("live_policy_disk_reload: {error}"))?;
        let mut merged_slots: std::collections::BTreeMap<String, u32> = disk_config
            .cloud_hypervisor_endpoints
            .iter()
            .map(|endpoint| (endpoint.machine.clone(), endpoint.max_slots))
            .collect();
        for entry in &inline_patch.machine_slots {
            merged_slots.insert(entry.machine.clone(), entry.max_slots);
        }
        let machine_slots: Vec<kiln_fleet_core::live_policy::LiveMachineSlotOverride> =
            merged_slots
                .into_iter()
                .map(
                    |(machine, max_slots)| kiln_fleet_core::live_policy::LiveMachineSlotOverride {
                        machine,
                        max_slots,
                    },
                )
                .collect();
        Ok(kiln_fleet_core::live_policy::LivePolicyPatch {
            machine_slots,
            autonomous_reconcile: inline_patch
                .autonomous_reconcile
                .or(Some(disk_config.autonomous_reconcile)),
            auto_remediate: inline_patch
                .auto_remediate
                .or(Some(disk_config.auto_remediate)),
            tick_ms: inline_patch.tick_ms.or(Some(disk_config.policy.tick_ms)),
            workload_identity_audiences: inline_patch
                .workload_identity_audiences
                .clone()
                .or_else(|| Some(disk_config.workload_identity_audiences.clone())),
            reload_from_disk: true,
        })
    }

    fn update_workload_issuer_audiences(&self, audiences: &[String]) -> Result<(), String> {
        let resolved: Vec<String> = if audiences.is_empty() {
            crate::workload_identity::DEFAULT_WORKLOAD_AUDIENCES
                .iter()
                .map(|audience| (*audience).to_owned())
                .collect()
        } else {
            audiences.to_vec()
        };
        let mut issuer = self
            .workload_issuer
            .lock()
            .map_err(|_| "workload_identity_lock: workload issuer lock is poisoned".to_owned())?;
        if issuer.policy().allowed_audiences == resolved {
            return Ok(());
        }
        let issuer_url = issuer.policy().issuer_url.clone();
        let refreshed = match &self.workload_identity_key_path {
            Some(path) => crate::workload_identity::WorkloadIdentityIssuer::load_or_create(
                path, issuer_url, resolved,
            )?,
            None => crate::workload_identity::WorkloadIdentityIssuer::new_ephemeral(
                issuer_url, resolved,
            )?,
        };
        *issuer = refreshed;
        Ok(())
    }

    /// Rotate the active Ed25519 workload identity signing key while keeping
    /// previously active public keys in JWKS for zero-downtime verification.
    ///
    /// # Errors
    /// Returns a diagnostic if the issuer lock is poisoned or key rotation/persistence fails.
    pub fn rotate_workload_identity_key(&self) -> Result<String, String> {
        let mut issuer = self
            .workload_issuer
            .lock()
            .map_err(|_| "workload_identity_lock: workload issuer lock is poisoned".to_owned())?;
        issuer.rotate_key(self.workload_identity_key_path.as_deref())
    }

    /// Wake all threads long-polling `/v1/watch` or `/v1/version`.
    pub fn notify_watch(&self) {
        let (lock, cvar) = &*self.watch_notifier;
        if let Ok(mut epoch) = lock.lock() {
            *epoch = epoch.wrapping_add(1);
            cvar.notify_all();
        }
    }

    pub(in crate::gateway) fn watch_epoch(&self) -> u64 {
        let (lock, _) = &*self.watch_notifier;
        lock.lock().map_or(0, |guard| *guard)
    }

    /// Wait on the in-process notifier until the epoch advances past `seen` or
    /// `deadline_ms` (from [`crate::runtime::now_monotonic_ms`]) elapses.
    pub(in crate::gateway) fn wait_watch_change(&self, seen: u64, deadline_ms: u64) -> Option<u64> {
        let remaining_ms = deadline_ms.checked_sub(crate::runtime::now_monotonic_ms())?;
        if remaining_ms == 0 {
            return None;
        }
        let remaining = std::time::Duration::from_millis(remaining_ms);
        let (lock, cvar) = &*self.watch_notifier;
        let Ok(guard) = lock.lock() else {
            return None;
        };
        let Ok((guard, _)) = cvar.wait_timeout_while(guard, remaining, |epoch| *epoch == seen)
        else {
            return None;
        };
        (*guard != seen).then_some(*guard)
    }
}
