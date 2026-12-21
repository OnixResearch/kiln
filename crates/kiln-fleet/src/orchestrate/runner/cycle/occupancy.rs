//! Host load observation, slot/taint filtering, and swarm claim mirroring.

pub(super) struct LoadSnapshot {
    pub(super) dispatch_occupancy: kiln_adapter_herdr::Occupancy,
    pub(super) raw_free_slots: u32,
    pub(super) total_unfiltered_slots: u32,
}

impl super::Dispatcher {
    pub(super) fn observe_host_load(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        config: &crate::config::FleetConfig,
        live_policy: &kiln_fleet_core::live_policy::LivePolicyState,
        controls: &crate::controls::FleetControls,
        now_ms: u64,
    ) -> LoadSnapshot {
        let mut session_counts = std::collections::BTreeMap::new();
        let mut occupancy = herdr.occupancy_with_session_counts(|machine, sessions| {
            session_counts.insert(machine.to_owned(), sessions);
        });
        let sampled_pressure =
            self.pressure_sampler
                .sample(&config.machine, herdr.inventory(), now_ms);
        occupancy.pressure.clone_from(&sampled_pressure);
        for (machine, load) in &occupancy.machines {
            let sessions = session_counts.get(machine).copied().flatten();
            self.service
                .record_machine_load(machine, sessions, load.clone());
            if let Some(pressure) = sampled_pressure.get(machine) {
                self.service
                    .record_machine_pressure(machine, pressure.clone());
            }
        }
        let mut dispatch_occupancy =
            crate::controls::filter_draining_occupancy(&occupancy, controls);
        self.apply_slot_overrides(&mut dispatch_occupancy, config, live_policy);
        self.apply_scheduling_taints(&mut dispatch_occupancy, &sampled_pressure);
        let raw_free_slots =
            self.compute_free_slots(herdr.inventory(), &dispatch_occupancy, config, live_policy);
        let total_unfiltered_slots =
            self.compute_free_slots(herdr.inventory(), &occupancy, config, live_policy);
        LoadSnapshot {
            dispatch_occupancy,
            raw_free_slots,
            total_unfiltered_slots,
        }
    }

    fn compute_free_slots(
        &self,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        occupancy: &kiln_adapter_herdr::Occupancy,
        config: &crate::config::FleetConfig,
        live_policy: &kiln_fleet_core::live_policy::LivePolicyState,
    ) -> u32 {
        super::super::helpers::routing::free_slots_with_overrides(
            inventory,
            occupancy,
            &config.dispatch.kinds,
            |machine| {
                live_policy
                    .machine_slot_overrides
                    .contains_key(machine)
                    .then(|| self.service.effective_machine_slots(machine))
            },
        )
    }

    fn apply_slot_overrides(
        &self,
        dispatch_occupancy: &mut kiln_adapter_herdr::Occupancy,
        config: &crate::config::FleetConfig,
        live_policy: &kiln_fleet_core::live_policy::LivePolicyState,
    ) {
        if live_policy.machine_slot_overrides.is_empty() {
            return;
        }
        let mut capped_out = std::collections::BTreeSet::new();
        for (machine, load) in &dispatch_occupancy.machines {
            if !live_policy.machine_slot_overrides.contains_key(machine) {
                continue;
            }
            let cap = self.service.effective_machine_slots(machine);
            let used = match load {
                kiln_adapter_herdr::MachineLoad::Available(counts) => config
                    .dispatch
                    .kinds
                    .iter()
                    .map(|kind| counts.get(kind).copied().unwrap_or(0))
                    .fold(0_u32, u32::saturating_add),
                kiln_adapter_herdr::MachineLoad::Unavailable(_) => u32::MAX,
            };
            if used >= cap {
                capped_out.insert(machine.clone());
            }
        }
        remove_machines(dispatch_occupancy, &capped_out);
    }

    fn apply_scheduling_taints(
        &mut self,
        dispatch_occupancy: &mut kiln_adapter_herdr::Occupancy,
        sampled_pressure: &std::collections::BTreeMap<String, kiln_adapter_herdr::HostPressure>,
    ) {
        let Ok(scheduling) = self.store.fleet_scheduling_state() else {
            return;
        };
        let policy = super::super::helpers::constants::default_pressure_policy();
        let cpu_shed = u8::try_from((policy.max_cpu_permille / 10).min(100))
            .unwrap_or(kiln_fleet_core::scheduling::DEFAULT_CPU_SHED_PCT);
        let mem_shed = u8::try_from((policy.max_memory_permille / 10).min(100))
            .unwrap_or(kiln_fleet_core::scheduling::DEFAULT_MEMORY_SHED_PCT);
        let mut rejected = std::collections::BTreeSet::new();
        for machine in dispatch_occupancy.machines.keys() {
            let pause = scheduling
                .pauses
                .get(machine)
                .cloned()
                .unwrap_or(kiln_fleet_core::scheduling::PauseState::Active);
            let mut taints = scheduling.taints.get(machine).cloned().unwrap_or_default();
            if let Some(pressure) = sampled_pressure.get(machine) {
                let cpu_pct = u8::try_from((pressure.cpu_permille / 10).min(100)).ok();
                let mem_pct = u8::try_from((pressure.memory_permille / 10).min(100)).ok();
                taints.extend(kiln_fleet_core::scheduling::synthesize_pressure_taints(
                    cpu_pct, mem_pct, cpu_shed, mem_shed,
                ));
            }
            if matches!(
                kiln_fleet_core::scheduling::evaluate_machine_placement(&pause, &taints, &[]),
                kiln_fleet_core::scheduling::SchedulingMatch::RejectHard { .. }
            ) {
                rejected.insert(machine.clone());
            }
        }
        remove_machines(dispatch_occupancy, &rejected);
    }

    // r[impl kiln.fleet.mirror]
    pub(super) fn mirror_swarm_claims(
        &mut self,
        window: Option<&[kiln_adapter_swarm::Article]>,
    ) -> Result<(), String> {
        let _mutated = run_mirror_swarm_claims(&self.service, &mut self.store, window)?;
        Ok(())
    }
}

/// Mirror pending claims to `swarm-news` and learn posted message IDs using
/// the caller's dedicated SQLite store connection, notifying `WatchHub` when
/// any mirror state mutation commits.
// r[impl kiln.fleet.mirror]
pub(super) fn run_mirror_swarm_claims(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    window: Option<&[kiln_adapter_swarm::Article]>,
) -> Result<bool, String> {
    let Some(swarm) = service.swarm.clone() else {
        return Ok(false);
    };
    let coordinator = service.config.machine.clone();
    let mut mutated = false;
    if let Some(articles) = window {
        mutated |= learn_swarm_message_ids(service, store, &swarm, articles, &coordinator)?;
    }
    for effect in store
        .fleet_pending_mirror(&coordinator)?
        .into_iter()
        .take(super::super::helpers::constants::MAX_MIRROR_POSTS_PER_TICK)
    {
        let (identity, is_release) = match &effect {
            kiln_fleet_core::ClaimEffect::PostClaim { identity, .. } => (identity.clone(), false),
            kiln_fleet_core::ClaimEffect::PostRelease { identity, .. } => (identity.clone(), true),
            kiln_fleet_core::ClaimEffect::CarveNotice { .. }
            | kiln_fleet_core::ClaimEffect::WaiterPing { .. } => continue,
        };
        let receipt = swarm.post(&effect);
        crate::log::info(
            "mirror.post",
            serde_json::json!({ "claim": identity, "release": is_release, "outcome": receipt.outcome.as_str() }),
        );
        if let Some(status) = crate::swarm::mirror_status(receipt) {
            let now_ms = (service.clock)();
            let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
                command: crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::MirrorObserved {
                    identity: identity.clone(),
                    release: is_release,
                    status: status.clone(),
                },
                coordinator: coordinator.clone(),
                foreign: Vec::new(),
            };
            match service.replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    store.fleet_claim(
                        kiln_fleet_core::ClaimCommand::MirrorObserved {
                            identity,
                            release: is_release,
                            status,
                        },
                        now_ms,
                        &coordinator,
                        &[],
                    )?;
                }
                Err(error) => return Err(error),
            }
            mutated = true;
        }
    }
    if mutated {
        service.notify_watch();
    }
    Ok(mutated)
}

fn learn_swarm_message_ids(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    swarm: &crate::swarm::SwarmLink,
    articles: &[kiln_adapter_swarm::Article],
    coordinator: &str,
) -> Result<bool, String> {
    let state = store.fleet_state()?;
    let mut mutated = false;
    for (identity, release, message_id) in
        crate::swarm::learned_message_ids(&state.claims, articles, swarm.own_address())
    {
        let now_ms = (service.clock)();
        let status = kiln_fleet_core::MirrorStatus::Posted {
            message_id: Some(message_id.clone()),
        };
        let op = crate::gateway::core::mux::dispatch_op::InternalDispatchOp::FleetClaim {
            command:
                crate::gateway::core::mux::dispatch_op::WireDispatchClaimCommand::MirrorObserved {
                    identity: identity.clone(),
                    release,
                    status: status.clone(),
                },
            coordinator: coordinator.to_owned(),
            foreign: Vec::new(),
        };
        let observed =
            match service.replicate_dispatch_op::<kiln_fleet_core::ClaimOutcome>(&op, now_ms) {
                Ok(Some(_)) => Ok(()),
                Ok(None) => store
                    .fleet_claim(
                        kiln_fleet_core::ClaimCommand::MirrorObserved {
                            identity: identity.clone(),
                            release,
                            status,
                        },
                        now_ms,
                        coordinator,
                        &[],
                    )
                    .map(|_| ()),
                Err(error) => Err(error),
            };
        match observed {
            Ok(_) => {
                mutated = true;
            }
            Err(error) => {
                crate::log::warn(
                    "mirror.learn_failed",
                    serde_json::json!({ "claim": identity, "error": error }),
                );
            }
        }
    }
    Ok(mutated)
}

fn remove_machines(
    occupancy: &mut kiln_adapter_herdr::Occupancy,
    excluded: &std::collections::BTreeSet<String>,
) {
    if excluded.is_empty() {
        return;
    }
    occupancy
        .machines
        .retain(|label, _| !excluded.contains(label));
    occupancy
        .pressure
        .retain(|label, _| !excluded.contains(label));
}
