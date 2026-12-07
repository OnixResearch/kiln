//! Autonomous swarm watchdog and quota/capacity failover pass inside [`super::Dispatcher`].

/// Default cadence (milliseconds) between automatic swarm watchdog passes.
pub(crate) const DEFAULT_SWARM_WATCHDOG_INTERVAL_MS: u64 = 15_000;

/// Ordered default fallback model list for autonomous swarm quota/capacity failover.
pub(crate) const DEFAULT_FAILOVER_MODELS: [&str; 4] = [
    "claude-sonnet-4-6",
    "claude-opus-4-6",
    "gpt-5.4",
    "gemini-2.5-pro",
];

impl super::Dispatcher {
    /// Override the automatic swarm watchdog cadence in milliseconds (`0` runs every tick).
    pub fn set_swarm_watchdog_interval_ms(&mut self, interval_ms: u64) {
        self.swarm_watchdog_interval_ms = interval_ms;
    }

    /// Override the ordered replacement model candidates used by automatic
    /// swarm failover when a member hits `PausedQuota` or capacity exhaustion.
    pub fn set_failover_models(&mut self, models: Vec<String>) {
        self.failover_models = models;
    }

    /// Total automatic swarm failovers applied by this dispatcher.
    #[must_use]
    pub const fn swarm_failover_count(&self) -> u64 {
        self.swarm_failover_count
    }

    /// Run `fleet_swarm_watchdog` and `fleet_swarm_failover` on active swarm runs
    /// at most once per `swarm_watchdog_interval_ms`.
    pub(super) fn autonomous_swarm_watchdog_step(&mut self, now_ms: u64) {
        if let Some(last_ms) = self.last_swarm_watchdog_ms
            && now_ms.saturating_sub(last_ms) < self.swarm_watchdog_interval_ms
        {
            return;
        }
        self.last_swarm_watchdog_ms = Some(now_ms);
        let runs = match self.store.fleet_swarms() {
            Ok(runs) => runs,
            Err(error) => {
                crate::log::warn(
                    "dispatch.swarm_watchdog_list_failed",
                    serde_json::json!({ "observed_ms": now_ms, "error": error }),
                );
                return;
            }
        };
        let mut mutated = false;
        for run in runs {
            if run.phase != kiln_fleet_core::SwarmRunPhase::Active {
                continue;
            }
            if self.process_one_swarm_run(&run, now_ms) {
                mutated = true;
            }
        }
        if mutated {
            self.service.notify_watch();
        }
    }

    fn process_one_swarm_run(
        &mut self,
        run: &kiln_fleet_core::SwarmRun,
        now_ms: u64,
    ) -> bool {
        let (actions, post) = match self.store.fleet_swarm_watchdog(&run.identity, true, now_ms) {
            Ok(res) => res,
            Err(error) => {
                crate::log::warn(
                    "dispatch.swarm_watchdog_failed",
                    serde_json::json!({
                        "swarm": run.identity,
                        "observed_ms": now_ms,
                        "error": error,
                    }),
                );
                return false;
            }
        };
        let mut mutated = post.is_some();
        if !actions.is_empty() {
            crate::log::info(
                "dispatch.swarm_watchdog",
                serde_json::json!({
                    "swarm": run.identity,
                    "actions": actions.len(),
                    "recorded_post": post.is_some(),
                }),
            );
        }
        for action in &actions {
            if self.try_auto_failover_action(&run.identity, action, now_ms) {
                mutated = true;
            }
        }
        mutated
    }

    fn try_auto_failover_action(
        &mut self,
        swarm_id: &kiln_types::ContentId,
        action: &kiln_fleet_core::WatchdogAction,
        now_ms: u64,
    ) -> bool {
        let (member_name, reason) = match action {
            kiln_fleet_core::WatchdogAction::QuotaFailoverCandidate {
                member,
                paused_reason,
                ..
            } => (member, paused_reason),
            kiln_fleet_core::WatchdogAction::CapacityFailoverCandidate {
                member, reason, ..
            } => (member, reason),
            kiln_fleet_core::WatchdogAction::WakeMember { .. }
            | kiln_fleet_core::WatchdogAction::DeadlockEscalation { .. }
            | kiln_fleet_core::WatchdogAction::StaleObservationEscalation { .. } => {
                return false;
            }
        };

        let current_model = self
            .store
            .fleet_swarm(swarm_id)
            .ok()
            .flatten()
            .and_then(|run| run.members.get(member_name).map(|m| m.model.clone()));
        let Some(replacement_model) = self.pick_replacement_model(current_model.as_deref()) else {
            crate::log::warn(
                "dispatch.swarm_failover_no_model",
                serde_json::json!({
                    "swarm": swarm_id,
                    "member": member_name,
                    "current_model": current_model,
                }),
            );
            return false;
        };
        let request = kiln_fleet_core::QuotaFailoverRequest {
            member: member_name.clone(),
            replacement_model: replacement_model.clone(),
            replacement_harness: None,
            replacement_host: None,
            reason: Some(reason.clone()),
        };
        match self.store.fleet_swarm_failover(swarm_id, request, now_ms) {
            Ok((updated_member, _post)) => {
                self.swarm_failover_count = self.swarm_failover_count.saturating_add(1);
                crate::log::info(
                    "dispatch.swarm_failover",
                    serde_json::json!({
                        "swarm": swarm_id,
                        "member": updated_member.name,
                        "replacement_model": replacement_model,
                        "failover_count": updated_member.failover_count,
                    }),
                );
                true
            }
            Err(error) => {
                crate::log::warn(
                    "dispatch.swarm_failover_failed",
                    serde_json::json!({
                        "swarm": swarm_id,
                        "member": member_name,
                        "replacement_model": replacement_model,
                        "error": error,
                    }),
                );
                false
            }
        }
    }

    fn pick_replacement_model(&self, current_model: Option<&str>) -> Option<String> {
        self.failover_models
            .iter()
            .find(|candidate| {
                !candidate.is_empty() && current_model.is_none_or(|cur| cur != candidate.as_str())
            })
            .cloned()
    }
}
