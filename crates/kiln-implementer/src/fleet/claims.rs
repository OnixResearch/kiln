//! Claims, sessions, launch authorization, observations, decisions and planning.

use kiln_fleet_core::admission::{
    AdmissionContext, AdmissionMutationKind, AdmissionRequest, admit_mutation,
};
use kiln_fleet_core::{
    self as fleet, AttemptView, ClaimCommand, ClaimContext, ClaimEffect, ClaimOutcome, Decision,
    FleetEffect, FleetPolicy, FleetSession, ForeignClaim, Observation, Placement, TickInput,
};
use kiln_types::{ContentId, Diagnostic, EffectId};

use super::Access;
use super::claim_index::IndexedClaim;
use super::helpers::{
    admission_error, attempt_scopes, attempt_views, authorize_launch, fence_stale, ready_work,
    unavailable_hosts, unknown_session,
};
use super::watch_log::record_claim_watch_outcome;
use crate::{Implementer, diagnostic, load};

impl Implementer {
    // r[impl kiln.fleet.claims]
    /// Decide one claim command against the fleet claims, the live attempts'
    /// scopes (derived in the same transaction) and the caller's open foreign
    /// swarm claims. A conflict is an `Ok` outcome with no effects.
    ///
    /// # Errors
    /// Returns the claim diagnostic (`fleet_claim_stale`, `fleet_claim_lease`,
    /// ...) or the store diagnostic; nothing is saved then.
    pub fn fleet_claim(
        &mut self,
        command: ClaimCommand,
        now_ms: u64,
        coordinator: &str,
        foreign: &[ForeignClaim],
    ) -> Result<(ClaimOutcome, Vec<ClaimEffect>), String> {
        let command = match self.fleet_claim_indexed(command, now_ms, coordinator, foreign)? {
            IndexedClaim::Done(decided) => return Ok(*decided),
            IndexedClaim::Unsupported(command) => *command,
        };
        self.with_fleet_ledgers_tx(Access::Write, |transaction, ledgers, fleet| {
            // Enforce Fleet Disruption Budgets on whole-machine (`<host> system`) claims.
            let whole_machine = match command {
                ClaimCommand::Acquire { ref scope, .. } => {
                    Some(scope).filter(|scope| scope.is_whole_machine())
                }
                ClaimCommand::AcquireSet { ref scopes, .. } => {
                    scopes.iter().find(|scope| scope.is_whole_machine())
                }
                _ => None,
            };
            if let Some(scope) = whole_machine {
                let host = scope.target_text();
                let mut unavailable = unavailable_hosts(fleet, now_ms);
                // Re-claiming a host already paused/unavailable is idempotent;
                // only reject if adding `host` exceeds a budget.
                let ctx = AdmissionContext {
                    head_rv: fleet.watch.head_rv(),
                    budgets: fleet.disruption_budgets.clone(),
                    unavailable_hosts: std::mem::take(&mut unavailable),
                };
                let req = AdmissionRequest {
                    kind: AdmissionMutationKind::ClaimAcquire,
                    actor: coordinator.to_owned(),
                    expected_resource_version: None,
                    require_operator: false,
                    actor_is_operator: true,
                    disruption_candidate: Some(host.to_owned()),
                    target_machine_degraded: false,
                };
                admit_mutation(&req, &ctx).map_err(admission_error)?;
            }
            let attempts = attempt_scopes(&ledgers.work, &ledgers.attempts, now_ms);
            let context = ClaimContext {
                now_ms,
                attempts: &attempts,
                foreign,
                coordinator,
            };
            let (claims, outcome, effects) =
                fleet::decide(&fleet.claims, command, &context).map_err(diagnostic)?;
            fleet.claims = claims;
            record_claim_watch_outcome(transaction, fleet, &outcome, now_ms)?;
            Ok((outcome, effects))
        })
    }

    // r[impl kiln.fleet.mirror]
    /// Claim and release articles still pending, rendered again for posting.
    ///
    /// # Errors
    /// Returns the rendering or store diagnostic.
    pub fn fleet_pending_mirror(&mut self, coordinator: &str) -> Result<Vec<ClaimEffect>, String> {
        self.with_fleet(Access::Read, |fleet| {
            fleet::pending_mirror_effects(&fleet.claims, coordinator).map_err(diagnostic)
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.implementation.authority.dispatch]
    /// Bind a new `Placing` session for a placed attempt: the durable launch
    /// record every later launch effect of the fleet tick needs.
    ///
    /// After the fence, work and session refusals, the launch's exact
    /// `Dispatch` request (the attempt's reservation effect, plan, machine and
    /// agent kind) is admitted in the same transaction, before the session is
    /// saved; a denial binds nothing.
    ///
    /// # Errors
    /// Refuses an attempt and fence that do not own the current unexpired
    /// claim (`implementation_fence_stale`), a placement whose work is not the
    /// attempt's frozen work, an attempt that already has a live session,
    /// every `session::bind` refusal and the redacted authority denial.
    pub fn fleet_bind_session(
        &mut self,
        placement: Placement,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, None, now_ms)
    }

    /// Bind only if the dispatcher still holds the exact reservation it selected.
    pub fn fleet_bind_reserved_session(
        &mut self,
        placement: Placement,
        expected: &EffectId,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.bind_session(placement, Some(expected), now_ms)
    }

    fn bind_session(
        &mut self,
        placement: Placement,
        expected: Option<&EffectId>,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        self.with_fleet_dispatch(Access::Write, now_ms, |tx, ledgers, fleet, gate| {
            let attempt = ledgers
                .attempts
                .get(&placement.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, placement.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            let reserved = attempt.dispatch.as_ref().map(|reservation| &reservation.effect_id);
            if expected.is_some() && expected != reserved {
                return Err("fleet_placement_stale: reservation changed before session bind".into());
            }
            let (moved, _) = load::<Option<kiln_fleet_core::placement::MovePlan>>(
                tx, &crate::admission::moved_attempt_row(&placement.attempt),
            )?;
            if let Some(moved) = moved
                && (expected != Some(&moved.new_reservation) || placement.machine != moved.request.destination)
            {
                return Err("fleet_placement_stale: session bind must match the moved reservation and destination".into());
            }
            if attempt.work_identity != placement.work
                || attempt.work_revision != placement.work_revision
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "placement.work",
                    "placement work is not the attempt's frozen work",
                )));
            }
            if fleet
                .sessions
                .sessions
                .values()
                .any(|session| session.attempt == placement.attempt && !session.state.is_ended())
            {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_session_bind",
                    "session.attempt",
                    "the attempt already has a live session",
                )));
            }
            let session = FleetSession::placing(placement, now_ms).map_err(diagnostic)?;
            let sessions = fleet::bind(&fleet.sessions, session.clone()).map_err(diagnostic)?;
            authorize_launch(gate, ledgers, attempt, &session)?;
            fleet.sessions = sessions;
            Ok(session)
        })
    }

    // r[impl kiln.implementation.authority.dispatch]
    /// Admit a bound session's exact `Dispatch` request again, immediately
    /// before each launch effect: worktree creation and agent start, adopting
    /// an agent found already created after a restart, and the first prompt.
    /// It saves nothing. In the process that bound the session this
    /// revalidates the bind's session; a revoked grant, a stale revocation
    /// view or a replaced fence therefore starts and prompts nothing.
    ///
    /// # Errors
    /// Returns `fleet_session_unknown`, `implementation_fence_stale` or the
    /// redacted authority denial.
    pub fn fleet_authorize_launch(
        &mut self,
        session: &ContentId,
        now_ms: u64,
    ) -> Result<(), String> {
        self.with_fleet_dispatch(Access::Read, now_ms, |_, ledgers, fleet, gate| {
            let session = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            let attempt = ledgers
                .attempts
                .get(&session.attempt)
                .filter(|attempt| {
                    ledgers
                        .attempts
                        .is_current(&attempt.identity, session.fence, now_ms)
                })
                .ok_or_else(fence_stale)?;
            authorize_launch(gate, ledgers, attempt, session)
        })
    }

    /// Forget an issued `Place` that could not bind a session.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_clear_placing(&mut self, attempt: &ContentId) -> Result<(), String> {
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::clear_placing(&fleet.sessions, attempt);
            Ok(())
        })
    }

    // r[impl kiln.fleet.dispatch] r[impl kiln.fleet.decisions]
    /// Admit one observation of a session. When the session has ended, its
    /// open decisions close without delivery in the same transaction. When a
    /// fresh observation arrives for a live session, any open
    /// stale-observation decision closes automatically without operator action.
    ///
    /// # Errors
    /// Returns the `session::observe` refusal or the store diagnostic.
    pub fn fleet_observe(
        &mut self,
        session: &ContentId,
        observation: Observation,
        now_ms: u64,
    ) -> Result<FleetSession, String> {
        let fresh_observation = matches!(
            observation,
            Observation::Started { .. }
                | Observation::Prompted
                | Observation::Status { .. }
                | Observation::Handoff { .. }
        );
        self.with_fleet(Access::Write, |fleet| {
            fleet.sessions = fleet::observe(&fleet.sessions, session, observation, now_ms)
                .map_err(diagnostic)?;
            let observed = fleet
                .sessions
                .sessions
                .get(session)
                .cloned()
                .ok_or_else(|| unknown_session("session"))?;
            if observed.state.is_ended() {
                let (decisions, _) =
                    fleet::close_for_ended_sessions(&fleet.decisions, &fleet.sessions, now_ms);
                fleet.decisions = decisions;
            } else if fresh_observation {
                let (decisions, _) =
                    fleet::close_stale_for_session(&fleet.decisions, session, now_ms);
                fleet.decisions = decisions;
            }
            Ok(observed)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Raise an operator decision for a live session.
    ///
    /// # Errors
    /// Refuses an unknown or ended session (an ended session's decision would
    /// close at once without delivery), and every `decision::raise` refusal.
    pub fn fleet_raise_decision(
        &mut self,
        session: &ContentId,
        question: String,
        now_ms: u64,
    ) -> Result<Decision, String> {
        self.with_fleet(Access::Write, |fleet| {
            let current = fleet
                .sessions
                .sessions
                .get(session)
                .ok_or_else(|| unknown_session("session"))?;
            if current.state.is_ended() {
                return Err(diagnostic(Diagnostic::new(
                    "fleet_decision_session",
                    "session",
                    "the session has ended",
                )));
            }
            let (decisions, decision) = fleet::raise(
                &fleet.decisions,
                session,
                &current.attempt,
                &question,
                now_ms,
            )
            .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(decision)
        })
    }

    // r[impl kiln.fleet.decisions]
    /// Record the one answer to a decision and return the prompt that
    /// delivers it. The dispatch tick issues that prompt to the session.
    ///
    /// # Errors
    /// Returns every `decision::answer` refusal, including a non-operator
    /// answerer, or the store diagnostic.
    pub fn fleet_answer_decision(
        &mut self,
        decision: &ContentId,
        text: String,
        by: &str,
        operator: bool,
        now_ms: u64,
    ) -> Result<String, String> {
        self.with_fleet(Access::Write, |fleet| {
            let (decisions, prompt) = fleet::answer(
                &fleet.decisions,
                &fleet::DecisionAnswerInput {
                    identity: decision,
                    text: &text,
                    by,
                    is_operator: operator,
                    now_ms,
                },
            )
            .map_err(diagnostic)?;
            fleet.decisions = decisions;
            Ok(prompt)
        })
    }

    /// One view per attempt that owns its work's current unexpired claim, and
    /// one per attempt a fleet session follows, so the tick sees an ended
    /// attempt as `Terminal`.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_attempt_views(&mut self, now_ms: u64) -> Result<Vec<AttemptView>, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            Ok(attempt_views(&ledgers.attempts, &fleet.sessions, now_ms))
        })
    }

    /// Ranked ready work that a claim would admit now.
    ///
    /// # Errors
    /// Returns the store diagnostic.
    pub fn fleet_ready_work(&mut self, now_ms: u64) -> Result<u32, String> {
        self.with_fleet_ledgers(Access::Read, |ledgers, _| {
            Ok(ready_work(&ledgers.work, &ledgers.attempts, now_ms))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Plan one dispatch tick over a read-only snapshot.
    ///
    /// # Errors
    /// Refuses a policy outside its bounds, or returns the store diagnostic.
    pub fn fleet_plan(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        policy: &FleetPolicy,
    ) -> Result<Vec<FleetEffect>, String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Read, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            Ok(fleet::plan_tick(&input, policy))
        })
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects so the next tick does not repeat them. The
    /// tick input is rebuilt from the current state in this transaction.
    ///
    /// # Errors
    /// Returns the `session::record_issued` refusal or the store diagnostic.
    pub fn fleet_record_issued(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
    ) -> Result<(), String> {
        self.fleet_record_issued_with_policy(now_ms, free_slots, effects, &FleetPolicy::default())
    }

    // r[impl kiln.fleet.dispatch]
    /// Record performed effects under `policy` so the next tick does not
    /// repeat them and bounded stale-observation extensions follow the
    /// configured policy.
    ///
    /// # Errors
    /// Returns the policy or `session::record_issued_with_policy` refusal, or
    /// the store diagnostic.
    pub fn fleet_record_issued_with_policy(
        &mut self,
        now_ms: u64,
        free_slots: u32,
        effects: &[FleetEffect],
        policy: &FleetPolicy,
    ) -> Result<(), String> {
        policy.validate().map_err(diagnostic)?;
        self.with_fleet_ledgers(Access::Write, |ledgers, fleet| {
            let views = attempt_views(&ledgers.attempts, &fleet.sessions, now_ms);
            let input = TickInput {
                now_ms,
                ledger: &fleet.sessions,
                attempts: &views,
                free_slots,
                ready_work: ready_work(&ledgers.work, &ledgers.attempts, now_ms),
                decisions: &fleet.decisions,
            };
            let sessions =
                fleet::record_issued_with_policy(&input, effects, policy).map_err(diagnostic)?;
            fleet.sessions = sessions;
            Ok(())
        })
    }
}
