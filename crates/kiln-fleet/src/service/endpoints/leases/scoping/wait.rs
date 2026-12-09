//! Bounded waiter registration, polling, and carve/waiter effect logging for `POST /v1/claims`.

/// Maximum wait duration accepted by `POST /v1/claims` (`wait_secs`).
pub(in crate::gateway) const MAX_WAIT_SECS: u64 = 300;
/// Bounded poll step when waiting for a conflicting claim to clear or auto-carve.
const POLL_STEP_MS: u64 = 500;
/// Defensive spin cap so a broken clock cannot loop forever.
const MAX_POLL_SPINS: u32 = 1_200;

/// Inputs needed to build and retry an `AcquireSet` command.
pub(in crate::gateway) struct AcquireSpec<'a> {
    pub(in crate::gateway) set: &'a super::plan::ScopeSet,
    pub(in crate::gateway) holder: &'a kiln_fleet_core::FleetAgent,
    pub(in crate::gateway) purpose: &'a str,
    pub(in crate::gateway) lease_ms: u64,
    pub(in crate::gateway) force_whole: bool,
    pub(in crate::gateway) whole_reason: Option<&'a str>,
    pub(in crate::gateway) pinned: &'a [String],
    pub(in crate::gateway) holder_pid: Option<u32>,
    pub(in crate::gateway) rex_block_id: Option<&'a str>,
}

/// Outcome of polling a waiter-backed claim request.
pub(in crate::gateway) enum PollOutcome {
    /// Claim acquired, widened, or already held.
    Acquired(Box<kiln_fleet_core::ClaimOutcome>),
    /// Timed out still conflicting against a live claim or external lock.
    StillConflicting {
        conflict: kiln_fleet_core::ClaimConflict,
        waiter: Option<Box<kiln_fleet_core::ClaimWaiter>>,
        now_ms: u64,
    },
}

/// Log carve and waiter effects produced by `fleet_claim` without failing the request.
pub(in crate::gateway) fn log_claim_effects(effects: &[kiln_fleet_core::ClaimEffect]) {
    for effect in effects {
        match effect {
            kiln_fleet_core::ClaimEffect::CarveNotice {
                claim_identity,
                holder,
                carved_units,
                requester,
            } => crate::log::info(
                "api.claim_carved",
                serde_json::json!({
                    "claim": claim_identity,
                    "holder": holder.label(),
                    "carved_units": carved_units,
                    "requester": requester.label(),
                }),
            ),
            kiln_fleet_core::ClaimEffect::WaiterPing {
                claim_identity,
                holder,
                waiter,
                requested_scope,
                auto_carve_at_ms,
            } => crate::log::info(
                "api.claim_waiter",
                serde_json::json!({
                    "claim": claim_identity,
                    "holder": holder.label(),
                    "waiter": waiter.label(),
                    "requested_scope": requested_scope.text(),
                    "auto_carve_at_ms": auto_carve_at_ms,
                }),
            ),
            kiln_fleet_core::ClaimEffect::PostClaim { .. }
            | kiln_fleet_core::ClaimEffect::PostRelease { .. } => {}
        }
    }
}

/// Build an `AcquireSet` command from an [`AcquireSpec`].
pub(in crate::gateway) fn build_acquire_set(
    spec: &AcquireSpec<'_>,
) -> kiln_fleet_core::ClaimCommand {
    kiln_fleet_core::ClaimCommand::AcquireSet {
        scopes: spec.set.scopes.clone(),
        holder: spec.holder.clone(),
        purpose: spec.purpose.to_owned(),
        lease_ms: spec.lease_ms,
        attempt: None,
        force_whole: spec.force_whole,
        whole_reason: spec.whole_reason.map(str::to_owned),
        pinned: spec.pinned.to_vec(),
        known_units: spec.set.units.known_units(),
        holder_pid: spec.holder_pid,
        rex_block_id: spec.rex_block_id.map(str::to_owned),
    }
}

impl crate::gateway::core::Service {
    /// Register a waiter on `conflict` when it targets a live claim, returning the waiter record.
    pub(in crate::gateway) fn register_conflict_waiter(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        conflict: &kiln_fleet_core::ClaimConflict,
        holder: &kiln_fleet_core::FleetAgent,
        scopes: &[kiln_fleet_core::FleetScope],
        now_ms: u64,
    ) -> Option<kiln_fleet_core::ClaimWaiter> {
        let kiln_fleet_core::ClaimConflict::Claim { identity, .. } = conflict else {
            return None;
        };
        let state = implementer.fleet_state().ok()?;
        let held = state.claims.claims.get(identity)?;
        let requested_scope = scopes
            .iter()
            .find(|scope| held.overlaps_scope(scope))
            .cloned()?;
        let cmd = kiln_fleet_core::ClaimCommand::RegisterWaiter {
            claim_identity: identity.clone(),
            waiter: holder.clone(),
            requested_scope,
        };
        let Ok((outcome, effects)) =
            implementer.fleet_claim(cmd, now_ms, &self.config.machine, &[])
        else {
            return None;
        };
        log_claim_effects(&effects);
        match outcome {
            kiln_fleet_core::ClaimOutcome::WaiterRegistered(waiter) => Some(waiter),
            kiln_fleet_core::ClaimOutcome::Granted(_)
            | kiln_fleet_core::ClaimOutcome::Existing(_)
            | kiln_fleet_core::ClaimOutcome::Renewed(_)
            | kiln_fleet_core::ClaimOutcome::Released(_)
            | kiln_fleet_core::ClaimOutcome::Widened(_)
            | kiln_fleet_core::ClaimOutcome::Narrowed(_)
            | kiln_fleet_core::ClaimOutcome::Touched(_)
            | kiln_fleet_core::ClaimOutcome::Swept(_)
            | kiln_fleet_core::ClaimOutcome::LivenessEvaluated(_)
            | kiln_fleet_core::ClaimOutcome::Recorded
            | kiln_fleet_core::ClaimOutcome::Conflict(_) => None,
        }
    }

    /// Poll in bounded intervals (releasing the store lock between ticks) until the
    /// requested scopes are granted or `wait_secs` elapses.
    pub(in crate::gateway) fn poll_claim_wait(
        &self,
        spec: &AcquireSpec<'_>,
        window: (u64, u64),
        initial_conflict: kiln_fleet_core::ClaimConflict,
        initial_waiter: Option<kiln_fleet_core::ClaimWaiter>,
    ) -> Result<PollOutcome, crate::gateway::core::ReplyErr> {
        let (wait_secs, start_now_ms) = window;
        let start_mono = crate::runtime::now_monotonic_ms();
        let wait_ms = wait_secs.clamp(1, MAX_WAIT_SECS).saturating_mul(1_000);
        let mut waited_ms = 0u64;
        let mut last_conflict = initial_conflict;
        let mut waiter = initial_waiter;

        for _ in 0..MAX_POLL_SPINS {
            let now_mono = crate::runtime::now_monotonic_ms();
            let elapsed_ms = now_mono.saturating_sub(start_mono).max(waited_ms);
            let Some(remaining_ms) = wait_ms.checked_sub(elapsed_ms).filter(|rem| *rem > 0) else {
                break;
            };
            let step_ms = POLL_STEP_MS.min(remaining_ms);
            let epoch = self.watch_epoch();
            if self
                .wait_watch_change(epoch, now_mono.saturating_add(step_ms))
                .is_none()
            {
                waited_ms = waited_ms.saturating_add(step_ms);
            }
            let tick_elapsed = crate::runtime::now_monotonic_ms()
                .saturating_sub(start_mono)
                .max(waited_ms);
            let tick_now_ms = start_now_ms.saturating_add(tick_elapsed);
            match self.try_wait_tick(spec, tick_now_ms, &mut waiter)? {
                Some(acquired) => return Ok(PollOutcome::Acquired(Box::new(acquired))),
                None => {
                    if let Some(updated) =
                        self.last_wait_conflict(spec, tick_now_ms, &mut waiter)?
                    {
                        last_conflict = updated;
                    }
                }
            }
        }
        let end_elapsed = crate::runtime::now_monotonic_ms()
            .saturating_sub(start_mono)
            .max(waited_ms);
        Ok(PollOutcome::StillConflicting {
            conflict: last_conflict,
            waiter: waiter.map(Box::new),
            now_ms: start_now_ms.saturating_add(end_elapsed),
        })
    }

    fn try_wait_tick(
        &self,
        spec: &AcquireSpec<'_>,
        tick_now_ms: u64,
        waiter: &mut Option<kiln_fleet_core::ClaimWaiter>,
    ) -> Result<Option<kiln_fleet_core::ClaimOutcome>, crate::gateway::core::ReplyErr> {
        let foreign = self.foreign(tick_now_ms)?;
        let mut pool = self.open("POST /v1/claims")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        if let Ok((_, sweep_effects)) = implementer.fleet_claim(
            kiln_fleet_core::ClaimCommand::Sweep,
            tick_now_ms,
            &self.config.machine,
            &[],
        ) {
            log_claim_effects(&sweep_effects);
        }
        let (outcome, effects) = implementer
            .fleet_claim(
                build_acquire_set(spec),
                tick_now_ms,
                &self.config.machine,
                &foreign,
            )
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        log_claim_effects(&effects);
        match outcome {
            kiln_fleet_core::ClaimOutcome::Conflict(conflict) => {
                if waiter.is_none() {
                    *waiter = self.register_conflict_waiter(
                        implementer,
                        &conflict,
                        spec.holder,
                        &spec.set.scopes,
                        tick_now_ms,
                    );
                }
                Ok(None)
            }
            acquired => Ok(Some(acquired)),
        }
    }

    fn last_wait_conflict(
        &self,
        spec: &AcquireSpec<'_>,
        tick_now_ms: u64,
        waiter: &mut Option<kiln_fleet_core::ClaimWaiter>,
    ) -> Result<Option<kiln_fleet_core::ClaimConflict>, crate::gateway::core::ReplyErr> {
        let mut pool = self.open("POST /v1/claims")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let state = implementer
            .fleet_state()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let conflict = spec.set.scopes.iter().find_map(|scope| {
            state
                .claims
                .live(tick_now_ms)
                .find(|claim| claim.holder != *spec.holder && claim.overlaps_scope(scope))
                .map(|claim| kiln_fleet_core::ClaimConflict::Claim {
                    identity: claim.identity.clone(),
                    holder: claim.holder.label(),
                    scope: claim.scope.text(),
                })
        });
        if let Some(ref found) = conflict
            && waiter.is_none()
        {
            *waiter = self.register_conflict_waiter(
                implementer,
                found,
                spec.holder,
                &spec.set.scopes,
                tick_now_ms,
            );
        }
        Ok(conflict)
    }
}
