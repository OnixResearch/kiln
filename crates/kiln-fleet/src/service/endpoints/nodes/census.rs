//! Live machine inventory, slot availability, pressure, drift, and core-observation projection.

use std::borrow::ToOwned;

struct MachineContext<'a> {
    fleet_state: &'a kiln_implementer::FleetState,
    active_by_machine: &'a std::collections::BTreeMap<String, Vec<serde_json::Value>>,
    herdr: Option<&'a kiln_adapter_herdr::HerdrClient>,
    controls: &'a crate::controls::FleetControls,
    observations:
        Option<&'a std::collections::BTreeMap<String, crate::gateway::core::MachineObservation>>,
    core: Option<&'a crate::gateway::core::HostObservations>,
    max_age_ms: u64,
    now_ms: u64,
}

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.aggregate_workspace]
    // r[impl kiln.fleet.herdr_core_observation]
    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn machines(&self, now_ms: u64) -> crate::gateway::core::Handled {
        let mut pool = self.open("GET /v1/machines")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let views = implementer
            .fleet_attempt_views(now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let fleet_state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let active_by_machine = collect_active_by_machine(&views, &fleet_state);
        let herdr = self.herdr_client();
        let controls = self.controls.snapshot();
        let observations = self.machine_observations.lock().ok();
        let core = self.core_observations.lock().ok();
        let max_age_ms = self
            .config
            .policy
            .tick_ms
            .saturating_mul(crate::gateway::core::MACHINE_STALE_TICKS);
        let ctx = MachineContext {
            fleet_state: &fleet_state,
            active_by_machine: &active_by_machine,
            herdr: herdr.as_ref(),
            controls: &controls,
            observations: observations.as_deref(),
            core: core.as_deref(),
            max_age_ms,
            now_ms,
        };
        let machines: Vec<serde_json::Value> = self
            .config
            .machines()
            .into_iter()
            .map(|machine| self.project_machine_entry(machine, &ctx))
            .collect();
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "machines": machines }),
        ))
    }

    fn project_machine_entry(&self, machine: &str, ctx: &MachineContext<'_>) -> serde_json::Value {
        let observation = ctx.observations.and_then(|rows| rows.get(machine));
        let observed_at_ms = observation.and_then(|row| row.observed_at_ms);
        let last_seen_at_ms = observation.and_then(|row| row.last_seen_at_ms);
        let sessions = observation.and_then(|row| row.sessions);
        let load = observation.and_then(|row| row.load.as_ref());
        let state =
            classify_observation_state(observed_at_ms, sessions, ctx.now_ms, ctx.max_age_ms);
        let inventory_machine = ctx
            .herdr
            .and_then(|client| client.inventory().machine(machine));
        let (is_available, slots, error) = crate::controls::project_machine_slots(
            state,
            inventory_machine,
            load,
            ctx.herdr.is_some(),
        );
        let drain = ctx.controls.drain_record(machine);
        let active_attempts = ctx
            .active_by_machine
            .get(machine)
            .cloned()
            .unwrap_or_else(Vec::new);
        let pause = ctx
            .fleet_state
            .machine_pauses
            .get(machine)
            .cloned()
            .unwrap_or(kiln_fleet_core::scheduling::PauseState::Active);
        let mut entry = serde_json::json!({
            "machine": machine,
            "placement_configured": observation.is_some(),
            "herdr_windows_configured": inventory_machine.is_some_and(|host| {
                machine == self.config.machine || host.herdr_machine.is_some()
            }),
            "observed_at_ms": observed_at_ms,
            "last_seen_at_ms": last_seen_at_ms,
            "state": state,
            "sessions": if state == "reporting" { sessions } else { None },
            "health": if is_available { "available" } else { "unavailable" },
            "error": error,
            "slots": slots,
            "active_attempts": active_attempts,
            "draining": drain.is_some()
                || matches!(pause, kiln_fleet_core::scheduling::PauseState::Paused { .. }),
            "drain_reason": drain.and_then(|record| record.reason.clone()),
            "drained_at_ms": drain.map(|record| record.updated_at_ms),
            "inventory": inventory_machine.map(crate::controls::project_inventory_machine),
        });
        self.attach_machine_extras(&mut entry, machine, &pause, observation, ctx);
        entry
    }

    fn attach_machine_extras(
        &self,
        entry: &mut serde_json::Value,
        machine: &str,
        pause: &kiln_fleet_core::scheduling::PauseState,
        observation: Option<&crate::gateway::core::MachineObservation>,
        ctx: &MachineContext<'_>,
    ) {
        let Some(obj) = entry.as_object_mut() else {
            return;
        };
        if matches!(
            pause,
            kiln_fleet_core::scheduling::PauseState::Paused { .. }
        ) {
            obj.insert("pause".to_owned(), serde_json::json!(pause));
        }
        let taints = ctx
            .fleet_state
            .machine_taints
            .get(machine)
            .cloned()
            .unwrap_or_else(Vec::new);
        if !taints.is_empty() {
            obj.insert("taints".to_owned(), serde_json::json!(taints));
        }
        let spec = ctx.fleet_state.machine_specs.get(machine);
        let status = ctx.fleet_state.machine_statuses.get(machine);
        if spec.is_some() || status.is_some() {
            let drift = kiln_fleet_core::drift::classify_machine_drift(
                spec,
                status,
                kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
                ctx.now_ms,
            );
            obj.insert("drift".to_owned(), serde_json::json!(drift));
        }
        if let Some(reading) = observation.and_then(|row| row.pressure.as_ref()) {
            attach_machine_pressure(obj, reading, ctx.now_ms);
        }
        if self
            .config
            .herdr_core
            .as_ref()
            .is_some_and(|config| config.hosts.contains_key(machine))
        {
            let core_view = ctx.core.map_or_else(
                || crate::gateway::core::HostObservations::empty().project(machine, ctx.now_ms),
                |view| view.project(machine, ctx.now_ms),
            );
            obj.insert("core".to_owned(), core_view);
        }
    }
}

fn collect_active_by_machine(
    views: &[kiln_fleet_core::AttemptView],
    fleet_state: &kiln_implementer::FleetState,
) -> std::collections::BTreeMap<String, Vec<serde_json::Value>> {
    let mut active_by_machine: std::collections::BTreeMap<String, Vec<serde_json::Value>> =
        std::collections::BTreeMap::new();
    for view in views {
        let session = fleet_state
            .sessions
            .sessions
            .values()
            .filter(|session| {
                session.attempt == view.attempt
                    && session.fence == view.fence
                    && !session.state.is_ended()
            })
            .max_by_key(|session| session.created_ms);
        if let Some(session) = session {
            let entry = serde_json::json!({
                "attempt": view.attempt,
                "fence": view.fence,
                "state": view.state,
                "kind": session.kind,
                "session": session.identity,
                "session_state": crate::gateway::core::diag::session_state_label(&session.state),
                "agent_name": session.agent_name,
            });
            active_by_machine
                .entry(session.machine.clone())
                .or_default()
                .push(entry);
        }
    }
    active_by_machine
}

fn classify_observation_state(
    observed_at_ms: Option<u64>,
    sessions: Option<usize>,
    now_ms: u64,
    max_age_ms: u64,
) -> &'static str {
    match observed_at_ms {
        None => "not_reporting",
        Some(at) if !now_ms.checked_sub(at).is_some_and(|age| age < max_age_ms) => "stale",
        Some(_) if sessions.is_none() => "unreachable",
        Some(_) => "reporting",
    }
}

fn attach_machine_pressure(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    reading: &kiln_adapter_herdr::HostPressure,
    now_ms: u64,
) {
    let pressure_policy = explicit_pressure_policy();
    let is_fresh = reading.is_fresh(now_ms, pressure_policy.stale_after_ms);
    obj.insert(
        "pressure".to_owned(),
        serde_json::json!({
            "cpu_permille": reading.cpu_permille,
            "memory_permille": reading.memory_permille,
            "gpu_permille": reading.gpu_permille,
            "observed_at_ms": reading.observed_at_ms,
            "fresh": is_fresh,
            "overloaded": is_fresh && reading.exceeds_ceiling(&pressure_policy),
            "score_permille": reading.composite_score_permille(),
        }),
    );
}

const fn explicit_pressure_policy() -> kiln_adapter_herdr::PressurePolicy {
    kiln_adapter_herdr::PressurePolicy {
        max_cpu_permille: kiln_adapter_herdr::DEFAULT_MAX_CPU_PERMILLE,
        max_memory_permille: kiln_adapter_herdr::DEFAULT_MAX_MEMORY_PERMILLE,
        max_gpu_permille: kiln_adapter_herdr::DEFAULT_MAX_GPU_PERMILLE,
        stale_after_ms: kiln_adapter_herdr::DEFAULT_PRESSURE_TTL_MS,
        rebalance_margin: kiln_adapter_herdr::DEFAULT_REBALANCE_SCORE_MARGIN,
        require_fresh_pressure: false,
    }
}
