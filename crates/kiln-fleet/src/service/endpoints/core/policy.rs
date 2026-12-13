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
                autonomous_rollout_enabled: false,
                autonomous_rollout_checkout: None,
                speculative_admission_mode:
                    kiln_fleet_core::live_policy::SpeculativeAdmissionMode::DryRunPlanOnly,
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
            autonomous_rollout_enabled: None,
            autonomous_rollout_checkout: None,
            speculative_admission_mode: None,
            tick_ms: None,
            workload_identity_audiences: None,
            reload_from_disk: true,
        };
        self.apply_live_policy_with_optional_disk(&patch, now_ms)
    }

    pub(in crate::gateway) fn resolve_live_policy_patch(
        &self,
        inline_patch: &kiln_fleet_core::live_policy::LivePolicyPatch,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyPatch, String> {
        kiln_fleet_core::live_policy::validate_live_policy_patch(inline_patch)
            .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
        let mut effective_patch = if inline_patch.reload_from_disk {
            self.merge_disk_policy_patch(inline_patch)?
        } else {
            inline_patch.clone()
        };
        effective_patch.reload_from_disk = false;
        Ok(effective_patch)
    }

    pub(in crate::gateway) fn apply_resolved_live_policy_patch(
        &self,
        effective_patch: &kiln_fleet_core::live_policy::LivePolicyPatch,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyState, String> {
        let mut guard = self
            .live_policy
            .write()
            .map_err(|_| "live_policy_lock: live policy lock is poisoned".to_owned())?;
        let next =
            kiln_fleet_core::live_policy::apply_live_policy_patch(&guard, effective_patch, now_ms)
                .map_err(|diagnostic| format!("{}: {}", diagnostic.code, diagnostic.message))?;
        if let Some(audiences) = &effective_patch.workload_identity_audiences {
            self.update_workload_issuer_audiences(audiences)?;
        }
        *guard = next.clone();
        drop(guard);
        let persist_policy = next.clone();
        self.controls
            .mutate(|controls| {
                controls.live_policy = Some(persist_policy);
                Ok(())
            })
            .map_err(|err| format!("live_policy_persist: {err}"))?;
        Ok(next)
    }

    pub(in crate::gateway) fn install_replicated_live_policy(
        &self,
        next: kiln_fleet_core::live_policy::LivePolicyState,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyState, String> {
        let audiences = next.workload_identity_audiences.as_deref().unwrap_or(&[]);
        self.update_workload_issuer_audiences(audiences)?;
        let mut guard = self
            .live_policy
            .write()
            .map_err(|_| "live_policy_lock: live policy lock is poisoned".to_owned())?;
        *guard = next.clone();
        drop(guard);
        let persist_policy = next.clone();
        self.controls
            .mutate(|controls| {
                controls.live_policy = Some(persist_policy);
                Ok(())
            })
            .map_err(|err| format!("live_policy_persist: {err}"))?;
        Ok(next)
    }

    pub(in crate::gateway) fn replace_live_policy(
        &self,
        policy: kiln_fleet_core::live_policy::LivePolicyState,
    ) {
        let audiences = policy.workload_identity_audiences.as_deref().unwrap_or(&[]);
        let _ = self.update_workload_issuer_audiences(audiences);
        if let Ok(mut guard) = self.live_policy.write() {
            *guard = policy;
        }
    }

    pub(in crate::gateway) fn apply_live_policy_with_optional_disk(
        &self,
        inline_patch: &kiln_fleet_core::live_policy::LivePolicyPatch,
        now_ms: u64,
    ) -> Result<kiln_fleet_core::live_policy::LivePolicyState, String> {
        let effective_patch = self.resolve_live_policy_patch(inline_patch)?;
        self.apply_resolved_live_policy_patch(&effective_patch, now_ms)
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
            autonomous_rollout_enabled: inline_patch
                .autonomous_rollout_enabled
                .or(Some(disk_config.autonomous_rollout_enabled)),
            autonomous_rollout_checkout: inline_patch.autonomous_rollout_checkout.clone().or_else(
                || {
                    Some(
                        disk_config
                            .autonomous_rollout_checkout
                            .as_ref()
                            .map(|path| path.to_string_lossy().into_owned()),
                    )
                },
            ),
            speculative_admission_mode: inline_patch
                .speculative_admission_mode
                .or(Some(disk_config.speculative_admission_mode)),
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

    /// Shared `WatchHub` delivering typed `fleet_watch_log` delta JSON strings.
    #[must_use]
    pub fn watch_hub(&self) -> kiln_http_shell::watch_hub::WatchHub<String> {
        match self.watch_hub.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Replace the active `WatchHub` (e.g. when `serve_async_with_config` or
    /// `run_async_listeners` binds a shared hub with explicit capacity bounds).
    pub fn set_watch_hub(&self, hub: kiln_http_shell::watch_hub::WatchHub<String>) {
        match self.watch_hub.write() {
            Ok(mut guard) => *guard = hub,
            Err(mut poisoned) => **poisoned.get_mut() = hub,
        }
    }

    fn publish_pending_watch_events(&self) {
        if !self.store.database.exists() {
            return;
        }
        let Ok(mut last_rv) = self.watch_publish_rv.lock() else {
            return;
        };
        let hub = self.watch_hub();
        if hub.active_subscribers() == 0 {
            if let Some(head_rv) = self.read_head_rv_fast() {
                *last_rv = (*last_rv).max(head_rv);
            }
            return;
        }
        let Ok(mut pool) = self.open("GET /v1/watch") else {
            return;
        };
        let Ok(implementer) = crate::gateway::core::checked_out_mut(&mut pool) else {
            return;
        };
        let outcome = match implementer.fleet_watch_since(*last_rv) {
            Ok(outcome) => outcome,
            Err(error) => {
                crate::log::warn(
                    "watch.publish_failed",
                    serde_json::json!({ "error": error }),
                );
                return;
            }
        };
        match outcome {
            Ok((head_rv, events)) => {
                publish_watch_batch(&hub, &mut last_rv, head_rv, &events);
            }
            Err(kiln_fleet_core::watch::WatchError::TooOld {
                oldest_rv,
                current_head_rv,
                ..
            }) => {
                let fallback_cursor = oldest_rv.saturating_sub(1);
                if let Ok(Ok((head_rv, events))) = implementer.fleet_watch_since(fallback_cursor) {
                    publish_watch_batch(&hub, &mut last_rv, head_rv, &events);
                } else {
                    *last_rv = (*last_rv).max(current_head_rv);
                }
            }
            Err(kiln_fleet_core::watch::WatchError::CursorAhead {
                current_head_rv, ..
            }) => {
                *last_rv = current_head_rv;
            }
            Err(kiln_fleet_core::watch::WatchError::InvalidEvent { field, message }) => {
                crate::log::warn(
                    "watch.publish_failed",
                    serde_json::json!({ "field": field, "error": message }),
                );
            }
        }
    }

    fn read_head_rv_fast(&self) -> Option<u64> {
        if let Some(rv) = self.store.fleet_head_rv_read_only() {
            return Some(rv);
        }
        let mut pool = self.open("GET /v1/watch").ok()?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool).ok()?;
        implementer.fleet_head_rv().ok()
    }

    /// Wake all threads long-polling `/v1/watch` or `/v1/version`, and publish
    /// committed `fleet_watch_log` delta events onto the shared `WatchHub`.
    pub fn notify_watch(&self) {
        self.publish_pending_watch_events();
        let (lock, cvar) = &*self.watch_notifier;
        if let Ok(mut epoch) = lock.lock() {
            *epoch = epoch.wrapping_add(1);
            // Bumped under the same mutex as the condvar epoch so the two
            // views never disagree on order; async subscribers wake here.
            self.watch_epoch_tx.send_replace(*epoch);
            cvar.notify_all();
        }
    }

    /// Current watch epoch, read without taking the notifier mutex.
    pub(in crate::gateway) fn watch_epoch(&self) -> u64 {
        *self.watch_epoch_tx.borrow()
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

fn publish_watch_batch(
    hub: &kiln_http_shell::watch_hub::WatchHub<String>,
    last_rv: &mut u64,
    head_rv: u64,
    events: &[kiln_fleet_core::watch::WatchEvent],
) {
    for event in events {
        match serde_json::to_string(event) {
            Ok(encoded) => {
                let _delivered = hub.publish(encoded);
            }
            Err(error) => {
                crate::log::warn(
                    "watch.encode_failed",
                    serde_json::json!({ "rv": event.rv, "error": error.to_string() }),
                );
            }
        }
    }
    let max_event_rv = events.last().map_or(head_rv, |ev| ev.rv);
    *last_rv = (*last_rv).max(head_rv).max(max_event_rv);
}
