//! Operator placement adapter. Requests reuse the native Herdr dispatcher;
//! the API never starts, stops, or resumes a provider session directly.

pub use kiln_fleet_core::placement::{MoveRequest, MoveSubmit, SplitRequest, SplitSubmit};

#[derive(Debug, serde::Serialize)]
pub struct Capabilities {
    pub split: bool,
    #[serde(rename = "move")]
    pub move_workload: bool,
    pub move_reason: &'static str,
    pub active_move: bool,
    pub active_move_reason: &'static str,
}

#[must_use]
pub fn capabilities(service: &crate::api::Service) -> Capabilities {
    let is_enabled = service.config.dispatch.enabled && service.herdr_client().is_some();
    let is_active_move_ready = crate::guest_move::active_move_prerequisites_satisfied(service);
    let active_move_reason = if is_active_move_ready {
        "Cloud Hypervisor live guest-move with Molten Raft (epoch, placement_fence) ownership fencing and live Lattice reconnect is enabled."
    } else if !service.config.active_move {
        "Active running guest move is disabled by configuration (active_move = false)."
    } else {
        "No configured owner can commit a fenced cross-host checkpoint handoff and resume."
    };
    Capabilities {
        split: is_enabled,
        move_workload: is_enabled,
        move_reason: if is_enabled {
            "Only unstarted reservations with no bound session can be rebound."
        } else {
            "The Herdr dispatch owner is not configured."
        },
        active_move: is_active_move_ready,
        active_move_reason,
    }
}

pub fn preview_move(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: MoveRequest,
    now_ms: u64,
) -> Result<kiln_fleet_core::placement::MovePlan, String> {
    Ok(prepare_move(service, store, &request, None, now_ms)?.plan)
}

pub fn submit_move(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    submission: MoveSubmit,
    now_ms: u64,
) -> Result<kiln_implementer::admission::MoveStatus, String> {
    let MoveSubmit {
        plan,
        attempt,
        fence,
        reservation,
        destination,
    } = submission;
    let request = MoveRequest {
        attempt,
        fence,
        reservation,
        destination,
    };
    if let Some(existing) = store.fleet_move_status(&plan, now_ms)? {
        if existing.plan.request != request {
            return Err("fleet_placement_changed: request does not match the retained move".into());
        }
        return Ok(existing);
    }
    prepare_move(service, store, &request, Some(&plan), now_ms)
}

pub fn status_move(
    store: &mut kiln_implementer::Implementer,
    identity: &kiln_types::ContentId,
    now_ms: u64,
) -> Result<kiln_implementer::admission::MoveStatus, String> {
    store
        .fleet_move_status(identity, now_ms)?
        .ok_or_else(|| "fleet_placement_unknown: no such reserved move".into())
}

fn prepare_move(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: &MoveRequest,
    expected: Option<&kiln_types::ContentId>,
    now_ms: u64,
) -> Result<kiln_implementer::admission::MoveStatus, String> {
    request
        .validate()
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    let herdr = service
        .herdr_client()
        .filter(|_| service.config.dispatch.enabled)
        .ok_or("fleet_placement_unavailable: the Herdr dispatch owner is not configured")?;
    let inventory = herdr.inventory();
    if inventory.machine(&request.destination).is_none() {
        return Err("fleet_placement_unavailable: destination is not enrolled".into());
    }
    // Observe only the requested host, never offer a fallback.
    let load = match herdr.list_agents(&request.destination) {
        Ok(agents) => {
            kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::count_occupancy(&agents))
        }
        Err(failure) => kiln_adapter_herdr::MachineLoad::Unavailable(failure),
    };
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused || controls.is_draining(&request.destination) {
        return Err(
            "fleet_placement_unavailable: fleet dispatch is paused or destination is draining"
                .into(),
        );
    }
    let mut admission = DestinationAdmission {
        inventory,
        occupancy: kiln_adapter_herdr::Occupancy {
            machines: [(request.destination.clone(), load)].into(),
            pressure: std::collections::BTreeMap::new(),
        },
        kinds: &service.config.dispatch.kinds,
    };
    store.fleet_prepare_move(request, expected, now_ms, |work, attempt, old| {
        let source = crate::orchestrate::runner::planned_machine(inventory, old, attempt, work)
            .ok_or("fleet_placement_source: no enrolled host matches the old reservation")?;
        let destination = admission.reserve(&request.destination, &work.repository)?;
        let workspace = crate::orchestrate::runner::interactive_plan(work, attempt, destination)
            .map_err(|error| format!("fleet_placement_source: {error}"))?
            .workspace
            .identity;
        Ok((source.label.clone(), workspace))
    })
}

pub fn preview(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: SplitRequest,
    now_ms: u64,
) -> Result<kiln_fleet_core::placement::SplitPlan, String> {
    Ok(prepare(service, store, &request, None, now_ms)?.plan)
}

pub fn submit(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: SplitSubmit,
    now_ms: u64,
) -> Result<kiln_implementer::admission::SplitStatus, String> {
    let units = SplitRequest {
        units: request.units,
    };
    let ordered = units
        .ordered()
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    if let Some(existing) = store.fleet_split_status(&request.plan, now_ms)? {
        if !existing.plan.matches_units(&ordered) {
            return Err(
                "fleet_placement_changed: submitted units do not match the reserved plan".into(),
            );
        }
        return Ok(existing);
    }
    prepare(service, store, &units, Some(&request.plan), now_ms)
}

pub fn status(
    _service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    identity: &kiln_types::ContentId,
    now_ms: u64,
) -> Result<kiln_implementer::admission::SplitStatus, String> {
    store
        .fleet_split_status(identity, now_ms)?
        .ok_or_else(|| "fleet_placement_unknown: no such reserved split".into())
}

fn prepare(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: &SplitRequest,
    expected: Option<&kiln_types::ContentId>,
    now_ms: u64,
) -> Result<kiln_implementer::admission::SplitStatus, String> {
    let ordered = request
        .ordered()
        .map_err(|error| format!("{}: {}", error.code, error.message))?;
    let herdr = service
        .herdr_client()
        .filter(|_| service.config.dispatch.enabled)
        .ok_or("fleet_placement_unavailable: the Herdr dispatch owner is not configured")?;
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused {
        return Err("fleet_placement_unavailable: fleet dispatch is paused".into());
    }
    let inventory = herdr.inventory();
    for unit in &ordered {
        if inventory.machine(&unit.destination).is_none() || controls.is_draining(&unit.destination)
        {
            return Err(format!(
                "fleet_placement_unavailable: destination {} is not enrolled or is draining",
                unit.destination
            ));
        }
    }
    let foreign = if let Some(swarm) = &service.swarm {
        let articles = swarm
            .refresh(now_ms)
            .map_err(|_| "fleet_placement_unavailable: foreign claim observations unavailable")?;
        crate::swarm::foreign_claims(&articles, swarm.own_address(), now_ms)
    } else {
        Vec::new()
    };
    let occupancy = crate::controls::filter_draining_occupancy(
        &herdr.occupancy(),
        &service.controls_snapshot(),
    );
    let mut admission = DestinationAdmission {
        inventory,
        occupancy,
        kinds: &service.config.dispatch.kinds,
    };
    let context = kiln_fleet_core::ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &foreign,
        coordinator: &service.config.machine,
    };
    store.fleet_prepare_split(
        request,
        expected,
        context,
        service.config.policy.claim_lease_ms,
        |unit, work, attempt| {
            let machine = admission.reserve(&unit.destination, &work.repository)?;
            crate::orchestrate::runner::interactive_plan(work, attempt, machine)
                .map_err(|error| format!("fleet_placement_source: {error}"))
        },
    )
}

struct DestinationAdmission<'a> {
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    occupancy: kiln_adapter_herdr::Occupancy,
    kinds: &'a [kiln_adapter_herdr::AgentKind],
}

impl<'a> DestinationAdmission<'a> {
    fn reserve(
        &mut self,
        destination: &str,
        repository: &str,
    ) -> Result<&'a kiln_adapter_herdr::HerdrMachine, String> {
        let unavailable = || {
            format!(
                "fleet_placement_unavailable: destination {destination} has no reachable compatible free slot or repository checkout"
            )
        };
        let machine = self
            .inventory
            .machine(destination)
            .filter(|machine| machine.checkout(repository).is_some())
            .ok_or_else(unavailable)?;
        let load = self
            .occupancy
            .machines
            .get_mut(destination)
            .ok_or_else(unavailable)?;
        let chosen = kiln_adapter_herdr::place(
            self.inventory,
            &kiln_adapter_herdr::Occupancy {
                machines: [(destination.to_owned(), load.clone())].into(),
                pressure: std::collections::BTreeMap::new(),
            },
            self.kinds,
        )
        .ok_or_else(unavailable)?;
        // The preview reserves capacity only within this snapshot. Native
        // dispatch independently checks current capacity before launch.
        let kiln_adapter_herdr::MachineLoad::Available(counts) = load else {
            return Err(unavailable());
        };
        *counts.entry(chosen.kind).or_default() += 1;
        Ok(machine)
    }
}
