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

pub fn guest_move_overview(
    service: &crate::api::Service,
) -> Result<super::wire::GuestMoveOverview, String> {
    let journal = log::load_journal(&log::journal_path(service))?;
    let moves = journal
        .moves
        .values()
        .map(|entry| super::wire::GuestMoveStatus::from_state(&entry.state, entry.updated_ms))
        .collect();
    Ok(super::wire::GuestMoveOverview {
        schema: "kiln.fleet-guest-move-overview.v1".into(),
        available: false,
        reason: "Running guest move fails closed before any effect until Aspen fence-guest-placement-ownership (Aspen #15), Lattice reconnect-restored-guest-sessions, and two-host KVM qualification are satisfied.".into(),
        prerequisites: vec![
            super::wire::GuestMovePrerequisite {
                id: "fence-guest-placement-ownership".into(),
                owner: "Aspen (#15)".into(),
                satisfied: false,
                detail: "Exclusive guest placement CAS and source resource fencing port unavailable".into(),
            },
            super::wire::GuestMovePrerequisite {
                id: "reconnect-restored-guest-sessions".into(),
                owner: "Lattice".into(),
                satisfied: false,
                detail: "Epoch-scoped restored guest session reconnect port unavailable".into(),
            },
            super::wire::GuestMovePrerequisite {
                id: "two-host-kvm-qualification".into(),
                owner: "Operations".into(),
                satisfied: false,
                detail: "Two-host compatible KVM qualification not yet retained".into(),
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
