//! Claiming the next eligible work item, reserving its dispatch plan, and
//! securing its Kiln claim scope.

struct ClaimEnv<'a> {
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    config: &'a crate::config::FleetConfig,
    foreign: &'a [kiln_fleet_core::ForeignClaim],
    now_ms: u64,
}

struct CandidateContext<'a> {
    held: &'a [kiln_fleet_core::FleetScope],
    inventory: &'a kiln_adapter_herdr::HerdrInventory,
    config: &'a crate::config::FleetConfig,
    effect: &'a super::EffectContext<'a>,
}

impl super::super::cycle::Dispatcher {
    // r[impl kiln.fleet.dispatch]
    pub(super) fn claim_next(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        context: &super::EffectContext<'_>,
        deferred: &mut super::super::cycle::DeferredQueue,
    ) -> Result<bool, String> {
        let Some(foreign) = context.foreign else {
            // Foreign claims could not be read: take no new work blind.
            deferred.push(crate::controls::DeferredItem {
                work: None,
                reason: "foreign swarm claims unavailable".to_owned(),
            });
            return Ok(false);
        };
        let config = std::sync::Arc::clone(&self.service.config);
        let held = self.collect_held_scopes(context.now_ms, foreign)?;
        let inventory = herdr.inventory();
        let chosen: std::cell::RefCell<Option<(kiln_types::ContentId, String)>> =
            std::cell::RefCell::new(None);
        let candidate_ctx = CandidateContext {
            held: &held,
            inventory,
            config: &config,
            effect: context,
        };
        let defer = |work: &kiln_impl_core::ImplementationWork| -> Option<String> {
            evaluate_candidate(work, &candidate_ctx, &chosen)
        };
        let selection = self.store.claim_next_deferred(
            context.now_ms,
            config.policy.attempt_lease_ms,
            &defer,
        )?;
        self.record_selection_deferrals(&selection.deferred, deferred);
        let Some(attempt) = selection.attempt else {
            return Ok(false);
        };
        let Some((work_identity, machine_label)) = chosen.into_inner() else {
            return Err("claimed work had no chosen machine".to_owned());
        };
        let env = ClaimEnv {
            inventory,
            config: &config,
            foreign,
            now_ms: context.now_ms,
        };
        self.finalize_claimed_attempt(&attempt, &work_identity, &machine_label, &env)
    }

    fn collect_held_scopes(
        &mut self,
        now_ms: u64,
        foreign: &[kiln_fleet_core::ForeignClaim],
    ) -> Result<Vec<kiln_fleet_core::FleetScope>, String> {
        let state = self.store.fleet_state()?;
        Ok(state
            .claims
            .live(now_ms)
            .map(|claim| claim.scope.clone())
            .chain(foreign.iter().map(|claim| claim.scope.clone()))
            .collect())
    }

    fn record_selection_deferrals(
        &mut self,
        selection_deferred: &[(String, String)],
        deferred: &mut super::super::cycle::DeferredQueue,
    ) {
        if !selection_deferred.is_empty() {
            if selection_deferred != self.last_deferred.as_slice() {
                crate::log::info(
                    "dispatch.deferred",
                    super::super::helpers::format::bounded_deferred_log_fields(selection_deferred),
                );
                self.last_deferred = selection_deferred.to_vec();
            }
            for (work, reason) in selection_deferred {
                deferred.push(crate::controls::DeferredItem {
                    work: Some(work.clone()),
                    reason: reason.clone(),
                });
            }
        } else if !self.last_deferred.is_empty() {
            self.last_deferred.clear();
        }
    }

    fn finalize_claimed_attempt(
        &mut self,
        attempt: &kiln_impl_core::ImplementationAttempt,
        work_identity: &kiln_types::ContentId,
        machine_label: &str,
        env: &ClaimEnv<'_>,
    ) -> Result<bool, String> {
        if *work_identity != attempt.work_identity {
            self.abandon(
                attempt,
                "claimed work differs from the placed work",
                env.now_ms,
            );
            return Ok(true);
        }
        let work = self
            .store
            .active_work(&attempt.identity, attempt.fence, env.now_ms)?;
        let Some(machine) = env.inventory.machine(machine_label).cloned() else {
            return Err("chosen machine left the inventory".to_owned());
        };
        let plan =
            match super::super::helpers::blueprint::interactive_plan(&work, attempt, &machine) {
                Ok(plan) => plan,
                Err(error) => {
                    self.abandon(attempt, &error, env.now_ms);
                    return Ok(true);
                }
            };
        if let Err(error) = self.store.reserve_dispatch_plan(
            &work,
            &attempt.identity,
            attempt.fence,
            env.now_ms,
            &plan,
        ) {
            self.abandon(
                attempt,
                &format!("interactive plan refused: {error}"),
                env.now_ms,
            );
            return Ok(true);
        }
        self.attach_attempt_finalizers(&attempt.identity, env.now_ms);
        self.reserve_attempt_scope(&work, attempt, &machine.label, env)
    }

    fn attach_attempt_finalizers(&mut self, attempt_id: &kiln_types::ContentId, now_ms: u64) {
        // Attach canonical cleanup finalizers so the attempt cannot finish without
        // confirmed worktree, pane, and claim cleanup.
        for key in [
            kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
            kiln_fleet_core::finalizers::FinalizerKey::HerdrPaneClosed,
            kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
        ] {
            self.step_finalizer(
                attempt_id.as_str(),
                kiln_fleet_core::finalizers::FinalizerCommand::Attach { key },
                now_ms,
            );
        }
    }

    fn reserve_attempt_scope(
        &mut self,
        work: &kiln_impl_core::ImplementationWork,
        attempt: &kiln_impl_core::ImplementationAttempt,
        machine_label: &str,
        env: &ClaimEnv<'_>,
    ) -> Result<bool, String> {
        let short = super::super::helpers::format::short_identity(&attempt.identity);
        let scope = super::super::helpers::blueprint::work_scopes(work)
            .into_iter()
            .next()
            .ok_or("work has no claimable scope")?;
        let lease_ms = env
            .config
            .policy
            .claim_lease_ms
            .min(kiln_fleet_core::max_lease_for(&scope));
        let (outcome, _) = self.store.fleet_claim(
            kiln_fleet_core::ClaimCommand::Acquire {
                scope,
                holder: kiln_fleet_core::FleetAgent {
                    tool: super::super::helpers::constants::KILN_HOLDER_TOOL.to_owned(),
                    host: env.config.machine.clone(),
                    session: short.clone(),
                },
                purpose: format!("Kiln implementation attempt {short}"),
                lease_ms,
                attempt: Some(attempt.identity.clone()),
            },
            env.now_ms,
            &env.config.machine,
            env.foreign,
        )?;
        if let kiln_fleet_core::ClaimOutcome::Conflict(conflict) = outcome {
            self.abandon(
                attempt,
                &format!(
                    "attempt scope conflicts with {}",
                    serde_json::json!(conflict)
                ),
                env.now_ms,
            );
            return Ok(true);
        }
        if let kiln_fleet_core::ClaimOutcome::Granted(ref claim) = outcome {
            self.mirror_granted_claim(claim);
        }
        crate::log::info(
            "dispatch.claimed",
            serde_json::json!({ "attempt": attempt.identity, "fence": attempt.fence, "work": attempt.work_identity, "machine": machine_label }),
        );
        Ok(true)
    }

    fn mirror_granted_claim(&mut self, claim: &kiln_fleet_core::FleetClaim) {
        if let Some(issue_identifier) = self
            .service
            .resolve_linear_issue_for_claim(claim, &mut self.store)
        {
            self.service.mirror_linear_event(
                kiln_adapter_linear::mirror::LinearClaimMirrorEvent::Grant {
                    issue_identifier,
                    holder: format!(
                        "{}@{}/{}",
                        claim.holder.tool, claim.holder.host, claim.holder.session
                    ),
                    scope: claim.scope.text(),
                    fence: claim.fence,
                    expires_ms: claim.expires_ms,
                    purpose: claim.purpose.clone(),
                },
            );
        }
    }
}

fn evaluate_candidate(
    work: &kiln_impl_core::ImplementationWork,
    candidate_ctx: &CandidateContext<'_>,
    chosen: &std::cell::RefCell<Option<(kiln_types::ContentId, String)>>,
) -> Option<String> {
    if !work
        .permitted_effects
        .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT)
    {
        return Some("work does not permit interactive_agent; left for Lattice".to_owned());
    }
    if super::super::helpers::blueprint::git_base(work).is_none() {
        return Some("work has no exact git base commit".to_owned());
    }
    let scopes = super::super::helpers::blueprint::work_scopes(work);
    if let Some(scope) = candidate_ctx.held.iter().find(|claim| {
        scopes
            .iter()
            .any(|scope| kiln_fleet_core::overlaps(scope, claim))
    }) {
        return Some(format!("overlaps the live claim on {}", scope.text()));
    }
    let policy = super::super::helpers::constants::default_pressure_policy();
    let Some(machine) = super::super::helpers::routing::choose_machine_with_policy(
        &super::super::helpers::routing::MachineChoiceInput {
            inventory: candidate_ctx.inventory,
            occupancy: candidate_ctx.effect.occupancy,
            kinds: &candidate_ctx.config.dispatch.kinds,
            repository: &work.repository,
            now_ms: candidate_ctx.effect.now_ms,
            policy: &policy,
        },
    ) else {
        return Some(format!(
            "no free slot within resource ceilings on a machine with a checkout of {}",
            work.repository
        ));
    };
    let identity = work.identity().ok()?;
    chosen.replace(Some((identity, machine)));
    None
}
