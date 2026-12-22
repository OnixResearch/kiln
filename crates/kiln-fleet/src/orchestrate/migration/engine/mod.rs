//! Guest-move overview, preview, submission facade, status query, and source classification.

pub(super) mod drive;
mod exec;
pub(super) mod log;

/// Explicit runtime context required to classify a fleet session as a guest move source.
#[derive(Clone, Debug)]
pub struct FleetSourceContext {
    pub now_ms: u64,
    pub placement_version: u64,
    pub profile: kiln_fleet_core::guest_move::GuestCompatibilityProfile,
    pub vm: kiln_types::ContentId,
    pub is_guest: bool,
}

pub(super) fn map_core_error(code: &str, message: &str) -> String {
    let prefix = match code {
        "guest_move_stale" => "fleet_placement_stale",
        "guest_move_incompatible_destination" | "guest_move_same_host" => {
            "fleet_placement_unavailable"
        }
        _ => "fleet_placement_source",
    };
    format!("{prefix}: {code}: {message}")
}

fn has_two_host_kvm_endpoints(service: &crate::api::Service) -> bool {
    let eligible = service
        .config
        .cloud_hypervisor_endpoints
        .iter()
        .filter(|ep| ep.max_slots > 0)
        .count();
    eligible >= 2
}

fn has_valid_raft_voters(service: &crate::api::Service) -> bool {
    let voters = &service.config.aspen_placement_voters;
    if voters.len() != 3 && voters.len() != 5 {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    voters
        .iter()
        .all(|v| !v.trim().is_empty() && seen.insert(v.as_str()))
}

fn has_lattice_reconnect(service: &crate::api::Service) -> bool {
    service
        .config
        .lattice_reconnect_endpoint
        .as_deref()
        .is_some_and(|raw| super::lattice::LatticeReconnectTarget::parse(raw).is_ok())
}

/// Whether the service has all active-move runtime prerequisites configured
/// (active_move enabled, >=2 Cloud Hypervisor hosts, Raft voter quorum, and
/// live Lattice `/v1/guest-reconnect/handoff` endpoint).
#[must_use]
pub fn active_move_prerequisites_satisfied(service: &crate::api::Service) -> bool {
    service.config.active_move
        && has_two_host_kvm_endpoints(service)
        && has_valid_raft_voters(service)
        && has_lattice_reconnect(service)
}

fn construct_configured_live_provider(
    service: &crate::api::Service,
) -> Result<super::vmm::CloudHypervisorGuestMoveProvider, String> {
    let lattice_raw = service
        .config
        .lattice_reconnect_endpoint
        .as_deref()
        .ok_or_else(|| {
            "guest_move_config: lattice_reconnect_endpoint required for active_move".to_owned()
        })?;
    let lattice = super::lattice::LiveLatticeGuestReconnectAdapter::from_endpoint_str(lattice_raw)?;
    let provider = super::vmm::CloudHypervisorGuestMoveProvider::new(
        service.config.cloud_hypervisor_endpoints.clone(),
    )?;
    let initial_leader = service
        .config
        .aspen_placement_voters
        .first()
        .ok_or_else(|| {
            "guest_move_config: explicit aspen_placement_voters (3 or 5 voters) required for active_move"
                .to_owned()
        })?;
    let fence = super::fence::MoltenRaftPlacementFence::new(
        service.config.aspen_placement_voters.clone(),
        initial_leader,
    )?;
    Ok(provider
        .with_raft_fence(fence)
        .with_lattice_reconnect(lattice))
}

/// Lazily initialize and return the persistent, service-scoped live Cloud Hypervisor
/// guest-move provider when all active-move prerequisites are configured on `service`.
///
/// Reuses one durable [`super::vmm::CloudHypervisorGuestMoveProvider`] instance across
/// sequential HTTP/API calls so Raft placement fence watermarks, Lattice reconnect
/// monotonic watermarks, and verified checkpoint receipts persist across requests.
pub fn live_guest_move_provider(
    service: &crate::api::Service,
) -> Result<
    Option<std::sync::Arc<std::sync::Mutex<super::vmm::CloudHypervisorGuestMoveProvider>>>,
    String,
> {
    let mut slot = service.live_guest_move_provider.lock().map_err(|_| {
        "fleet_placement_unavailable: live guest-move provider cache lock poisoned".to_owned()
    })?;
    if let Some(existing) = slot.as_ref() {
        return Ok(Some(std::sync::Arc::clone(existing)));
    }
    if !active_move_prerequisites_satisfied(service) {
        return Ok(None);
    }
    let provider = construct_configured_live_provider(service)?;
    let shared = std::sync::Arc::new(std::sync::Mutex::new(provider));
    *slot = Some(std::sync::Arc::clone(&shared));
    Ok(Some(shared))
}

pub fn guest_move_overview(
    service: &crate::api::Service,
) -> Result<super::wire::GuestMoveOverview, String> {
    let journal = log::load_journal(&log::journal_path(service))?;
    let moves = journal
        .moves
        .values()
        .map(|entry| super::wire::GuestMoveStatus::from_state(&entry.state, entry.updated_ms))
        .collect();
    let kvm_ready = has_two_host_kvm_endpoints(service);
    let mut raft_ready = has_valid_raft_voters(service);
    let lattice_ready = has_lattice_reconnect(service);
    let mut raft_detail = if raft_ready {
        "Molten Raft monotonic (epoch, placement_fence) ownership fencing active".to_owned()
    } else {
        "Exclusive guest placement CAS and source resource fencing port unavailable".to_owned()
    };
    if let Some(shared_provider) = live_guest_move_provider(service)? {
        let guard = shared_provider.lock().map_err(|_| {
            "fleet_placement_unavailable: live guest-move provider lock poisoned".to_owned()
        })?;
        let fence = guard.raft_fence();
        match fence.check_quorum() {
            Ok(()) => {
                raft_detail = format!(
                    "Molten Raft monotonic (epoch, placement_fence) ownership fencing active (term={}, commit_index={})",
                    fence.current_raft_term(),
                    fence.current_commit_index(),
                );
            }
            Err(cause) => {
                raft_ready = false;
                raft_detail = cause;
            }
        }
    }
    let available = service.config.active_move && kvm_ready && raft_ready && lattice_ready;
    let reason = if available {
        "Active running guest move is enabled with Molten Raft (epoch, placement_fence) ownership fencing, Cloud Hypervisor Unix API sockets, Bao Merkle transfer, and live Lattice reconnect.".into()
    } else if !service.config.active_move {
        "Running guest move is disabled by configuration (active_move = false).".into()
    } else {
        "Running guest move fails closed before any effect until Aspen fence-guest-placement-ownership (Aspen #15), Lattice reconnect-restored-guest-sessions, and two-host KVM qualification are satisfied.".into()
    };
    Ok(super::wire::GuestMoveOverview {
        schema: "kiln.fleet-guest-move-overview.v1".into(),
        available,
        reason,
        prerequisites: vec![
            super::wire::GuestMovePrerequisite {
                id: "fence-guest-placement-ownership".into(),
                owner: "Aspen (#15)".into(),
                satisfied: raft_ready,
                detail: raft_detail,
            },
            super::wire::GuestMovePrerequisite {
                id: "reconnect-restored-guest-sessions".into(),
                owner: "Lattice".into(),
                satisfied: lattice_ready,
                detail: if lattice_ready {
                    "Live Lattice /v1/guest-reconnect/handoff adapter configured".into()
                } else {
                    "Epoch-scoped restored guest session reconnect port unavailable".into()
                },
            },
            super::wire::GuestMovePrerequisite {
                id: "two-host-kvm-qualification".into(),
                owner: "Operations".into(),
                satisfied: kvm_ready,
                detail: if kvm_ready {
                    format!(
                        "{} Cloud Hypervisor KVM host endpoints configured",
                        service.config.cloud_hypervisor_endpoints.len()
                    )
                } else {
                    "Two-host compatible KVM qualification not yet retained".into()
                },
            },
        ],
        ordered_steps: kiln_fleet_core::guest_move::GuestMoveStepKind::ORDERED.to_vec(),
        moves,
    })
}

pub fn preview_guest_move(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: kiln_fleet_core::guest_move::GuestMoveRequest,
    now_ms: u64,
) -> Result<kiln_fleet_core::guest_move::GuestMovePlan, String> {
    if let Some(shared_provider) = live_guest_move_provider(service)? {
        let guard = shared_provider.lock().map_err(|_| {
            "fleet_placement_unavailable: live guest-move provider lock poisoned".to_owned()
        })?;
        return preview_with_provider(service, store, request, now_ms, &*guard);
    }
    preview_with_provider(
        service,
        store,
        request,
        now_ms,
        &super::port::UnavailableGuestMoveProvider,
    )
}

// r[impl kiln.sdlc.guest_move]
pub fn preview_with_provider<P: super::port::GuestMoveProvider>(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    request: kiln_fleet_core::guest_move::GuestMoveRequest,
    now_ms: u64,
    provider: &P,
) -> Result<kiln_fleet_core::guest_move::GuestMovePlan, String> {
    request
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    provider.check_available()?;
    let controls = service.controls_snapshot();
    if controls.dispatch_pause.paused || controls.is_draining(&request.destination) {
        return Err(
            "fleet_placement_unavailable: fleet dispatch is paused or destination is draining"
                .into(),
        );
    }
    let source = provider.resolve_source(store, &request, now_ms)?;
    let admission = provider.admit_destination(service, &request.destination, &source.profile)?;
    let journal = log::load_journal(&log::journal_path(service))?;
    let active = log::active_source_identities(&journal);
    kiln_fleet_core::guest_move::plan_guest_move(&source, &request, &admission, &active)
        .map_err(|e| map_core_error(&e.code, &e.message))
}

pub fn submit_guest_move(
    service: &crate::api::Service,
    store: &mut kiln_implementer::Implementer,
    submission: kiln_fleet_core::guest_move::GuestMoveSubmit,
    now_ms: u64,
) -> Result<super::wire::GuestMoveStatus, String> {
    if let Some(shared_provider) = live_guest_move_provider(service)? {
        let mut guard = shared_provider.lock().map_err(|_| {
            "fleet_placement_unavailable: live guest-move provider lock poisoned".to_owned()
        })?;
        return drive::submit_with_provider(service, store, submission, now_ms, &mut *guard);
    }
    drive::submit_with_provider(
        service,
        store,
        submission,
        now_ms,
        &mut super::port::UnavailableGuestMoveProvider,
    )
}

pub fn guest_move_status(
    service: &crate::api::Service,
    identity: &kiln_types::ContentId,
) -> Result<super::wire::GuestMoveStatus, String> {
    identity
        .validate()
        .map_err(|e| map_core_error(&e.code, &e.message))?;
    let journal = log::load_journal(&log::journal_path(service))?;
    let entry = journal
        .moves
        .get(identity.as_str())
        .ok_or("fleet_placement_unknown: no such running guest move")?;
    Ok(super::wire::GuestMoveStatus::from_state(
        &entry.state,
        entry.updated_ms,
    ))
}

/// Inspect live attempt & session records to ensure a non-guest (`HostProcess`)
/// or non-running attempt is rejected cleanly.
pub fn classify_fleet_source(
    store: &mut kiln_implementer::Implementer,
    request: &kiln_fleet_core::guest_move::GuestMoveRequest,
    context: FleetSourceContext,
) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String> {
    let attempt = store.authorize_current(&request.attempt, request.fence, context.now_ms)?;
    let fleet = store.fleet_state()?;
    let session = fleet
        .sessions
        .sessions
        .get(&request.session)
        .filter(|s| s.attempt == request.attempt && s.fence == request.fence)
        .ok_or("fleet_placement_stale: matching fleet session not found")?;
    let kind = if context.is_guest {
        kiln_fleet_core::guest_move::GuestSourceKind::Guest
    } else {
        kiln_fleet_core::guest_move::GuestSourceKind::HostProcess
    };
    let state = if session.state.is_ended() {
        kiln_fleet_core::guest_move::GuestRunState::Ended
    } else {
        match session.state {
            kiln_fleet_core::SessionState::Placing | kiln_fleet_core::SessionState::Starting => {
                kiln_fleet_core::guest_move::GuestRunState::Queued
            }
            kiln_fleet_core::SessionState::Prompted
            | kiln_fleet_core::SessionState::Working
            | kiln_fleet_core::SessionState::Blocked { .. }
            | kiln_fleet_core::SessionState::Ready { .. } => {
                kiln_fleet_core::guest_move::GuestRunState::Running
            }
            _ => kiln_fleet_core::guest_move::GuestRunState::Ended,
        }
    };
    Ok(kiln_fleet_core::guest_move::GuestMoveSource {
        attempt: attempt.identity,
        session: session.identity.clone(),
        vm: context.vm,
        work: attempt.work_identity,
        work_revision: attempt.work_revision,
        fence: attempt.fence,
        placement_version: context.placement_version,
        source_host: session.machine.clone(),
        kind,
        state,
        unresolved_prior_move: false,
        profile: context.profile,
    })
}
