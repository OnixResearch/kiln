//! Autonomous swarm watchdog and quota/capacity failover pass inside [`super::Dispatcher`].

/// Default cadence (milliseconds) between automatic swarm watchdog passes.
pub(crate) const DEFAULT_SWARM_WATCHDOG_INTERVAL_MS: u64 = 15_000;

/// Default cooldown window (15 minutes) during which an exhausted model is not
/// re-selected for the same swarm member, preventing 2-model ping-pong loops.
pub(crate) const DEFAULT_EXHAUSTED_MODEL_COOLDOWN_MS: u64 = 15 * 60 * 1_000;

/// Hard upper bound on tracked `(swarm_id, member_name)` exhaustion entries.
const MAX_TRACKED_EXHAUSTED_MEMBERS: usize = 256;

/// Per-`(swarm_id, member_name)` map of `model -> exhausted_until_ms`.
pub(crate) type ExhaustedModelMap =
    std::collections::BTreeMap<(String, String), std::collections::BTreeMap<String, u64>>;

/// Ordered default fallback model list for autonomous swarm quota/capacity failover.
pub(crate) const DEFAULT_FAILOVER_MODELS: [&str; 4] = [
    "claude-sonnet-4-6",
    "claude-opus-4-6",
    "gpt-5.4",
    "gemini-2.5-pro",
];

/// Mutable cadence and failover state for the autonomous swarm watchdog pass.
#[derive(Debug)]
pub(super) struct SwarmWatchdogState {
    pub(super) last_ms: Option<u64>,
    pub(super) interval_ms: u64,
    pub(super) failover_models: Vec<String>,
    pub(super) failover_count: u64,
    pub(super) exhausted_models: ExhaustedModelMap,
    pub(super) exhausted_cooldown_ms: u64,
}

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
        let mut state = SwarmWatchdogState {
            last_ms: self.last_swarm_watchdog_ms,
            interval_ms: self.swarm_watchdog_interval_ms,
            failover_models: std::mem::take(&mut self.failover_models),
            failover_count: self.swarm_failover_count,
            exhausted_models: std::mem::take(&mut self.swarm_exhausted_models),
            exhausted_cooldown_ms: DEFAULT_EXHAUSTED_MODEL_COOLDOWN_MS,
        };
        run_autonomous_swarm_watchdog_step(&self.service, &mut self.store, &mut state, now_ms);
        self.last_swarm_watchdog_ms = state.last_ms;
        self.failover_models = state.failover_models;
        self.swarm_failover_count = state.failover_count;
        self.swarm_exhausted_models = state.exhausted_models;
    }
}

/// Run one bounded autonomous swarm watchdog & failover pass using the caller's
/// dedicated SQLite store connection, notifying `WatchHub` on mutation.
pub(super) fn run_autonomous_swarm_watchdog_step(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    state: &mut SwarmWatchdogState,
    now_ms: u64,
) {
    if let Some(last_ms) = state.last_ms
        && now_ms.saturating_sub(last_ms) < state.interval_ms
    {
        return;
    }
    state.last_ms = Some(now_ms);
    let runs = match store.fleet_swarms() {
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
        if process_one_swarm_run(service, store, state, &run, now_ms) {
            mutated = true;
        }
    }
    if mutated {
        service.notify_watch();
    }
}

fn process_one_swarm_run(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    state: &mut SwarmWatchdogState,
    run: &kiln_fleet_core::SwarmRun,
    now_ms: u64,
) -> bool {
    let (actions, has_post) = if service.cluster().is_some() {
        let path = format!("/v1/swarms/{}/watchdog", run.identity.as_str());
        match service.replicate_internal("POST", &path, b"", now_ms) {
            Ok(Some(response)) if (200..300).contains(&response.status) => {
                let actions: Vec<kiln_fleet_core::WatchdogAction> = response
                    .body
                    .get("actions")
                    .cloned()
                    .and_then(|val| serde_json::from_value(val).ok())
                    .unwrap_or_default();
                let has_post = response.body.get("post").is_some_and(|val| !val.is_null());
                (actions, has_post)
            }
            Ok(Some(response)) => {
                crate::log::warn(
                    "dispatch.swarm_watchdog_failed",
                    serde_json::json!({
                        "swarm": run.identity,
                        "observed_ms": now_ms,
                        "status": response.status,
                        "error": response.body,
                    }),
                );
                return false;
            }
            Ok(None) => return false,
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
        }
    } else {
        match store.fleet_swarm_watchdog(&run.identity, true, now_ms) {
            Ok((actions, post)) => (actions, post.is_some()),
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
        }
    };
    let mut mutated = has_post;
    if !actions.is_empty() {
        crate::log::info(
            "dispatch.swarm_watchdog",
            serde_json::json!({
                "swarm": run.identity,
                "actions": actions.len(),
                "recorded_post": has_post,
            }),
        );
    }
    for action in &actions {
        if try_auto_failover_action(service, store, state, &run.identity, action, now_ms) {
            mutated = true;
        }
    }
    mutated
}

fn try_auto_failover_action(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    state: &mut SwarmWatchdogState,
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
        kiln_fleet_core::WatchdogAction::CapacityFailoverCandidate { member, reason, .. } => {
            (member, reason)
        }
        kiln_fleet_core::WatchdogAction::WakeMember { .. }
        | kiln_fleet_core::WatchdogAction::DeadlockEscalation { .. }
        | kiln_fleet_core::WatchdogAction::StaleObservationEscalation { .. } => {
            return false;
        }
    };

    let current_model = store
        .fleet_swarm(swarm_id)
        .ok()
        .flatten()
        .and_then(|run| run.members.get(member_name).map(|m| m.model.clone()));
    let member_key = (swarm_id.as_str().to_owned(), member_name.clone());
    record_exhausted_model(
        &mut state.exhausted_models,
        &member_key,
        current_model.as_deref(),
        now_ms,
        state.exhausted_cooldown_ms,
    );
    let active_exhausted = active_exhausted_models(&state.exhausted_models, &member_key, now_ms);
    let Some(replacement_model) = pick_replacement_model(
        &state.failover_models,
        current_model.as_deref(),
        &active_exhausted,
    ) else {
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
    if service.cluster().is_some() {
        let Ok(body) = serde_json::to_vec(&request) else {
            return false;
        };
        let path = format!("/v1/swarms/{}/failover", swarm_id.as_str());
        return match service.replicate_internal("POST", &path, &body, now_ms) {
            Ok(Some(response)) if (200..300).contains(&response.status) => {
                state.failover_count = state.failover_count.saturating_add(1);
                crate::log::info(
                    "dispatch.swarm_failover",
                    serde_json::json!({
                        "swarm": swarm_id,
                        "member": member_name,
                        "replacement_model": replacement_model,
                    }),
                );
                true
            }
            Ok(Some(response)) => {
                crate::log::warn(
                    "dispatch.swarm_failover_failed",
                    serde_json::json!({
                        "swarm": swarm_id,
                        "member": member_name,
                        "replacement_model": replacement_model,
                        "status": response.status,
                        "error": response.body,
                    }),
                );
                false
            }
            Ok(None) => false,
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
        };
    }
    match store.fleet_swarm_failover(swarm_id, request, now_ms) {
        Ok((updated_member, _post)) => {
            state.failover_count = state.failover_count.saturating_add(1);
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

fn record_exhausted_model(
    exhausted_map: &mut ExhaustedModelMap,
    member_key: &(String, String),
    current_model: Option<&str>,
    now_ms: u64,
    cooldown_ms: u64,
) {
    // Prune expired cooldown entries across all tracked members.
    exhausted_map.retain(|_, models| {
        models.retain(|_, until_ms| *until_ms > now_ms);
        !models.is_empty()
    });
    let Some(model) = current_model.map(str::trim).filter(|m| !m.is_empty()) else {
        return;
    };
    if !exhausted_map.contains_key(member_key)
        && exhausted_map.len() >= MAX_TRACKED_EXHAUSTED_MEMBERS
        && let Some(oldest_key) = exhausted_map.keys().next().cloned()
    {
        exhausted_map.remove(&oldest_key);
    }
    let until_ms = now_ms.saturating_add(cooldown_ms.max(1));
    exhausted_map
        .entry(member_key.clone())
        .or_default()
        .insert(model.to_owned(), until_ms);
}

fn active_exhausted_models(
    exhausted_map: &ExhaustedModelMap,
    member_key: &(String, String),
    now_ms: u64,
) -> std::collections::BTreeSet<String> {
    exhausted_map
        .get(member_key)
        .map(|models| {
            models
                .iter()
                .filter(|(_, until_ms)| **until_ms > now_ms)
                .map(|(model, _)| model.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn pick_replacement_model(
    failover_models: &[String],
    current_model: Option<&str>,
    exhausted_models: &std::collections::BTreeSet<String>,
) -> Option<String> {
    failover_models
        .iter()
        .find(|candidate| {
            !candidate.is_empty()
                && current_model.is_none_or(|cur| cur != candidate.as_str())
                && !exhausted_models.contains(candidate.as_str())
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failover_walks_full_model_chain_without_ping_pong_and_recovers_after_cooldown() {
        let models: Vec<String> = DEFAULT_FAILOVER_MODELS
            .iter()
            .map(|m| (*m).to_owned())
            .collect();
        let mut exhausted = ExhaustedModelMap::new();
        let key = ("swarm-1".to_owned(), "worker-1".to_owned());
        let cooldown_ms = 60_000_u64;

        // Walk the entire 4-model chain in order without ever ping-ponging back!
        let mut current = "claude-sonnet-4-6".to_owned();
        let mut visited = vec![current.clone()];
        for step in 0..3_u64 {
            let t = 10_000 + step * 1_000;
            record_exhausted_model(&mut exhausted, &key, Some(&current), t, cooldown_ms);
            let active = active_exhausted_models(&exhausted, &key, t);
            let next = pick_replacement_model(&models, Some(&current), &active);
            assert!(next.is_some(), "expected fallback model at step {step}");
            if let Some(model) = next {
                assert!(
                    !visited.contains(&model),
                    "must not ping-pong back to {model}; visited={visited:?}"
                );
                visited.push(model.clone());
                current = model;
            }
        }
        assert_eq!(
            visited,
            vec![
                "claude-sonnet-4-6",
                "claude-opus-4-6",
                "gpt-5.4",
                "gemini-2.5-pro",
            ]
        );

        // Once the 4th model also exhausts inside the cooldown window -> None (fail closed!).
        let t_all = 13_000;
        record_exhausted_model(&mut exhausted, &key, Some(&current), t_all, cooldown_ms);
        let active_all = active_exhausted_models(&exhausted, &key, t_all);
        assert_eq!(
            pick_replacement_model(&models, Some(&current), &active_all),
            None
        );

        // After cooldown elapses for the earliest model, it becomes eligible again.
        let t_after = 10_000 + cooldown_ms + 1;
        let active_after = active_exhausted_models(&exhausted, &key, t_after);
        assert_eq!(
            pick_replacement_model(&models, Some(&current), &active_after).as_deref(),
            Some("claude-sonnet-4-6")
        );
    }
}
